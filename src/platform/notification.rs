//! The permission to show system notifications, which gpui does not report.

/// Whether the user lets the app show system notifications. Asks them when they
/// have not been asked yet, and waits for the answer. On macOS only for an app
/// bundle.
#[cfg(target_os = "macos")]
pub async fn allowed() -> bool {
    use block2::RcBlock;
    use objc2::rc::autoreleasepool;
    use objc2::runtime::Bool;
    use objc2_foundation::NSError;
    use objc2_user_notifications::{UNAuthorizationOptions, UNUserNotificationCenter};

    let (answer, answered) = async_channel::bounded(1);
    // The call may wait for the notification service.
    smol::unblock(move || {
        autoreleasepool(|_| {
            let done = RcBlock::new(move |granted: Bool, _: *mut NSError| {
                let _ = answer.try_send(granted.as_bool());
            });
            // The same options as gpui's.
            UNUserNotificationCenter::currentNotificationCenter()
                .requestAuthorizationWithOptions_completionHandler(
                    UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound,
                    &done,
                );
        })
    })
    .await;
    answered.recv().await.unwrap_or(false)
}

/// Whether the user lets the app show system notifications: there is no way to
/// tell.
#[cfg(not(target_os = "macos"))]
pub async fn allowed() -> bool {
    true
}
