//! Full-size image viewer: clicking an image preview opens a separate window
//! showing the full-size image; Esc closes it.
//!
//! The image starts fit to the window. A pinch, a mouse wheel or
//! Cmd/Ctrl+scroll zooms at the pointer, double-click toggles 2x, `+`/`-`/`0`
//! zoom from the keyboard, and dragging or a trackpad scroll pans. `R` rotates
//! clockwise, Shift+`R` counterclockwise.
//! The title bar has buttons for zooming and rotating.

use gpui::prelude::FluentBuilder as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::*;

/// The share of the display's visible area the viewer may use at most.
const MAX_DISPLAY_FRACTION: f32 = 0.9;
/// The smallest content area (below the title bar) the window opens at.
const MIN_CONTENT_SIZE: (f32, f32) = (320.0, 150.0);
/// The largest zoom, relative to fit, unless [`max_zoom`] needs more.
const MAX_ZOOM: f32 = 8.0;
/// The zoom factor of one `+`/`-` key press or mouse wheel line.
const ZOOM_STEP: f32 = 1.25;
/// The zoom a double-click on a fit image goes to.
const DOUBLE_CLICK_ZOOM: f32 = 2.0;

/// Opens the full-size viewer window for the image at `url`, centered on the
/// display `origin` is on. The window opens at the image's pixel size, shrunk
/// to fit the display and never smaller than [`MIN_CONTENT_SIZE`].
pub fn open(url: &str, origin: Option<AnyWindowHandle>, cx: &mut App) {
    crate::image_cache::fetch_image_bytes(url, cx, move |bytes, cx| {
        // Only decodable images open; the format is detected from the bytes.
        let format = match image::guess_format(&bytes) {
            Ok(f) => f,
            Err(_) => return,
        };
        let gpui_format = match image_format_to_gpui(format) {
            Some(f) => f,
            None => return,
        };
        let display = origin.and_then(|w| {
            w.update(cx, |_, window, cx| window.display(cx))
                .ok()
                .flatten()
        });
        let display = display.or_else(|| cx.primary_display());
        let image_size = image_dimensions(&bytes);
        let window_bounds = Bounds::centered(
            display.as_ref().map(|d| d.id()),
            viewer_window_size(image_size, display.as_deref()),
            cx,
        );
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(window_bounds)),
            // A transparent title bar: the viewer draws its own header bar
            // (in the tab bar colour, like the main and settings windows),
            // with the traffic lights floating over it.
            titlebar: Some(TitlebarOptions {
                title: Some("Image".into()),
                appears_transparent: true,
                traffic_light_position: Some(point(px(12.), px(10.0))),
            }),
            app_owns_titlebar_drag: true,
            focus: true,
            show: true,
            ..Default::default()
        };
        let image: ImageSource = std::sync::Arc::new(Image::from_bytes(gpui_format, bytes)).into();
        let result = gpui_kit::open_window(options, cx, move |_window, cx| {
            cx.new(|cx| ImageViewer {
                focus: cx.focus_handle(),
                image,
                titlebar_should_move: false,
                image_size,
                zoom: 1.0,
                pan: Point::default(),
                drag_from: None,
            })
        });
        cx.spawn(async move |cx| {
            if let Ok((window, _)) = result.await {
                cx.update(|cx| {
                    let on_top = crate::config::settings().always_on_top;
                    let _ = window.update(cx, |_, window, _| {
                        if on_top {
                            crate::app::set_window_always_on_top(window, true);
                        }
                        window.activate_window();
                    });
                });
            }
        })
        .detach();
    });
}

/// Height of the custom title bar (matches the main and settings windows).
const TITLEBAR_HEIGHT: f32 = 34.0;

/// The window size for an image: `min(image size, max available space)`, the
/// image size in pixels, fit within [`MAX_DISPLAY_FRACTION`] of the display's
/// visible area, with the title bar added on top.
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
    let max_h = (f32::from(avail.height) * MAX_DISPLAY_FRACTION - TITLEBAR_HEIGHT).max(1.0);
    let fit = (max_w / img_w).min(max_h / img_h).min(1.0);
    let (min_w, min_h) = MIN_CONTENT_SIZE;
    let content_w = (img_w * fit).max(min_w.min(max_w));
    let content_h = (img_h * fit).max(min_h.min(max_h));
    size(px(content_w), px(content_h + TITLEBAR_HEIGHT))
}

