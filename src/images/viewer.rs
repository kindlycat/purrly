//! Full-size image viewer: clicking an image preview opens a separate window
//! showing the full-size image; Esc closes it.
//!
//! The image starts fit to the window. A pinch, a mouse wheel or
//! Cmd/Ctrl+scroll zooms at the pointer, double-click toggles 2x, `+`/`-`/`0`
//! zoom from the keyboard, and dragging or a trackpad scroll pans. `R` rotates
//! clockwise, Shift+`R` counterclockwise.
//! The image has the whole window. The buttons for zooming and rotating and the
//! window's own buttons float over it, and fade out while the mouse rests.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use gpui::prelude::FluentBuilder as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, h_flex};
use gpui_kit::*;

use crate::images::decoded::{DecodeLimits, MAX_FRAME_BYTES, MAX_STILL_BYTES, decode_within};
use crate::images::fetch::FetchError;
use crate::images::padding::shrink;
use crate::platform::window::{
    HEADER_HEIGHT, WindowCaptionButtons, set_traffic_lights_visible, traffic_light_position,
    window_drag_area,
};
use crate::ui::style;

/// The share of the display's visible area the viewer may use at most.
const MAX_DISPLAY_FRACTION: f32 = 0.9;
/// The smallest size the window opens at: the floating buttons need this much.
const MIN_WINDOW_SIZE: (f32, f32) = (360.0, 190.0);
/// The largest zoom, relative to fit, unless [`max_zoom`] needs more.
const MAX_ZOOM: f32 = 8.0;
/// The zoom factor of one `+`/`-` key press or mouse wheel line.
const ZOOM_STEP: f32 = 1.25;
/// The zoom a double-click on a fit image goes to.
const DOUBLE_CLICK_ZOOM: f32 = 2.0;
/// How long the mouse rests before the floating buttons fade out.
const CONTROLS_DELAY: Duration = Duration::from_millis(2500);
const CONTROLS_FADE: Duration = Duration::from_millis(200);
/// How much memory the decoded image may take.
const LIMITS: DecodeLimits = DecodeLimits {
    still: MAX_STILL_BYTES,
    frame: MAX_FRAME_BYTES,
    animation: 1024 * 1024 * 1024,
};

/// The longest side of an image the GPU can draw. Larger ones are shrunk.
const MAX_SIDE: u32 = 16384;

const UNREADABLE: &str = "This image is broken or too large to show";

thread_local! {
    /// The viewers by the URL of their image; `None` until the window is there.
    static VIEWERS: RefCell<HashMap<String, Option<AnyWindowHandle>>> = RefCell::default();
}

/// Brings the viewer for `url` to the front. False when there is none; one that is
/// about to open counts.
fn show_open_viewer(url: &str, cx: &mut App) -> bool {
    match VIEWERS.with_borrow(|viewers| viewers.get(url).copied()) {
        Some(Some(viewer)) => viewer
            .update(cx, |_, window, _| window.activate_window())
            .is_ok(),
        Some(None) => true,
        None => false,
    }
}

/// Opens the full-size viewer window for the image at `url`, centered on the
/// display `origin` is on, or shows the one that is open already. The window opens
/// at the image's pixel size, shrunk to fit the display and never smaller than
/// [`MIN_WINDOW_SIZE`].
pub fn open(url: &str, origin: Option<AnyWindowHandle>, cx: &mut App) {
    if show_open_viewer(url, cx) {
        return;
    }
    let url = url.to_string();
    VIEWERS.with_borrow_mut(|viewers| viewers.insert(url.clone(), None));
    let loading = crate::images::preview_files::load_image_bytes(&url, cx);
    cx.spawn(async move |cx| {
        let loaded = loading.await;
        cx.update(|cx| open_window(url, loaded, origin, cx));
    })
    .detach();
}

