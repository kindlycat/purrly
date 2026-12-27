//! The Notifications page.

use gpui::prelude::FluentBuilder as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::*;

use super::layout::{Card, Row, switch_row};
use super::{SettingsWindow, reset_button};
use crate::app::{system_notifications_refused, system_notifications_supported};
use crate::config::{self, NOTIFICATION_POSITIONS};
use crate::ui::style::{self, PILL};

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
        let in_app = Card::titled("In-app notifications").row(position_row(cx));
        vec![in_app, Card::new().row(system), events]
    }
}

/// The row to pick where notifications are shown, on a small picture of the
/// window.
fn position_row(cx: &Context<SettingsWindow>) -> Row {
    let colors = cx.theme().colors;
    let current = config::settings().notification_position.clone();
    let name = NOTIFICATION_POSITIONS
        .iter()
        .flatten()
        .find(|(value, _)| *value == current)
        .map_or("Top right", |(_, name)| *name);
    let picture = v_flex()
        .w(px(112.0))
        .h(px(64.0))
        .p(px(4.0))
        .justify_between()
        .rounded(px(10.0))
        .border_1()
        .border_color(style::line(&colors))
        .bg(style::card_bg(&colors))
        .children(NOTIFICATION_POSITIONS.map(|positions| {
            h_flex()
                .justify_between()
                .children(positions.map(|(value, label)| {
                    let selected = label == name;
                    Button::new(value)
                        .with_size(px(12.0))
                        .w(px(28.0))
                        .h(px(14.0))
                        .rounded(PILL)
                        .tooltip(label)
                        .map(|b| match selected {
                            true => b.primary().icon(Icon::new(IconName::Check)),
                            false => b.secondary(),
                        })
                        .on_click(cx.listener(move |this, _, _window, cx| {
                            this.update_settings(cx, |s| {
                                s.notification_position = value.to_string();
                            });
                        }))
                }))
        }));
    Row::new("Notification position", picture)
        .description(format!("Displayed {}", name.to_lowercase()))
        .keywords("place corner top bottom left center right")
        .reset(reset_button(
            "notification-position",
            |s| &mut s.notification_position,
            cx,
        ))
}
