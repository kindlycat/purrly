//! Window geometry across monitors: reading the current geometry and moving
//! the window back to a saved one.

use gpui_kit::{App, Bounds, DisplayId, Pixels, PlatformDisplay, Window, point, px, size};

use crate::config::WindowGeometry;

/// Smallest window a saved geometry may restore.
const MIN_SIZE: f32 = 200.0;

/// How much of a restored window has to be on screen in each direction. Less
/// than [`MIN_SIZE`], so any window can have it.
const MIN_VISIBLE: f32 = 100.0;

/// An axis-aligned rectangle in logical pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Rect {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl Rect {
    /// Whether enough of this window is inside `area` to see and move it.
    fn is_usable_in(&self, area: &Rect) -> bool {
        let shared = |from: f32, len: f32, other_from: f32, other_len: f32| {
            (from + len).min(other_from + other_len) - from.max(other_from)
        };
        shared(self.x, self.w, area.x, area.w) >= MIN_VISIBLE
            && shared(self.y, self.h, area.y, area.h) >= MIN_VISIBLE
    }

    /// This rectangle shrunk and moved as needed to lie inside `area`.
    fn fit_into(&self, area: &Rect) -> Rect {
        let w = self.w.min(area.w);
        let h = self.h.min(area.h);
        Rect {
            x: self.x.min(area.x + area.w - w).max(area.x),
            y: self.y.min(area.y + area.h - h).max(area.y),
            w,
            h,
        }
    }
}

/// The part of window coordinate space a display covers. macOS window
/// positions are relative to their screen; elsewhere they are global.
fn display_area(display: &dyn PlatformDisplay) -> Rect {
    let bounds = display.bounds();
    let (x, y) = if cfg!(target_os = "macos") {
        (0.0, 0.0)
    } else {
        (bounds.origin.x.as_f32(), bounds.origin.y.as_f32())
    };
    Rect {
        x,
        y,
        w: bounds.size.width.as_f32(),
        h: bounds.size.height.as_f32(),
    }
}

fn display_uuid(display: &dyn PlatformDisplay) -> Option<String> {
    display.uuid().ok().map(|uuid| uuid.to_string())
}

/// The window's current geometry, including which monitor it is on.
pub fn current(window: &Window, bounds: Bounds<Pixels>, cx: &App) -> WindowGeometry {
    WindowGeometry {
        x: bounds.origin.x.as_f32(),
        y: bounds.origin.y.as_f32(),
        width: bounds.size.width.as_f32(),
        height: bounds.size.height.as_f32(),
        display: window.display(cx).and_then(|d| display_uuid(d.as_ref())),
    }
}

/// Where to put a window with a saved geometry: its monitor when that is
/// still connected, otherwise `fallback` (or any monitor showing it), moved
/// so that it stays on screen.
pub fn resolve(
    geometry: &WindowGeometry,
    fallback: Option<DisplayId>,
    cx: &App,
) -> Option<(DisplayId, Bounds<Pixels>)> {
    if geometry.width < MIN_SIZE || geometry.height < MIN_SIZE {
        return None;
    }
    let wanted = Rect {
        x: geometry.x,
        y: geometry.y,
        w: geometry.width,
        h: geometry.height,
    };
    let displays = cx.displays();
    let saved = displays
        .iter()
        .find(|d| geometry.display.is_some() && display_uuid(d.as_ref()) == geometry.display);
    let display = saved
        .cloned()
        .or_else(|| {
            let fallback = displays.iter().find(|d| Some(d.id()) == fallback);
            fallback
                .into_iter()
                .chain(displays.iter())
                .find(|d| wanted.is_usable_in(&display_area(d.as_ref())))
                .cloned()
        })
        .or_else(|| displays.iter().find(|d| Some(d.id()) == fallback).cloned())
        .or_else(|| cx.primary_display())?;
    let area = display_area(display.as_ref());
    let rect = if wanted.is_usable_in(&area) {
        wanted
    } else {
        wanted.fit_into(&area)
    };
    let bounds = Bounds {
        origin: point(px(rect.x), px(rect.y)),
        size: size(px(rect.w), px(rect.h)),
    };
    Some((display.id(), bounds))
}

/// Moves and resizes the window to a saved geometry. gpui can only resize,
/// so macOS and Windows go through the native window; on Linux only the size
/// is restored (Wayland does not let a client position itself).
///
/// The native call is deferred: it synchronously reports the new bounds back
/// to gpui, which must not be in the middle of an update.
pub fn apply(geometry: &WindowGeometry, window: &mut Window, cx: &mut App) {
    let current = window.display(cx).map(|d| d.id());
    let Some((display, bounds)) = resolve(geometry, current, cx) else {
        return;
    };
    set_window_bounds(window, display, bounds, cx);
}