fn open_window(
    url: String,
    loaded: Result<Vec<u8>, FetchError>,
    origin: Option<AnyWindowHandle>,
    cx: &mut App,
) {
    let (bytes, problem) = match loaded {
        Ok(bytes) => (bytes, None),
        Err(FetchError::TooLarge(_)) => (
            Vec::new(),
            Some("This image is over the size limit in the settings"),
        ),
        Err(_) => (Vec::new(), Some("This image could not be downloaded")),
    };
    let display = origin.and_then(|w| {
        w.update(cx, |_, window, cx| window.display(cx))
            .ok()
            .flatten()
    });
    let display = display.or_else(|| cx.primary_display());
    let image_size =
        crate::images::fetch::image_dimensions(&bytes).map(|(w, h)| (w as f32, h as f32));
    let window_bounds = Bounds::centered(
        display.as_ref().map(|d| d.id()),
        viewer_window_size(image_size, display.as_deref()),
        cx,
    );
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(window_bounds)),
        // No title bar: the traffic lights float over the image.
        titlebar: Some(TitlebarOptions {
            title: Some("Image".into()),
            appears_transparent: true,
            traffic_light_position: Some(traffic_light_position(HEADER_HEIGHT)),
        }),
        app_owns_titlebar_drag: true,
        window_decorations: Some(WindowDecorations::Client),
        focus: true,
        show: true,
        ..Default::default()
    };
    let released_url = url.clone();
    let result = gpui_kit::open_window(options, cx, move |window, cx| {
        cx.new(|cx| {
            if problem.is_none() {
                ImageViewer::decode(bytes, cx);
            }
            cx.on_release(move |_, _| {
                VIEWERS.with_borrow_mut(|viewers| viewers.remove(&released_url));
            })
            .detach();
            let mut viewer = ImageViewer {
                focus: cx.focus_handle(),
                image: None,
                problem,
                titlebar_should_move: false,
                image_size,
                zoom: 1.0,
                pan: Point::default(),
                drag_from: None,
                controls_shown: true,
                hide_controls: None,
            };
            viewer.show_controls(window, cx);
            viewer
        })
    });
    cx.spawn(async move |cx| {
        let window = result.await.ok().map(|(window, _)| window);
        VIEWERS.with_borrow_mut(|viewers| match (window, viewers.get_mut(&url)) {
            (Some(_), Some(viewer)) => *viewer = window,
            _ => {
                viewers.remove(&url);
            }
        });
        if let Some(window) = window {
            cx.update(|cx| {
                let on_top = crate::config::settings().always_on_top;
                let _ = window.update(cx, |_, window, _| {
                    if on_top {
                        crate::platform::window::set_window_always_on_top(window, true);
                    }
                    window.activate_window();
                });
            });
        }
    })
    .detach();
}

/// The window size for an image: its size in pixels, fit within
/// [`MAX_DISPLAY_FRACTION`] of the display's visible area.
fn viewer_window_size(
    image_size: Option<(f32, f32)>,
    display: Option<&dyn PlatformDisplay>,
) -> Size<Pixels> {
    let fallback = size(px(760.0), px(520.0));
    let Some(display) = display else {
        return fallback;
    };
    let Some((img_w, img_h)) = image_size else {
        return fallback;
    };
    let avail = display.visible_bounds().size;
    let max_w = f32::from(avail.width) * MAX_DISPLAY_FRACTION;
    let max_h = f32::from(avail.height) * MAX_DISPLAY_FRACTION;
    let fit = (max_w / img_w).min(max_h / img_h).min(1.0);
    let (min_w, min_h) = MIN_WINDOW_SIZE;
    size(
        px((img_w * fit).max(min_w.min(max_w))),
        px((img_h * fit).max(min_h.min(max_h))),
    )
}

/// A copy of `image` turned by 90 degrees, all its animation frames included.
fn rotate(image: &RenderImage, clockwise: bool) -> RenderImage {
    let frames: Vec<image::Frame> = (0..image.frame_count())
        .filter_map(|i| {
            let size = image.size(i);
            let pixels = image::RgbaImage::from_raw(
                size.width.0 as u32,
                size.height.0 as u32,
                image.as_bytes(i)?.to_vec(),
            )?;
            let pixels = if clockwise {
                image::imageops::rotate90(&pixels)
            } else {
                image::imageops::rotate270(&pixels)
            };
            Some(image::Frame::from_parts(pixels, 0, 0, image.delay(i)))
        })
        .collect();
    RenderImage::new(frames)
}

/// The image's size when fit within `viewport`. An image of unknown size is
/// taken to fill it.
fn fit_size(image_size: Option<(f32, f32)>, viewport: Size<Pixels>) -> Size<Pixels> {
    let Some((w, h)) = image_size else {
        return viewport;
    };
    let scale = (f32::from(viewport.width) / w).min(f32::from(viewport.height) / h);
    size(px(w * scale), px(h * scale))
}

