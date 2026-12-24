//! Window chrome gpui does not provide: the drag area, always-on-top and the
//! caption buttons.

use gpui::prelude::FluentBuilder as _;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::h_flex;
use gpui_kit::*;

/// Height of the strip at the top of a window that moves it. The windows have
/// no title bar: the strip holds the caption buttons (or the macOS traffic
/// lights) and the window's own title and buttons.
pub const HEADER_HEIGHT: f32 = 50.0;

/// The same strip of the main window when the tabs are at the top.
const TAB_HEADER_HEIGHT: f32 = 44.0;

/// Height of the main window's top strip (without the rows of wrapped tabs).
pub fn main_header_height() -> f32 {
    match crate::config::settings().tab_bar_position.as_str() {
        "left" | "right" => HEADER_HEIGHT,
        _ => TAB_HEADER_HEIGHT,
    }
}

/// Room for the macOS traffic lights at the start of a top strip.
pub const TRAFFIC_LIGHTS_WIDTH: f32 = 92.0;

/// Where the macOS traffic lights go to be centred in a strip of this height.
pub fn traffic_light_position(header_height: f32) -> Point<Pixels> {
    const LIGHT: f32 = 14.0;
    point(px(19.0), px((header_height - LIGHT) / 2.0))
}

/// Lets Windows move the window from the title bar: the platform has no
/// `start_window_move` equivalent, it natively drags a window when the caption
/// hit-test (`HTCAPTION`) wins at a point, which gpui wires to an element
/// marked `WindowControlArea::Drag`. Only the title bar's empty space carries
/// it: the hit-test prefers a control area over anything else, so a drag area
/// under the tabs or buttons would turn them into caption clicks.
#[cfg(target_os = "windows")]
pub fn window_drag_area() -> Div {
    div().window_control_area(WindowControlArea::Drag)
}

#[cfg(not(target_os = "windows"))]
pub fn window_drag_area() -> Div {
    div()
}

/// Toggles whether the window floats above all other (non-topmost) windows.
/// gpui has no API for this, so it goes through each platform's native window:
/// macOS sets the NSWindow level, Windows sets WS_EX_TOPMOST, and other
/// platforms (Linux) are a no-op.
#[cfg(target_os = "macos")]
pub fn set_window_always_on_top(window: &Window, on_top: bool) {
    use objc2::msg_send;
    use raw_window_handle::RawWindowHandle;

    // The window level values from AppKit (NSNormalWindowLevel /
    // NSFloatingWindowLevel).
    const NORMAL_LEVEL: isize = 0;
    const FLOATING_LEVEL: isize = 3;

    let Ok(handle) = raw_window_handle::HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return;
    };
    // SAFETY: `handle.ns_view` is the live GPUIView in this window; asking it
    // for its `window` returns the NSWindow that owns it.
    let level = if on_top { FLOATING_LEVEL } else { NORMAL_LEVEL };
    unsafe {
        let view = handle.ns_view.as_ptr().cast::<objc2::runtime::AnyObject>();
        let ns_window: *mut objc2::runtime::AnyObject = msg_send![view, window];
        if !ns_window.is_null() {
            let () = msg_send![ns_window, setLevel: level];
        }
    }
}

/// Fades the macOS traffic lights in or out. They still work while they are
/// invisible.
#[cfg(target_os = "macos")]
pub fn set_traffic_lights_visible(window: &Window, visible: bool) {
    use objc2::msg_send;
    use raw_window_handle::RawWindowHandle;

    let Ok(handle) = raw_window_handle::HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return;
    };
    let alpha: f64 = if visible { 1.0 } else { 0.0 };
    // SAFETY: `handle.ns_view` is the live GPUIView in this window; asking it
    // for its `window` returns the NSWindow that owns it. The button kinds are
    // NSWindowCloseButton, NSWindowMiniaturizeButton and NSWindowZoomButton,
    // and a window without one of them returns nil.
    unsafe {
        let view = handle.ns_view.as_ptr().cast::<objc2::runtime::AnyObject>();
        let ns_window: *mut objc2::runtime::AnyObject = msg_send![view, window];
        if ns_window.is_null() {
            return;
        }
        for kind in 0usize..3 {
            let button: *mut objc2::runtime::AnyObject =
                msg_send![ns_window, standardWindowButton: kind];
            if !button.is_null() {
                let animator: *mut objc2::runtime::AnyObject = msg_send![button, animator];
                let () = msg_send![animator, setAlphaValue: alpha];
            }
        }
    }
}

