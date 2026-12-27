//! The Chat page.

use gpui_kit::component::Sizable as _;
use gpui_kit::component::input::Input;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::*;

use super::layout::{Card, Row, dropdown_button, switch_row};
use super::{SettingsWindow, reset_button};
use crate::config;

impl SettingsWindow {
    /// Uses the scrollback limit in the text field from now on.
    pub(super) fn apply_scrollback(&self, cx: &App) {
        let text = self.controls.scrollback_input.read(cx).value();
        if let Ok(lines) = text.trim().parse::<usize>()
            && lines >= 50
            && lines != config::settings().scrollback_lines
        {
            config::update_settings(|s| s.scrollback_lines = lines);
        }
    }

    fn render_name_style(&self, cx: &mut Context<Self>) -> Row {
        let current = crate::chat::NameStyle::current();
        let weak = cx.weak_entity();
        let style = dropdown_button("name-style", current.label(), cx).dropdown_menu(
            move |mut menu, _window, _cx| {
                for style in crate::chat::NameStyle::ALL {
                    let weak = weak.clone();
                    menu =
                        menu.item(PopupMenuItem::new(style.label()).on_click(move |_, _, cx| {
                            if let Some(app) = weak.upgrade() {
                                app.update(cx, |this, cx| {
                                    this.update_settings(cx, |s| {
                                        s.name_style = style.key().to_string()
                                    });
                                });
                            }
                        }));
                }
                menu
            },
        );
        Row::new("Usernames", style)
            .description("For users whose display name differs from their login")
            .keywords("nicknames localized international display name login")
            .reset(reset_button("name-style", |s| &mut s.name_style, cx))
    }

    fn render_timestamp_format(&self, cx: &mut Context<Self>) -> Row {
        let settings = config::settings();
        let current = crate::chat::TimestampFormat::from_key(&settings.timestamp_format);
        let weak = cx.weak_entity();
        let format = dropdown_button("timestamp-format", current.label(), cx).dropdown_menu(
            move |menu, _window, _cx| {
                let mut menu = menu;
                for format in crate::chat::TimestampFormat::ALL {
                    let weak = weak.clone();
                    menu = menu.item(PopupMenuItem::new(format.label()).on_click(
                        move |_, _, cx| {
                            if let Some(app) = weak.upgrade() {
                                app.update(cx, |this, cx| {
                                    this.update_settings(cx, |s| {
                                        s.timestamp_format = format.key().to_string()
                                    });
                                });
                            }
                        },
                    ));
                }
                menu
            },
        );
        Row::new("Timestamp format", format)
            .keywords("time clock hours")
            .reset(reset_button(
                "timestamp-format",
                |s| &mut s.timestamp_format,
                cx,
            ))
    }

    pub(super) fn render_chat(&self, cx: &mut Context<Self>) -> Vec<Card> {
        let number = |input| div().w(px(80.0)).child(Input::new(input).small());

        let messages = Card::titled("Messages")
            .row(
                switch_row(
                    "message-separators",
                    "Lines between messages",
                    |s| &mut s.message_separators,
                    cx,
                )
                .keywords("separators dividers borders"),
            )
            .row(
                switch_row(
                    "alternating-rows",
                    "Alternating background colors",
                    |s| &mut s.alternating_rows,
                    cx,
                )
                .keywords("stripes rows"),
            )
            .row(
                switch_row(
                    "compact-messages",
                    "Compact messages",
                    |s| &mut s.compact_messages,
                    cx,
                )
                .description("Less space around the text of a message")
                .keywords("padding dense small height"),
            )
            .row(
                switch_row(
                    "edge-to-edge",
                    "Edge-to-edge messages",
                    |s| &mut s.edge_to_edge,
                    cx,
                )
                .keywords("rounded corners padding full width"),
            )
            .row(
                switch_row(
                    "mention-username-colors",
                    "Username colors in mentions",
                    |s| &mut s.mention_username_colors,
                    cx,
                )
                .description("Show @mentions in the mentioned user's chat color"),
            )
            .row(
                switch_row(
                    "adjust-nickname-colors",
                    "Adjust nickname colors",
                    |s| &mut s.adjust_nickname_colors,
                    cx,
                )
                .keywords("username contrast readable")
                .description("Change colors that are hard to see on the chat background"),
            )
            .row(self.render_name_style(cx))
            .row(self.render_timestamp_format(cx))
            .row(
                Row::new("Scrollback", number(&self.controls.scrollback_input))
                    .keywords("history messages limit")
                    .description("Lines kept in each tab, at least 50")
                    .reset(reset_button("scrollback", |s| &mut s.scrollback_lines, cx)),
            );
        let buttons = Card::titled("Message buttons")
            .row(
                switch_row("reply-button", "Reply", |s| &mut s.reply_button, cx)
                    .keywords("hover actions show hide"),
            )
            .row(
                switch_row("copy-button", "Copy", |s| &mut s.copy_button, cx)
                    .keywords("hover actions show hide"),
            )
            .row(
                switch_row(
                    "copy-send-button",
                    "Copy and send",
                    |s| &mut s.copy_send_button,
                    cx,
                )
                .description("Copy the message and send it in the same channel")
                .keywords("hover actions show hide repeat"),
            )
            .note("Shown on the message under the pointer");
        let previews = Card::titled("Previews")
            .row(
                switch_row(
                    "preview-images",
                    "Preview images",
                    |s| &mut s.preview_images,
                    cx,
                )
                .keywords("links pictures thumbnails privacy ip")
                .description(
                    "Every link shown in chat is checked for an image, so its site sees your \
                     IP address. Turn on \"Click to show previews\" to prevent that.",
                ),
            )
            .row(
                Row::new("Max image size", number(&self.controls.preview_max_input))
                    .description(format!(
                        "In MB, from {} to {}",
                        config::PREVIEW_MB_RANGE.start(),
                        config::PREVIEW_MB_RANGE.end()
                    ))
                    .reset(reset_button("preview-max", |s| &mut s.preview_max_mb, cx)),
            )
            .row(
                switch_row(
                    "preview-clips",
                    "Preview clips",
                    |s| &mut s.preview_clips,
                    cx,
                )
                .keywords("links videos thumbnails"),
            )
            .row(
                switch_row(
                    "preview-on-click",
                    "Click to show previews",
                    |s| &mut s.preview_on_click,
                    cx,
                )
                .keywords("links images clips privacy load")
                .description("Load a preview only after a click on it"),
            );
        let sending = Card::titled("Sending").row(
            switch_row(
                "allow-duplicate-messages",
                "Allow duplicate messages",
                |s| &mut s.allow_duplicate_messages,
                cx,
            )
            .keywords("same repeat")
            .description("Get repeated messages past Twitch's unique-chat check"),
        );

        vec![messages, buttons, previews, sending]
    }
}