/// The largest zoom: [`MAX_ZOOM`], or more for an image so much larger than the
/// viewport that this would not reach twice its pixel size.
fn max_zoom(image_size: Option<(f32, f32)>, viewport: Size<Pixels>) -> f32 {
    let Some((w, _)) = image_size else {
        return MAX_ZOOM;
    };
    let fit_width = f32::from(fit_size(image_size, viewport).width).max(1.0);
    MAX_ZOOM.max(2.0 * w / fit_width)
}

/// Multiplies `zoom` by `factor`, within `1.0..=max`, and returns it with the
/// pan that keeps the point under `cursor` in place. `cursor` and `pan` are
/// offsets from the viewport's center.
fn zoom_at(
    zoom: f32,
    pan: Point<Pixels>,
    factor: f32,
    cursor: Point<Pixels>,
    max: f32,
) -> (f32, Point<Pixels>) {
    let mut new_zoom = (zoom * factor).clamp(1.0, max.max(1.0));
    // Zooming back out ends at exactly fit, despite rounding.
    if new_zoom < 1.001 {
        new_zoom = 1.0;
    }
    let ratio = new_zoom / zoom;
    let new_pan = point(
        cursor.x - (cursor.x - pan.x) * ratio,
        cursor.y - (cursor.y - pan.y) * ratio,
    );
    (new_zoom, new_pan)
}

/// Limits `pan` so that the image's edges are not dragged inside the viewport.
/// An axis on which the image is smaller than the viewport stays centered.
fn clamp_pan(
    pan: Point<Pixels>,
    zoom: f32,
    image_size: Option<(f32, f32)>,
    viewport: Size<Pixels>,
) -> Point<Pixels> {
    let fit = fit_size(image_size, viewport);
    let axis = |pan: Pixels, fit: Pixels, viewport: Pixels| {
        let limit = ((f32::from(fit) * zoom - f32::from(viewport)) / 2.0).max(0.0);
        px(f32::from(pan).clamp(-limit, limit))
    };
    point(
        axis(pan.x, fit.width, viewport.width),
        axis(pan.y, fit.height, viewport.height),
    )
}

/// A window position as an offset from the image area's center.
fn from_center(position: Point<Pixels>, viewport: Size<Pixels>) -> Point<Pixels> {
    point(
        position.x - viewport.width / 2.0,
        position.y - viewport.height / 2.0,
    )
}

struct ImageViewer {
    focus: FocusHandle,
    /// `None` until it is decoded.
    image: Option<Arc<RenderImage>>,
    /// Why there is no image to show.
    problem: Option<&'static str>,
    titlebar_should_move: bool,
    image_size: Option<(f32, f32)>,
    /// Relative to fit: 1.0 is the whole image.
    zoom: f32,
    /// The image center's offset from the viewport center.
    pan: Point<Pixels>,
    /// The last pointer position of a drag that is panning the image.
    drag_from: Option<Point<Pixels>>,
    /// Whether the floating buttons are there, or have faded out.
    controls_shown: bool,
    /// Fades the buttons out. Replaced by every mouse move.
    hide_controls: Option<Task<()>>,
}

impl ImageViewer {
    /// Decodes the image in the background and shows it.
    fn decode(bytes: Vec<u8>, cx: &mut Context<Self>) {
        let decoded = cx.background_executor().spawn(async move {
            let fit = |frame| shrink(frame, (MAX_SIDE, MAX_SIDE));
            decode_within(&bytes, &LIMITS, fit).map(Arc::new)
        });
        cx.spawn(async move |this, cx| {
            let image = decoded.await;
            let _ = this.update(cx, |viewer, cx| {
                viewer.problem = image.is_none().then_some(UNREADABLE);
                viewer.image = image;
                cx.notify();
            });
        })
        .detach();
    }

