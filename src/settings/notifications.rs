//! The Notifications page.

use gpui_kit::*;

use super::SettingsWindow;
use super::layout::{Card, switch_row};
use crate::app::{system_notifications_refused, system_notifications_supported};

impl SettingsWindow {
    /// Finds out whether the system shows our notifications, if they are turned
    /// on. The system asks the user the first time.
    pub(super) fn check_notifications(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |weak, cx| {
            let refused = system_notifications_refused().await;
            let _ = weak.update(cx, |this, cx| {
                this.notifications_refused = refused;
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn render_notifications(&self, cx: &mut Context<Self>) -> Vec<Card> {
        let system =
            switch_row(
                "system-notifications",
                "Use system notifications",
                |s| &mut s.system_notifications,
                cx,
            )
            .description(if system_notifications_supported() {
                "Show them outside the chat window"
            } else {
                "Only works in the installed app, not in this build"
            })
            .keywords("desktop native")
            .error(self.notifications_refused.then_some(
                "Not allowed in the system settings, so they are shown in the chat window",
            ));
        let mut events = Card::titled("Notify when")
            .row(
                switch_row(
                    "notify-live",
                    "Stream goes online",
                    |s| &mut s.notify_live,
                    cx,
                )
                .description("For the channels open in tabs")
                .keywords("live start"),
            )
            .row(
                switch_row(
                    "notify-whispers",
                    "Whispers",
                    |s| &mut s.notify_whispers,
                    cx,
                )
                .description("Somebody sends you a private message. Shown until you close it")
                .keywords("private message dm reply"),
            );
        // Updates are only looked for where they can be installed.
        if cfg!(any(target_os = "macos", target_os = "windows")) {
            events = events.row(
                switch_row("notify-updates", "Updates", |s| &mut s.notify_updates, cx)
                    .description("A new version of Purrly is available")
                    .keywords("release"),
            );
        }
        vec![Card::new().row(system), events]
    }
}
