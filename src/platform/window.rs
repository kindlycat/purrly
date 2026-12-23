//! Window chrome gpui does not provide: the drag area, always-on-top and the
//! caption buttons.

use gpui::prelude::FluentBuilder as _;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::h_flex;
use gpui_kit::*;

/// Height of the title bar / tab strip (the window's top strip; also the
/// drag area for moving the window).
pub const TITLEBAR_HEIGHT: f32 = 34.0;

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

/// The window's caption buttons — minimize, maximize/restore and close — as
/// drawn at the end of a title bar on the platforms where the window hides
/// the system title bar (Windows, Linux with client-side decorations):
/// without them a window with a transparent title bar has no way to close.
/// On Windows the platform reads `WindowControlArea::{Min, Max, Close}` and
/// handles the click itself (the native caption hit-test); elsewhere the
/// button acts on the window directly. macOS keeps its traffic lights, so
/// the buttons are not drawn there.
#[derive(Clone, Copy, IntoElement)]
pub struct WindowCaptionButtons;

impl WindowCaptionButtons {
    /// Whether this platform draws the caption buttons at all.
    fn visible(window: &Window) -> bool {
        if cfg!(target_os = "macos") {
            false
        } else if cfg!(target_os = "linux") {
            matches!(window.window_decorations(), Decorations::Client { .. })
        } else {
            true
        }
    }
}

// Width of the caption-button overlay drawn at the top-right of the main
// window, measured as it is painted. The title bars inside the cached body
// reserve this much room on their right edge. Zero when the platform hides
// the buttons (macOS traffic lights, Linux server-side decorations).
thread_local! {
    pub static WINDOW_CAPTION_INSET: std::cell::Cell<f32> = const { std::cell::Cell::new(0.0) };
}

impl RenderOnce for WindowCaptionButtons {
    fn render(self, window: &mut Window, cx: &mut gpui_kit::App) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors;
        let mut buttons: Vec<Stateful<Div>> = Vec::new();
        // macOS draws its traffic lights; elsewhere the window hides the
        // system title bar. On Linux the window manager may still draw its
        // own (server-side decorations, e.g. without a compositor), in which
        // case our buttons would double it up.
        if !Self::visible(window) {
            return div().into_any_element();
        }
        let normal = CaptionColors {
            fg: colors.secondary_foreground,
            hover_bg: colors.secondary_hover,
            active_bg: colors.secondary_active,
        };
        if window.window_controls().minimize {
            buttons.push(caption_button(
                "window-minimize",
                "Minimize",
                WindowControlArea::Min,
                gpui_kit::assets::IconName::WindowMinimize,
                normal,
                |window, _cx| window.minimize_window(),
            ));
        }
        if window.window_controls().maximize {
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
                normal,
                |window, _cx| window.zoom_window(),
            ));
        }
        buttons.push(caption_button(
            "window-close",
            "Close",
            WindowControlArea::Close,
            gpui_kit::assets::IconName::WindowClose,
            CaptionColors {
                fg: colors.danger_foreground,
                hover_bg: colors.danger,
                active_bg: colors.danger_active,
            },
            |window, _cx| window.remove_window(),
        ));
        h_flex()
            .h_full()
            .flex_shrink_0()
            .children(buttons)
            .into_any_element()
    }
}

/// Foreground, hover and active colours of one caption button.
#[derive(Clone, Copy)]
struct CaptionColors {
    fg: Hsla,
    hover_bg: Hsla,
    active_bg: Hsla,
}

/// One caption button: a square matching the title bar's height, with the
/// hover/active colours of the platform's own caption buttons.
fn caption_button(
    id: &'static str,
    label: &'static str,
    area: WindowControlArea,
    icon: gpui_kit::assets::IconName,
    colors: CaptionColors,
    on_click: impl Fn(&mut Window, &mut gpui_kit::App) + 'static,
) -> Stateful<Div> {
    let CaptionColors {
        fg,
        hover_bg,
        active_bg,
    } = colors;
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label)
        .flex()
        .w(px(TITLEBAR_HEIGHT))
        .h_full()
        .flex_shrink_0()
        .justify_center()
        .items_center()
        .hover(|style| style.bg(hover_bg).text_color(fg))
        .active(|style| style.bg(active_bg).text_color(fg))
        // On Windows the platform handles the click from the caption hit-test
        // (WM_NCLBUTTONDOWN/UP): the press must reach DefWindowProc, so the
        // button must not consume it.
        .when(cfg!(target_os = "windows"), |el| {
            el.window_control_area(area)
        })
        // Elsewhere (Linux client decorations) it is an ordinary button: take
        // the press so the title bar does not start moving the window from
        // under it.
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
        .child(gpui_kit::component::Icon::new(icon).small())
}