    /// Shows the floating buttons until the mouse rests again.
    fn show_controls(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_controls_shown(true, window, cx);
        self.hide_controls = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(CONTROLS_DELAY).await;
                let hidden = this.update_in(cx, |this, window, cx| {
                    // They stay while the pointer rests at the top, where it may
                    // be on one of them.
                    let in_use = window.is_window_hovered()
                        && window.mouse_position().y <= px(HEADER_HEIGHT);
                    if !in_use {
                        this.set_controls_shown(false, window, cx);
                    }
                    !in_use
                });
                if hidden.unwrap_or(true) {
                    break;
                }
            }
        }));
    }

    fn set_controls_shown(&mut self, shown: bool, window: &Window, cx: &mut Context<Self>) {
        if self.controls_shown != shown {
            self.controls_shown = shown;
            set_traffic_lights_visible(window, shown);
            cx.notify();
        }
    }

    /// Whether a press here is for moving the window: at the top, unless the
    /// image is zoomed in and can be dragged itself. Windows moves the window
    /// natively from [`window_drag_area`].
    fn moves_window(&self, position: Point<Pixels>) -> bool {
        !cfg!(target_os = "windows") && self.zoom <= 1.0 && position.y <= px(HEADER_HEIGHT)
    }

    /// Zooms by `factor`, keeping the point at `cursor` (an offset from the
    /// image area's center) in place.
    fn zoom_by(
        &mut self,
        factor: f32,
        cursor: Point<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let viewport = window.viewport_size();
        let max = max_zoom(self.image_size, viewport);
        let (zoom, pan) = zoom_at(self.zoom, self.pan, factor, cursor, max);
        self.zoom = zoom;
        self.pan = clamp_pan(pan, zoom, self.image_size, viewport);
        cx.notify();
    }

    fn pan_by(&mut self, delta: Point<Pixels>, window: &Window, cx: &mut Context<Self>) {
        let viewport = window.viewport_size();
        self.pan = clamp_pan(self.pan + delta, self.zoom, self.image_size, viewport);
        cx.notify();
    }

    fn reset_zoom(&mut self, cx: &mut Context<Self>) {
        self.zoom = 1.0;
        self.pan = Point::default();
        cx.notify();
    }

    /// Turns the image by 90 degrees and returns to fit.
    fn rotate(&mut self, clockwise: bool, window: &mut Window, cx: &mut Context<Self>) {
        // Nothing to turn until the image is decoded.
        let Some(current) = self.image.take() else {
            return;
        };
        let rotated = Arc::new(rotate(&current, clockwise));
        // Free the unrotated pixels.
        let _ = window.drop_image(current);
        self.image = Some(rotated);
        self.image_size = self.image_size.map(|(w, h)| (h, w));
        self.reset_zoom(cx);
    }

    fn on_scroll(&mut self, event: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) {
        let cursor = from_center(event.position, window.viewport_size());
        let zoom_modifier = event.modifiers.secondary(cx);
        match event.delta {
            // A mouse wheel.
            ScrollDelta::Lines(lines) => self.zoom_by(ZOOM_STEP.powf(lines.y), cursor, window, cx),
            // A trackpad.
            ScrollDelta::Pixels(delta) if zoom_modifier => {
                self.zoom_by((f32::from(delta.y) * 0.01).exp(), cursor, window, cx)
            }
            ScrollDelta::Pixels(delta) => self.pan_by(delta, window, cx),
        }
    }

    /// The floating zoom and rotate buttons.
    fn toolbar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = cx.theme().colors;
        let fit = self.zoom <= 1.0;
        let at_max = self.zoom >= max_zoom(self.image_size, window.viewport_size());
        let zoom_buttons = style::floating_capsule(&colors)
            .child(
                style::floating_button("image-zoom-out", IconName::ZoomOut, cx)
                    .tooltip("Zoom out (-)")
                    .disabled(fit)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.zoom_by(1.0 / ZOOM_STEP, Point::default(), window, cx);
                    })),
            )
            .child(
                // A fixed width keeps the buttons still as the number changes.
                div()
                    .w(px(46.0))
                    .text_xs()
                    .text_center()
                    .text_color(colors.foreground)
                    .child(format!("{:.0}%", self.zoom * 100.0)),
            )
            .child(
                style::floating_button("image-zoom-in", IconName::ZoomIn, cx)
                    .tooltip("Zoom in (+)")
                    .disabled(at_max)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.zoom_by(ZOOM_STEP, Point::default(), window, cx);
                    })),
            );
        let other_buttons = style::floating_capsule(&colors)
            .child(
                style::floating_button("image-fit", IconName::Scan, cx)
                    .tooltip("Fit (0)")
                    .disabled(fit)
                    .on_click(cx.listener(|this, _, _, cx| this.reset_zoom(cx))),
            )
            .child(div().w(px(1.0)).h(px(14.0)).bg(style::line(&colors)))
            .child(
                style::floating_button("image-rotate-left", IconName::RotateCcw, cx)
                    .tooltip("Rotate left (Shift+R)")
                    .on_click(cx.listener(|this, _, window, cx| this.rotate(false, window, cx))),
            )
            .child(
                style::floating_button("image-rotate-right", IconName::RotateCw, cx)
                    .tooltip("Rotate right (R)")
                    .on_click(cx.listener(|this, _, window, cx| this.rotate(true, window, cx))),
            );
        h_flex()
            .flex_none()
            .gap_2()
            // Take the press, so that it does not start moving the window or
            // the image.
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .child(zoom_buttons)
            .child(other_buttons)
    }

    /// Everything that floats over the image, along the top of the window.
    fn controls(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let shown = self.controls_shown;
        let windows = cfg!(target_os = "windows");
        h_flex()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .h(px(HEADER_HEIGHT))
            .items_start()
            .gap(px(12.0))
            // The empty space beside the buttons moves the window on Windows (a
            // control area under the buttons would win the hit-test over them).
            .child(if self.zoom <= 1.0 {
                window_drag_area().flex_1().h_full()
            } else {
                div().flex_1()
            })
            .child(
                div()
                    .pt(px(if windows { 6.0 } else { 10.0 }))
                    .child(self.toolbar(window, cx)),
            )
            .child(if windows {
                div().h(px(42.0)).child(WindowCaptionButtons::floating())
            } else if cfg!(target_os = "linux") {
                div()
                    .pt(px(10.0))
                    .pr(px(12.0))
                    .child(WindowCaptionButtons::floating())
            } else {
                div()
            })
            .with_animation(
                ("image-viewer-controls", usize::from(shown)),
                Animation::new(CONTROLS_FADE),
                move |el, delta| el.opacity(if shown { delta } else { 1.0 - delta }),
            )
    }

    /// The whole window, with the zoomed and panned image.
    fn image_area(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let viewport = window.viewport_size();
        // Resizing the window moves the limits.
        self.zoom = self.zoom.min(max_zoom(self.image_size, viewport));
        self.pan = clamp_pan(self.pan, self.zoom, self.image_size, viewport);
        let width = viewport.width * self.zoom;
        let height = viewport.height * self.zoom;
        div()
            .id("image-viewer-area")
            .absolute()
            .inset_0()
            .overflow_hidden()
            .when(self.zoom > 1.0, |el| {
                if self.drag_from.is_some() {
                    el.cursor_grabbing()
                } else {
                    el.cursor_grab()
                }
            })
            .on_scroll(cx.listener(Self::on_scroll))
            .on_pinch(cx.listener(|this, event: &PinchEvent, window, cx| {
                let cursor = from_center(event.position, window.viewport_size());
                this.zoom_by((1.0 + event.delta).max(0.1), cursor, window, cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    if this.moves_window(event.position) {
                        // Double-clicking the top zooms (maximizes/restores)
                        // the window, like a title bar.
                        if event.click_count == 2 {
                            window.titlebar_double_click();
                        } else {
                            this.titlebar_should_move = true;
                        }
                    } else if event.click_count != 2 {
                        this.drag_from = Some(event.position);
                        cx.notify();
                    } else if this.zoom > 1.0 {
                        this.reset_zoom(cx);
                    } else {
                        let cursor = from_center(event.position, window.viewport_size());
                        this.zoom_by(DOUBLE_CLICK_ZOOM, cursor, window, cx);
                    }
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                if this.titlebar_should_move {
                    this.titlebar_should_move = false;
                    if event.pressed_button == Some(MouseButton::Left) {
                        cx.stop_active_drag(window);
                        window.start_window_move();
                    }
                    return;
                }
                let Some(from) = this.drag_from else {
                    return;
                };
                if event.pressed_button != Some(MouseButton::Left) {
                    this.drag_from = None;
                    cx.notify();
                    return;
                }
                this.drag_from = Some(event.position);
                this.pan_by(event.position - from, window, cx);
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.titlebar_should_move = false;
                    this.drag_from = None;
                    cx.notify();
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.drag_from = None;
                    cx.notify();
                }),
            )
            .children(self.image.clone().map(|image| {
                // A keyed `img` (with an id) keeps its per-element animation
                // state across frames, so animated GIF/WebP images play.
                img(image)
                    .id("image-viewer-image")
                    .absolute()
                    .left((viewport.width - width) / 2.0 + self.pan.x)
                    .top((viewport.height - height) / 2.0 + self.pan.y)
                    .w(width)
                    .h(height)
                    .object_fit(ObjectFit::Contain)
            }))
    }
}

