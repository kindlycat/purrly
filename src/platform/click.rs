//! What gpui leaves out of a click.

/// Whether Control was held for the click that is being handled. gpui turns a
/// Ctrl+click into a right click and drops Control from it. Only while a mouse
/// event is dispatched.
#[cfg(target_os = "macos")]
pub fn was_control_click() -> bool {
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};

    /// `NSEventModifierFlagControl`.
    const CONTROL: usize = 1 << 18;
    // SAFETY: on the main thread, where gpui handles input. Every event has
    // `modifierFlags`.
    unsafe {
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        let event: *mut AnyObject = msg_send![app, currentEvent];
        if event.is_null() {
            return false;
        }
        let flags: usize = msg_send![event, modifierFlags];
        flags & CONTROL != 0
    }
}

#[cfg(not(target_os = "macos"))]
pub fn was_control_click() -> bool {
    false
}