#[cfg(target_os = "macos")]
fn set_window_bounds(
    window: &mut Window,
    display: DisplayId,
    bounds: Bounds<Pixels>,
    cx: &mut App,
) {
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, Bool};
    use objc2::{class, msg_send};
    use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};
    use raw_window_handle::RawWindowHandle;

    let Ok(handle) = raw_window_handle::HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return;
    };
    // SAFETY: `handle.ns_view` is the live view of this window.
    let ns_window: Option<Retained<AnyObject>> = unsafe {
        let view = handle.ns_view.as_ptr().cast::<AnyObject>();
        msg_send![view, window]
    };
    let Some(ns_window) = ns_window else {
        return;
    };
    let display = u64::from(display);
    cx.foreground_executor()
        .spawn(async move {
            // SAFETY: standard AppKit messages, sent on the main thread.
            unsafe {
                let screens: Retained<AnyObject> = msg_send![class!(NSScreen), screens];
                let count: usize = msg_send![&*screens, count];
                let key = NSString::from_str("NSScreenNumber");
                for index in 0..count {
                    let screen: Retained<AnyObject> = msg_send![&*screens, objectAtIndex: index];
                    let description: Retained<AnyObject> = msg_send![&*screen, deviceDescription];
                    let number: Option<Retained<AnyObject>> =
                        msg_send![&*description, objectForKey: &*key];
                    let Some(number) = number else { continue };
                    let number: u32 = msg_send![&*number, unsignedIntValue];
                    if u64::from(number) != display {
                        continue;
                    }
                    let screen: NSRect = msg_send![&*screen, frame];
                    let width = f64::from(bounds.size.width.as_f32());
                    let height = f64::from(bounds.size.height.as_f32());
                    // The inverse of gpui's top-left, screen-relative
                    // coordinates.
                    let top =
                        screen.size.height + screen.origin.y - f64::from(bounds.origin.y.as_f32());
                    let frame = NSRect::new(
                        NSPoint::new(
                            screen.origin.x + f64::from(bounds.origin.x.as_f32()),
                            top - height,
                        ),
                        NSSize::new(width, height),
                    );
                    let () = msg_send![&*ns_window, setFrame: frame, display: Bool::YES];
                    break;
                }
            }
        })
        .detach();
}

#[cfg(target_os = "windows")]
fn set_window_bounds(
    window: &mut Window,
    display: DisplayId,
    bounds: Bounds<Pixels>,
    cx: &mut App,
) {
    use raw_window_handle::RawWindowHandle;
    use windows_sys::Win32::Foundation::{HWND, RECT};
    use windows_sys::Win32::Graphics::Gdi::HMONITOR;
    use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetClientRect, GetWindowRect, SWP_NOACTIVATE, SWP_NOZORDER, SetWindowPos,
    };

    let Ok(handle) = raw_window_handle::HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return;
    };
    let hwnd = handle.hwnd.get();
    // gpui's display id is the monitor handle.
    let monitor = u64::from(display) as usize;
    cx.foreground_executor()
        .spawn(async move {
            let hwnd = hwnd as HWND;
            let (mut dpi_x, mut dpi_y) = (96u32, 96u32);
            // SAFETY: the calls only write to the locals passed to them, and
            // fail harmlessly on a stale window or monitor handle.
            unsafe {
                GetDpiForMonitor(
                    monitor as HMONITOR,
                    MDT_EFFECTIVE_DPI,
                    &mut dpi_x,
                    &mut dpi_y,
                );
            }
            let scale = dpi_x as f32 / 96.0;
            let device = |v: Pixels| (v.as_f32() * scale).round() as i32;
            // Moving to a monitor with another DPI makes Windows resize the
            // window on arrival, so the second pass sets the size again.
            for _ in 0..2 {
                let mut outer: RECT = unsafe { std::mem::zeroed() };
                let mut client: RECT = unsafe { std::mem::zeroed() };
                // SAFETY: as above.
                unsafe {
                    if GetWindowRect(hwnd, &mut outer) == 0 || GetClientRect(hwnd, &mut client) == 0
                    {
                        return;
                    }
                    // Saved geometry is the client area; SetWindowPos takes
                    // the outer rectangle.
                    let border_x = outer.right - outer.left - client.right;
                    let border_y = outer.bottom - outer.top - client.bottom;
                    SetWindowPos(
                        hwnd,
                        std::ptr::null_mut(),
                        device(bounds.origin.x) - border_x / 2,
                        device(bounds.origin.y) - border_y / 2,
                        device(bounds.size.width) + border_x,
                        device(bounds.size.height) + border_y,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
            }
        })
        .detach();
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn set_window_bounds(
    window: &mut Window,
    _display: DisplayId,
    bounds: Bounds<Pixels>,
    _cx: &mut App,
) {
    window.resize(bounds.size);
}

#[cfg(test)]
mod tests {
    use super::Rect;

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect { x, y, w, h }
    }

    #[test]
    fn a_window_barely_on_screen_is_not_usable() {
        let area = rect(0.0, 0.0, 1000.0, 800.0);
        for (x, y, usable) in [
            (0.0, 0.0, true),
            (900.0, 700.0, true),
            (-300.0, 0.0, true),
            (999.0, 0.0, false),
            (0.0, 799.0, false),
            (-399.0, 0.0, false),
            (1500.0, 0.0, false),
        ] {
            let window = rect(x, y, 400.0, 600.0);
            assert_eq!(window.is_usable_in(&area), usable, "{x} {y}");
        }
    }

    #[test]
    fn off_screen_window_is_moved_into_the_display() {
        let area = rect(0.0, 0.0, 1000.0, 800.0);
        assert_eq!(
            rect(1500.0, -900.0, 400.0, 600.0).fit_into(&area),
            rect(600.0, 0.0, 400.0, 600.0)
        );
        assert_eq!(
            rect(50.0, 50.0, 2000.0, 900.0).fit_into(&area),
            rect(0.0, 0.0, 1000.0, 800.0)
        );
    }
}