impl Render for ImageViewer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focus = self.focus.clone();
        // The window is opened unparented: take keyboard focus so Esc works
        // without a click first.
        window.defer(cx, move |window, cx| window.focus(&focus, cx));
        let image_area = self.image_area(window, cx);
        let controls = self.controls(window, cx);
        div()
            .id("image-viewer")
            .track_focus(&self.focus)
            .key_context(crate::settings::VIEWER_KEY_CONTEXT)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                let center = Point::default();
                match event.keystroke.key.as_str() {
                    "escape" => window.remove_window(),
                    "=" | "+" => this.zoom_by(ZOOM_STEP, center, window, cx),
                    "-" => this.zoom_by(1.0 / ZOOM_STEP, center, window, cx),
                    "0" => this.reset_zoom(cx),
                    "r" => this.rotate(!event.keystroke.modifiers.shift, window, cx),
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .on_mouse_move(cx.listener(|this, _, window, cx| this.show_controls(window, cx)))
            .relative()
            .size_full()
            .bg(style::crust(&cx.theme().colors))
            .child(image_area)
            .when_some(self.problem, |el, problem| {
                el.child(
                    h_flex()
                        .absolute()
                        .inset_0()
                        .justify_center()
                        .text_color(cx.theme().colors.foreground)
                        .child(problem),
                )
            })
            .child(controls)
    }
}

