//! System notifications, shown in place of the app's own notices when the
//! user prefers them.

use std::time::Duration;

use gpui_kit::*;

use super::App;
use crate::config;
use crate::platform::notification;
use crate::twitch::LiveStream;
use crate::twitch::eventsub::Whisper;
use crate::updater::Release;

/// The tag of the notification about an update.
const UPDATE_TAG: &str = "update";

/// What the tags of the notifications about streams start with, before the
/// channel.
const LIVE_TAG: &str = "live:";

/// What the tags of the notifications about whispers start with, before the id
/// of the user.
const WHISPER_TAG: &str = "whisper:";

/// How long a notification waits for the user to allow it.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(3);

/// Whether the system shows our notifications: macOS only does for an app
/// bundle, not for the bare executable of a source build.
pub fn supported() -> bool {
    !cfg!(target_os = "macos") || std::env::current_exe().is_ok_and(|exe| in_app_bundle(&exe))
}

/// Whether `exe` is the executable of a macOS app bundle:
/// `Purrly.app/Contents/MacOS/purrly`.
fn in_app_bundle(exe: &std::path::Path) -> bool {
    exe.ancestors()
        .nth(3)
        .is_some_and(|app| app.extension().is_some_and(|e| e == "app"))
}

/// Whether the user prefers system notifications, but does not let the app show
/// them. Asks them when they have not been asked yet.
pub async fn refused() -> bool {
    config::settings().system_notifications && supported() && !notification::allowed().await
}

/// Whether notifications go to the system instead of the chat window: the user
/// prefers and allows it.
pub(super) async fn usable() -> bool {
    if !config::settings().system_notifications || !supported() {
        return false;
    }
    smol::future::or(notification::allowed(), async {
        smol::Timer::after(ANSWER_TIMEOUT).await;
        false
    })
    .await
}

fn show(tag: String, title: String, body: String, cx: &gpui_kit::App) {
    // The text may hold markup on Linux.
    let body = if cfg!(target_os = "linux") {
        body.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    } else {
        body
    };
    cx.show_system_notification(SystemNotification {
        tag: tag.into(),
        title: title.into(),
        body: body.into(),
        actions: Vec::new(),
    });
}

/// Says that the `stream` of `login` started.
pub(super) fn show_live(login: &str, stream: &LiveStream, cx: &gpui_kit::App) {
    let (title, body) = live_text(login, stream);
    show(format!("{LIVE_TAG}{login}"), title, body, cx);
}

/// The title and the text of the notification about the `stream` of `login`:
/// the name, then the game and the title of the stream.
fn live_text(login: &str, stream: &LiveStream) -> (String, String) {
    let name = if stream.user_name.is_empty() {
        login
    } else {
        &stream.user_name
    };
    let details = [stream.game_name.as_str(), stream.title.as_str()];
    let details: Vec<&str> = details.into_iter().filter(|d| !d.is_empty()).collect();
    let body = if details.is_empty() {
        "Click to open the chat".to_string()
    } else {
        details.join("\n")
    };
    (format!("{name} is live"), body)
}

/// Shows a received whisper. A click only brings up the window, where it is
/// shown too.
pub(super) fn show_whisper(whisper: &Whisper, cx: &gpui_kit::App) {
    show(
        format!("{WHISPER_TAG}{}", whisper.user_id),
        format!("{} whispered to you", whisper.name),
        whisper.text.clone(),
        cx,
    );
}

/// Says that `release` can be installed.
pub(super) fn show_update(release: &Release, cx: &gpui_kit::App) {
    show(
        UPDATE_TAG.to_string(),
        format!("Purrly {} is available", release.version),
        "Click to see the update".to_string(),
        cx,
    );
}

impl App {
    /// Follows clicks on the system notifications.
    pub(super) fn watch_system_notifications(cx: &mut Context<Self>) {
        let weak = cx.weak_entity();
        cx.on_system_notification_response(move |response, cx| {
            let Some(app) = weak.upgrade() else {
                return;
            };
            cx.activate(true);
            let window = app.read(cx).window.handle;
            let _ = window.update(cx, |_, window, _| window.activate_window());
            app.update(cx, |this, cx| {
                if response.tag == UPDATE_TAG {
                    this.show_announced_update(cx);
                } else if let Some(login) = response.tag.strip_prefix(LIVE_TAG) {
                    this.select_channel(login, cx);
                }
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use crate::twitch::LiveStream;

    #[test]
    fn a_stream_is_told_by_its_name_game_and_title() {
        let text = |user_name: &str, game_name: &str, title: &str| {
            let stream = LiveStream {
                user_login: "bob".into(),
                user_name: user_name.into(),
                game_name: game_name.into(),
                title: title.into(),
            };
            let (title, body) = super::live_text("bob", &stream);
            format!("{title}|{body}")
        };
        assert_eq!(
            text("Bob", "Celeste", "Any% runs"),
            "Bob is live|Celeste\nAny% runs"
        );
        assert_eq!(text("Bob", "", "Any% runs"), "Bob is live|Any% runs");
        assert_eq!(text("", "", ""), "bob is live|Click to open the chat");
    }

    #[test]
    fn only_a_bundled_app_counts_as_one() {
        let bundled = |exe| super::in_app_bundle(Path::new(exe));
        assert!(bundled("/Applications/Purrly.app/Contents/MacOS/purrly"));
        assert!(!bundled("/code/purrly/target/release/purrly"));
        assert!(!bundled("/purrly"));
    }
}