/// The image's pixel size as drawn, that is with its EXIF orientation applied.
fn image_dimensions(bytes: &[u8]) -> Option<(f32, f32)> {
    use image::ImageDecoder as _;
    use image::metadata::Orientation as O;

    let mut decoder = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?
        .into_decoder()
        .ok()?;
    let (w, h) = decoder.dimensions();
    let (w, h) = (w as f32, h as f32);
    Some(match decoder.orientation() {
        Ok(O::Rotate90 | O::Rotate270 | O::Rotate90FlipH | O::Rotate270FlipH) => (h, w),
        _ => (w, h),
    })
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

/// The size of the image area: the window below the title bar.
fn image_area_size(window: &Window) -> Size<Pixels> {
    let window_size = window.viewport_size();
    size(
        window_size.width,
        (window_size.height - px(TITLEBAR_HEIGHT)).max(px(1.0)),
    )
}

/// A window position as an offset from the image area's center.
fn from_center(position: Point<Pixels>, viewport: Size<Pixels>) -> Point<Pixels> {
    point(
        position.x - viewport.width / 2.0,
        position.y - px(TITLEBAR_HEIGHT) - viewport.height / 2.0,
    )
}

struct ImageViewer {
    focus: FocusHandle,
    image: ImageSource,
    titlebar_should_move: bool,
    image_size: Option<(f32, f32)>,
    /// Relative to fit: 1.0 is the whole image.
    zoom: f32,
    /// The image center's offset from the viewport center.
    pan: Point<Pixels>,
    /// The last pointer position of a drag that is panning the image.
    drag_from: Option<Point<Pixels>>,
}

impl ImageViewer {
    /// Zooms by `factor`, keeping the point at `cursor` (an offset from the
    /// image area's center) in place.
    fn zoom_by(
        &mut self,
        factor: f32,
        cursor: Point<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let viewport = image_area_size(window);
        let max = max_zoom(self.image_size, viewport);
        let (zoom, pan) = zoom_at(self.zoom, self.pan, factor, cursor, max);
        self.zoom = zoom;
        self.pan = clamp_pan(pan, zoom, self.image_size, viewport);
        cx.notify();
    }

    fn pan_by(&mut self, delta: Point<Pixels>, window: &Window, cx: &mut Context<Self>) {
        let viewport = image_area_size(window);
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
        let current = match &self.image {
            ImageSource::Image(image) => image.clone().get_render_image(window, cx),
            ImageSource::Render(image) => Some(image.clone()),
            _ => None,
        };
        // Nothing to turn until the image is decoded.
        let Some(current) = current else {
            return;
        };
        let rotated = std::sync::Arc::new(rotate(&current, clockwise));
        // Free the unrotated pixels.
        if let ImageSource::Image(image) = &self.image {
            image.clone().remove_asset(cx);
        }
        let _ = window.drop_image(current);
        self.image = ImageSource::Render(rotated);
        self.image_size = self.image_size.map(|(w, h)| (h, w));
        self.reset_zoom(cx);
    }

    fn on_scroll(&mut self, event: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) {
        let cursor = from_center(event.position, image_area_size(window));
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

    /// The title bar's zoom and rotate buttons.
    fn toolbar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let fit = self.zoom <= 1.0;
        let at_max = self.zoom >= max_zoom(self.image_size, image_area_size(window));
        let button = |id: &'static str, icon: IconName, tooltip: &'static str| {
            Button::new(id)
                .ghost()
                .xsmall()
                .icon(Icon::new(icon))
                .tooltip(tooltip)
        };
        h_flex()
            .flex_none()
            .items_center()
            .gap_1()
            .px_2()
            // Take the press, so that it does not start moving the window.
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .child(
                button("image-zoom-out", IconName::ZoomOut, "Zoom out (-)")
                    .disabled(fit)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.zoom_by(1.0 / ZOOM_STEP, Point::default(), window, cx);
                    })),
            )
            .child(
                // A fixed width keeps the buttons still as the number changes.
                div()
                    .w(px(40.0))
                    .text_xs()
                    .text_center()
                    .text_color(cx.theme().colors.foreground)
                    .child(format!("{:.0}%", self.zoom * 100.0)),
            )
            .child(
                button("image-zoom-in", IconName::ZoomIn, "Zoom in (+)")
                    .disabled(at_max)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.zoom_by(ZOOM_STEP, Point::default(), window, cx);
                    })),
            )
            .child(
                button("image-fit", IconName::Scan, "Fit (0)")
                    .disabled(fit)
                    .on_click(cx.listener(|this, _, _, cx| this.reset_zoom(cx))),
            )
            .child(
                button(
                    "image-rotate-left",
                    IconName::RotateCcw,
                    "Rotate left (Shift+R)",
                )
                .on_click(cx.listener(|this, _, window, cx| this.rotate(false, window, cx))),
            )
            .child(
                button("image-rotate-right", IconName::RotateCw, "Rotate right (R)")
                    .on_click(cx.listener(|this, _, window, cx| this.rotate(true, window, cx))),
            )
    }

    /// The area below the title bar, with the zoomed and panned image.
    fn image_area(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let viewport = image_area_size(window);
        // Resizing the window moves the limits.
        self.zoom = self.zoom.min(max_zoom(self.image_size, viewport));
        self.pan = clamp_pan(self.pan, self.zoom, self.image_size, viewport);
        let width = viewport.width * self.zoom;
        let height = viewport.height * self.zoom;
        div()
            .id("image-viewer-area")
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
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
                let cursor = from_center(event.position, image_area_size(window));
                this.zoom_by((1.0 + event.delta).max(0.1), cursor, window, cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    if event.click_count != 2 {
                        this.drag_from = Some(event.position);
                        cx.notify();
                    } else if this.zoom > 1.0 {
                        this.reset_zoom(cx);
                    } else {
                        let cursor = from_center(event.position, image_area_size(window));
                        this.zoom_by(DOUBLE_CLICK_ZOOM, cursor, window, cx);
                    }
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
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
            .child(
                // A keyed `img` (with an id) keeps its per-element animation
                // state across frames, so animated GIF/WebP images play.
                img(self.image.clone())
                    .id("image-viewer-image")
                    .absolute()
                    .left((viewport.width - width) / 2.0 + self.pan.x)
                    .top((viewport.height - height) / 2.0 + self.pan.y)
                    .w(width)
                    .h(height)
                    .object_fit(ObjectFit::Contain),
            )
    }
}