#[cfg(test)]
mod tests {
    use super::{MAX_ZOOM, clamp_pan, max_zoom, rotate, zoom_at};
    use gpui_kit::{Pixels, Point, RenderImage, point, px, size};

    fn assert_near(a: Point<Pixels>, b: Point<Pixels>) {
        assert!(
            f32::from(a.x - b.x).abs() < 0.01 && f32::from(a.y - b.y).abs() < 0.01,
            "{a:?} != {b:?}"
        );
    }

    #[test]
    fn zoom_keeps_the_point_under_the_cursor() {
        let cursor = point(px(100.0), px(-40.0));
        let pan = point(px(10.0), px(20.0));
        let (zoom, new_pan) = zoom_at(2.0, pan, 1.5, cursor, MAX_ZOOM);
        assert_eq!(zoom, 3.0);
        // The image point under the cursor, at zoom 1, before and after.
        let before = point((cursor.x - pan.x) / 2.0, (cursor.y - pan.y) / 2.0);
        let after = point((cursor.x - new_pan.x) / zoom, (cursor.y - new_pan.y) / zoom);
        assert_near(before, after);
    }

    #[test]
    fn zoom_stays_between_fit_and_max() {
        let center = Point::default();
        assert_eq!(zoom_at(1.0, center, 0.5, center, MAX_ZOOM).0, 1.0);
        assert_eq!(zoom_at(4.0, center, 10.0, center, MAX_ZOOM).0, MAX_ZOOM);
    }

    #[test]
    fn a_large_image_can_reach_twice_its_pixel_size() {
        let viewport = size(px(100.0), px(100.0));
        assert_eq!(max_zoom(Some((1000.0, 1000.0)), viewport), 20.0);
        assert_eq!(max_zoom(Some((50.0, 50.0)), viewport), MAX_ZOOM);
    }

    #[test]
    fn pan_stops_at_the_image_edges() {
        // Fit: 400x200 in a 400x400 viewport.
        let image = Some((800.0, 400.0));
        let viewport = size(px(400.0), px(400.0));
        let far = point(px(1000.0), px(-1000.0));
        // At fit nothing moves.
        assert_near(clamp_pan(far, 1.0, image, viewport), Point::default());
        // At 2x the width overflows, the height only just fills.
        assert_near(
            clamp_pan(far, 2.0, image, viewport),
            point(px(200.0), px(0.0)),
        );
        assert_near(
            clamp_pan(far, 4.0, image, viewport),
            point(px(600.0), px(-200.0)),
        );
    }

    #[test]
    fn rotation_turns_every_frame() {
        // Two 2x1 frames: pixel `a` left of pixel `b`.
        let (a, b) = ([1, 2, 3, 4], [5, 6, 7, 8]);
        let frame = || {
            let pixels = image::RgbaImage::from_raw(2, 1, [a, b].concat()).unwrap();
            image::Frame::new(pixels)
        };
        let image = RenderImage::new(vec![frame(), frame()]);

        let clockwise = rotate(&image, true);
        assert_eq!(clockwise.frame_count(), 2);
        assert_eq!(clockwise.size(1).width.0, 1);
        assert_eq!(clockwise.size(1).height.0, 2);
        assert_eq!(clockwise.as_bytes(1).unwrap(), [a, b].concat());
        assert_eq!(rotate(&image, false).as_bytes(0).unwrap(), [b, a].concat());
    }
}
