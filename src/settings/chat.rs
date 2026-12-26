//! The Chat page.

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::h_flex;
use gpui_kit::component::input::Input;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::slider::Slider;
use gpui_kit::*;

use super::layout::{Card, Row, dropdown_button, pill_button, switch_row};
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

    /// The custom mention-sound row: the chosen file's name, a native file
    /// picker button, and a reset to the bundled sound.
    fn render_mention_sound_picker(&self, cx: &mut Context<Self>) -> Row {
        let settings = config::settings();
        let custom = settings
            .mention_sound_file
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty());
        let display = custom
            .map(|p| {
                std::path::Path::new(p)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(p)
                    .to_string()
            })
            .unwrap_or_else(|| "Default".to_string());
        let control = h_flex()
            .gap_3()
            .items_center()
            .child(
                div()
                    .max_w(px(180.0))
                    .truncate()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(display),
            )
            .child(
                pill_button("mention-sound-choose")
                    .label("Choose file…")
                    .on_click(cx.listener(|this, _, _window, cx| {
                        this.pick_mention_sound_file(cx);
                    })),
            );
        Row::new("Sound file", control)
            .keywords("notification custom")
            .error(self.sound_error.clone())
            .reset(reset_button(
                "mention-sound-file",
                |s| &mut s.mention_sound_file,
                cx,
            ))
    }

    /// Opens the platform file chooser for a custom mention sound, validates
    /// the picked file decodes as audio, then saves it to the settings.
    fn pick_mention_sound_file(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        cx.spawn(async move |weak, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            // Decode off the UI thread; a big file's read must not stall
            // the settings window.
            let validate_path = path.clone();
            let result = cx
                .background_spawn(async move { crate::sound::validate_sound_file(&validate_path) })
                .await;
            let _ = weak.update(cx, |this, cx| match result {
                Ok(()) => {
                    this.sound_error = None;
                    let path = path.to_string_lossy().to_string();
                    this.update_settings(cx, |s| s.mention_sound_file = Some(path));
                }
                Err(error) => {
                    this.sound_error = Some(error);
                    cx.notify();
                }
            });
        })
        .detach();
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
        let settings = config::settings();
        let number = |input| div().w(px(80.0)).child(Input::new(input).small());
        let volume = h_flex()
            .gap_3()
            .items_center()
            .child(
                div()
                    .w(px(160.0))
                    .child(Slider::new(&self.controls.mention_volume).horizontal()),
            )
            .child(
                div()
                    .w(px(40.0))
                    .text_sm()
                    .text_right()
                    .text_color(cx.theme().muted_foreground)
                    .child(format!("{:.0}%", settings.mention_sound_volume * 100.0)),
            );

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
        let sound = Card::titled("Mention sound")
            .row(
                switch_row(
                    "mention-sound",
                    "Play a sound when mentioned",
                    |s| &mut s.mention_sound,
                    cx,
                )
                .keywords("notification ping mute"),
            )
            .row(
                Row::new("Volume", volume)
                    .keywords("loudness")
                    .reset(reset_button(
                        "mention-volume",
                        |s| &mut s.mention_sound_volume,
                        cx,
                    )),
            )
            .row(self.render_mention_sound_picker(cx));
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

        vec![messages, buttons, sound, previews, sending]
    }
}