#[cfg(not(target_os = "macos"))]
pub fn set_traffic_lights_visible(_window: &Window, _visible: bool) {}

#[cfg(target_os = "windows")]
pub fn set_window_always_on_top(window: &Window, on_top: bool) {
    use raw_window_handle::RawWindowHandle;
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        HWND_NOTOPMOST, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowPos,
    };

    let Ok(handle) = raw_window_handle::HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return;
    };
    let insert_after = if on_top { HWND_TOPMOST } else { HWND_NOTOPMOST };
    // SAFETY: `handle.hwnd` is this window's live top-level HWND.
    unsafe {
        SetWindowPos(
            handle.hwnd.get() as HWND,
            insert_after,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub fn set_window_always_on_top(_window: &Window, _on_top: bool) {}

/// Whether the window draws its own caption buttons. macOS has its traffic
/// lights; on Linux the window manager may draw a title bar of its own
/// (server-side decorations, e.g. without a compositor), and our buttons would
/// double it up.
fn draws_caption_buttons(window: &Window) -> bool {
    if cfg!(target_os = "macos") {
        false
    } else if cfg!(target_os = "linux") {
        matches!(window.window_decorations(), Decorations::Client { .. })
    } else {
        true
    }
}

/// Size of a caption button: flat and as high as the strip on Windows, round
/// elsewhere.
const CAPTION_BUTTON_WIDTH: f32 = if cfg!(target_os = "windows") {
    46.0
} else {
    24.0
};
/// Space between the round buttons, and between the last one and the window's
/// edge.
const CAPTION_GAP: f32 = 9.0;
const CAPTION_EDGE: f32 = 13.0;

/// The width [`WindowCaptionButtons`] take at the top right of the window, or
/// zero when the window doesn't draw them. The buttons are drawn above the
/// window's content, which leaves this much room for them.
pub fn caption_width(window: &Window) -> f32 {
    if !draws_caption_buttons(window) {
        return 0.0;
    }
    let controls = window.window_controls();
    let count = 1 + usize::from(controls.minimize) + usize::from(controls.maximize);
    caption_buttons_width(count, cfg!(target_os = "windows"))
}

fn caption_buttons_width(count: usize, flat: bool) -> f32 {
    let buttons = count as f32 * CAPTION_BUTTON_WIDTH;
    if flat {
        buttons
    } else {
        buttons + (count as f32 - 1.0) * CAPTION_GAP + CAPTION_EDGE
    }
}

/// The window's caption buttons — minimize, maximize/restore and close — on
/// the platforms where the window hides the system title bar (Windows, Linux
/// with client-side decorations): without them there is no way to close it.
/// On Windows the platform reads `WindowControlArea::{Min, Max, Close}` and
/// handles the click itself (the native caption hit-test); elsewhere the
/// button acts on the window directly.
#[derive(Clone, Copy, Default, IntoElement)]
pub struct WindowCaptionButtons {
    floating: bool,
}

impl WindowCaptionButtons {
    /// Buttons that float over a picture, with a background of their own.
    pub fn floating() -> Self {
        Self { floating: true }
    }
}

impl RenderOnce for WindowCaptionButtons {
    fn render(self, window: &mut Window, cx: &mut gpui_kit::App) -> impl IntoElement {
        let colors = cx.theme().colors;
        if !draws_caption_buttons(window) {
            return div().into_any_element();
        }
        let floating = self.floating;
        let controls = window.window_controls();
        let mut buttons: Vec<Stateful<Div>> = Vec::new();
        if controls.minimize {
            buttons.push(caption_button(
                "window-minimize",
                "Minimize",
                WindowControlArea::Min,
                gpui_kit::assets::IconName::WindowMinimize,
                floating,
                colors,
                |window, _cx| window.minimize_window(),
            ));
        }
        if controls.maximize {
            let icon = if window.is_maximized() {
                gpui_kit::assets::IconName::WindowRestore
            } else {
                gpui_kit::assets::IconName::WindowMaximize
            };
            buttons.push(caption_button(
                "window-maximize",
                "Maximize",
                WindowControlArea::Max,
                icon,
                floating,
                colors,
                |window, _cx| window.zoom_window(),
            ));
        }
        buttons.push(caption_button(
            "window-close",
            "Close",
            WindowControlArea::Close,
            gpui_kit::assets::IconName::WindowClose,
            floating,
            colors,
            |window, _cx| window.remove_window(),
        ));
        let row = if cfg!(target_os = "windows") {
            h_flex().h_full().when(floating, |el| {
                el.rounded_bl(px(8.0))
                    .bg(crate::ui::style::floating_bg(&colors))
            })
        } else if floating {
            crate::ui::style::floating_capsule(&colors)
        } else {
            h_flex()
                .h_full()
                .items_center()
                .gap(px(CAPTION_GAP))
                .pr(px(CAPTION_EDGE))
        };
        row.flex_shrink_0().children(buttons).into_any_element()
    }
}

/// One caption button, in the style of the platform's own.
fn caption_button(
    id: &'static str,
    label: &'static str,
    area: WindowControlArea,
    icon: gpui_kit::assets::IconName,
    floating: bool,
    colors: gpui_kit::component::theme::ThemeColor,
    on_click: impl Fn(&mut Window, &mut gpui_kit::App) + 'static,
) -> Stateful<Div> {
    let button = div()
        .id(id)
        .role(Role::Button)
        .aria_label(label)
        .flex()
        .flex_shrink_0()
        .justify_center()
        .items_center()
        .text_color(colors.foreground);
    let (button, icon_size) = if cfg!(target_os = "windows") {
        let (hover, active, fg) = if matches!(area, WindowControlArea::Close) {
            // The red of Windows's own close buttons.
            let red: Hsla = gpui::rgb(0xc42b1c).into();
            (red, red.opacity(0.9), gpui::white())
        } else {
            let fg = colors.foreground;
            (fg.opacity(0.08), fg.opacity(0.05), fg)
        };
        let button = button
            .w(px(CAPTION_BUTTON_WIDTH))
            .h_full()
            .hover(move |style| style.bg(hover).text_color(fg))
            .active(move |style| style.bg(active).text_color(fg));
        (button, 14.0)
    } else {
        let button = button
            .w(px(if floating { 26.0 } else { CAPTION_BUTTON_WIDTH }))
            .h(px(24.0))
            .rounded_full()
            .when(!floating, |el| el.bg(colors.secondary))
            .hover(move |style| style.bg(colors.secondary_hover))
            .active(move |style| style.bg(colors.secondary_active));
        (button, 12.0)
    };
    button
        // On Windows the platform handles the click from the caption hit-test
        // (WM_NCLBUTTONDOWN/UP): the press must reach DefWindowProc, so the
        // button must not consume it.
        .when(cfg!(target_os = "windows"), |el| {
            el.window_control_area(area)
        })
        // Elsewhere (Linux client decorations) it is an ordinary button: take
        // the press so the strip does not start moving the window from under
        // it.
        .when(cfg!(target_os = "linux"), |el| {
            el.on_mouse_down(MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                on_click(window, cx);
            })
        })
        .child(gpui_kit::component::Icon::new(icon).size(px(icon_size)))
}

#[cfg(test)]
mod tests {
    #[test]
    fn traffic_lights_are_centred() {
        assert_eq!(f32::from(super::traffic_light_position(50.0).y), 18.0);
        assert_eq!(f32::from(super::traffic_light_position(44.0).y), 15.0);
    }

    #[test]
    fn caption_width_counts_the_gaps_between_round_buttons() {
        let button = super::CAPTION_BUTTON_WIDTH;
        assert_eq!(super::caption_buttons_width(3, true), 3.0 * button);
        assert_eq!(
            super::caption_buttons_width(3, false),
            3.0 * button + 2.0 * 9.0 + 13.0
        );
    }
}
