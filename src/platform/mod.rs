//! Window, dock and notification integration that gpui has no API for.

pub mod click;
pub mod dock_icon;
pub mod notification;
pub mod scroll;
pub mod window;
pub mod window_place;

/// Whether `PURRLY_BACKGROUND=1` is set: the app then starts without taking
/// the focus from the app in use, and on macOS without a Dock icon. For test
/// runs.
pub fn starts_in_background() -> bool {
    std::env::var_os("PURRLY_BACKGROUND").is_some_and(|value| value == "1")
}
