//! The times of scroll events and whether they belong to a glide, the scrolling
//! that goes on after the fingers have left the trackpad.

/// When the scroll event that is being handled was made, on the clock of
/// [`now`], if it belongs to a glide. Only while such an event is dispatched.
#[cfg(target_os = "macos")]
pub fn glide_event_time() -> Option<f64> {
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};

    /// `NSEventTypeScrollWheel`.
    const SCROLL: usize = 22;
    // SAFETY: on the main thread, where gpui handles input. `momentumPhase` is
    // only sent to a scroll event, which has it.
    unsafe {
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        let event: *mut AnyObject = msg_send![app, currentEvent];
        if event.is_null() {
            return None;
        }
        let kind: usize = msg_send![event, type];
        if kind != SCROLL {
            return None;
        }
        let glide: usize = msg_send![event, momentumPhase];
        (glide != 0).then(|| msg_send![event, timestamp])
    }
}

#[cfg(not(target_os = "macos"))]
pub fn glide_event_time() -> Option<f64> {
    None
}

/// Seconds since the system has started, the clock of the events.
#[cfg(target_os = "macos")]
pub fn now() -> f64 {
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};

    // SAFETY: both methods exist on every macOS and may be called anywhere.
    unsafe {
        let info: Retained<AnyObject> = msg_send![class!(NSProcessInfo), processInfo];
        msg_send![&*info, systemUptime]
    }
}

#[cfg(not(target_os = "macos"))]
pub fn now() -> f64 {
    0.0
}