impl Render for ImageViewer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focus = self.focus.clone();
        // The window is opened unparented: take keyboard focus so Esc works
        // without a click first.
        window.defer(cx, move |window, cx| window.focus(&focus, cx));
        let image_area = self.image_area(window, cx);
        let colors = cx.theme().colors;
        let titlebar = h_flex()
            .id("image-viewer-titlebar")
            .on_click(cx.listener(|this, event: &ClickEvent, window, _cx| {
                // Double-clicking the title bar zooms (maximizes/restores) the
                // window, like the main window's title bar.
                if event.click_count() >= 2
                    && this.titlebar_should_move
                    && !window.default_prevented()
                {
                    this.titlebar_should_move = false;
                    window.titlebar_double_click();
                }
            }))
            .items_center()
            .w_full()
            .h(px(TITLEBAR_HEIGHT))
            .flex_none()
            .bg(colors.tab_bar)
            .border_b_1()
            .border_color(colors.border)
            // Room for the macOS traffic lights, which float over the bar.
            .when(cfg!(target_os = "macos"), |el| el.pl(px(80.0)))
            // The empty space beside the buttons moves the window on
            // Windows (a control area under the caption buttons would win the
            // hit-test over them).
            .child(crate::app::window_drag_area().flex_1().h_full())
            .child(self.toolbar(window, cx))
            .child(crate::app::WindowCaptionButtons);
        v_flex()
            .id("image-viewer")
            .track_focus(&self.focus)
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
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, _cx| {
                    // Windows moves the window natively from the caption
                    // hit-test (`WindowControlArea::Drag`).
                    if cfg!(target_os = "windows") {
                        return;
                    }
                    this.titlebar_should_move =
                        event.position.y <= px(TITLEBAR_HEIGHT) && !window.default_prevented();
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.titlebar_should_move = false),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                if event.pressed_button != Some(MouseButton::Left) {
                    this.titlebar_should_move = false;
                    return;
                }
                if cfg!(target_os = "windows") {
                    return;
                }
                if this.titlebar_should_move {
                    this.titlebar_should_move = false;
                    cx.stop_active_drag(window);
                    window.start_window_move();
                }
            }))
            .size_full()
            .bg(gpui_kit::rgb(0x000000u32))
            .child(titlebar)
            .child(image_area)
    }
}

/// Maps an `image` crate format to GPUI's.
fn image_format_to_gpui(format: image::ImageFormat) -> Option<ImageFormat> {
    use image::ImageFormat as F;
    Some(match format {
        F::Png => ImageFormat::Png,
        F::Jpeg => ImageFormat::Jpeg,
        F::Gif => ImageFormat::Gif,
        F::WebP => ImageFormat::Webp,
        F::Bmp => ImageFormat::Bmp,
        F::Tiff => ImageFormat::Tiff,
        F::Ico => ImageFormat::Ico,
        F::Pnm => ImageFormat::Pnm,
        _ => return None,
    })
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
