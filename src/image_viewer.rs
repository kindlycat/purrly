//! Full-size image viewer: clicking an image preview opens a separate window
//! showing the full-size image; Esc closes it.

use gpui::prelude::FluentBuilder as _;
use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::*;

/// The share of the display's visible area the viewer may use at most.
const MAX_DISPLAY_FRACTION: f32 = 0.9;
/// The smallest content area (below the title bar) the window opens at.
const MIN_CONTENT_SIZE: (f32, f32) = (200.0, 150.0);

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
        let window_bounds = Bounds::centered(
            display.as_ref().map(|d| d.id()),
            viewer_window_size(&bytes, display.as_deref()),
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
fn viewer_window_size(bytes: &[u8], display: Option<&dyn PlatformDisplay>) -> Size<Pixels> {
    let fallback = size(px(760.0), px(520.0));
    let Some(display) = display else {
        return fallback;
    };
    let dims = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| e.to_string())
        .and_then(|r| r.into_dimensions().map_err(|e| e.to_string()))
        .ok();
    let Some((w, h)) = dims else {
        return fallback;
    };
    let img_w = w as f32;
    let img_h = h as f32;
    let avail = display.visible_bounds().size;
    let max_w = f32::from(avail.width) * MAX_DISPLAY_FRACTION;
    let max_h = (f32::from(avail.height) * MAX_DISPLAY_FRACTION - TITLEBAR_HEIGHT).max(1.0);
    let fit = (max_w / img_w).min(max_h / img_h).min(1.0);
    let (min_w, min_h) = MIN_CONTENT_SIZE;
    let content_w = (img_w * fit).max(min_w.min(max_w));
    let content_h = (img_h * fit).max(min_h.min(max_h));
    size(px(content_w), px(content_h + TITLEBAR_HEIGHT))
}

struct ImageViewer {
    focus: FocusHandle,
    image: ImageSource,
    titlebar_should_move: bool,
}

impl Render for ImageViewer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focus = self.focus.clone();
        // The window is opened unparented: take keyboard focus so Esc works
        // without a click first.
        window.defer(cx, move |window, cx| window.focus(&focus, cx));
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
            // The label and the empty space beside it move the window on
            // Windows (a control area under the caption buttons would win the
            // hit-test over them).
            .child(
                crate::app::window_drag_area()
                    .flex()
                    .flex_1()
                    .h_full()
                    .items_center()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(colors.foreground)
                            .child("Image"),
                    ),
            )
            .child(crate::app::WindowCaptionButtons);
        v_flex()
            .id("image-viewer")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|_this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    window.remove_window();
                    cx.stop_propagation();
                }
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
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        // A keyed `img` (with an id) keeps its per-element
                        // animation state across frames, so animated GIF/WebP
                        // images play.
                        img(self.image.clone())
                            .id("image-viewer-image")
                            .w_full()
                            .h_full()
                            .object_fit(ObjectFit::Contain),
                    ),
            )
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
