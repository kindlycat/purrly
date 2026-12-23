//! The Chat page.

use gpui::prelude::FluentBuilder as _;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::color_picker::{ColorPicker, ColorPickerState};
use gpui_kit::component::input::Input;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::slider::Slider;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::*;

use super::{SettingsWindow, setting_checkbox};
use crate::config::{self, Settings};

impl SettingsWindow {
    pub(super) fn set_scrollback(&mut self, text: &str, cx: &mut Context<Self>) {
        match text.trim().parse::<usize>() {
            Ok(n) if n >= 50 => self.update_settings(cx, |s| s.scrollback_lines = n),
            _ => {}
        }
    }

    /// The custom mention-sound row: a native file picker button, the chosen
    /// file's name, and a reset to the bundled sound.
    fn render_mention_sound_picker(&self, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme().colors;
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
        h_flex()
            .gap_3()
            .items_center()
            .child(div().text_sm().child("Mention sound"))
            .child(
                Button::new("mention-sound-choose")
                    .ghost()
                    .xsmall()
                    .label("Choose file…")
                    .on_click(cx.listener(|this, _, _window, cx| {
                        this.pick_mention_sound_file(cx);
                    })),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(colors.muted_foreground)
                    .child(display),
            )
            .when(custom.is_some(), |el| {
                el.child(
                    Button::new("mention-sound-reset")
                        .ghost()
                        .xsmall()
                        .label("Reset")
                        .on_click(cx.listener(|this, _, _window, cx| {
                            this.sound_error = None;
                            this.update_settings(cx, |s| s.mention_sound_file = None);
                        })),
                )
            })
            .when_some(self.sound_error.clone(), |el, error| {
                el.child(div().text_xs().text_color(colors.danger).child(error))
            })
            .into_any_element()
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

    fn render_timestamp_format(&self, cx: &mut Context<Self>) -> Div {
        let settings = config::settings();
        let current = crate::chat::TimestampFormat::from_key(&settings.timestamp_format);
        let weak = cx.weak_entity();
        h_flex()
            .gap_2()
            .items_center()
            .child(div().text_sm().child("Message timestamp format"))
            .child(
                Button::new("timestamp-format")
                    .ghost()
                    .xsmall()
                    .label(current.label())
                    .dropdown_menu(move |menu, _window, _cx| {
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
                    }),
            )
    }

    pub(super) fn render_chat(&self, cx: &mut Context<Self>) -> AnyElement {
        let settings = config::settings();
        let mention_sound_picker = self.render_mention_sound_picker(cx);

        let highlight_row = |id: &'static str,
                             label: &'static str,
                             checked: bool,
                             set: fn(&mut Settings, bool),
                             picker: &Entity<ColorPickerState>| {
            h_flex()
                .gap_3()
                .items_center()
                .child(setting_checkbox(id, label, checked, set, cx))
                .child(
                    h_flex()
                        .gap_1()
                        .items_center()
                        .child(div().size(px(8.0)))
                        .child(ColorPicker::new(picker).xsmall()),
                )
                .into_any_element()
        };

        v_flex()
            .gap_4()
            .child(setting_checkbox(
                "message-separators",
                "Display messages with separator",
                settings.message_separators,
                |s, v| s.message_separators = v,
                cx,
            ))
            .child(setting_checkbox(
                "alternating-rows",
                "Display messages with alternating background colors",
                settings.alternating_rows,
                |s, v| s.alternating_rows = v,
                cx,
            ))
            .child(setting_checkbox(
                "mention-username-colors",
                "Display mentions in chat with username colors",
                settings.mention_username_colors,
                |s, v| s.mention_username_colors = v,
                cx,
            ))
            .child(setting_checkbox(
                "mention-sound",
                "Play sound on mention",
                settings.mention_sound,
                |s, v| s.mention_sound = v,
                cx,
            ))
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(div().text_sm().child("Mention sound volume"))
                    .child(
                        div()
                            .w(px(160.0))
                            .child(Slider::new(&self.controls.mention_volume).horizontal()),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(format!("{:.0}%", settings.mention_sound_volume * 100.0)),
                    ),
            )
            .child(mention_sound_picker)
            .child(highlight_row(
                "highlight-mentions",
                "Highlight mentions",
                settings.highlight_mentions,
                |s, v| s.highlight_mentions = v,
                &self.controls.mention_picker,
            ))
            .child(highlight_row(
                "highlight-own",
                "Highlight my messages",
                settings.highlight_own,
                |s, v| s.highlight_own = v,
                &self.controls.own_picker,
            ))
            .child(setting_checkbox(
                "preview-images",
                "Preview images",
                settings.preview_images,
                |s, v| s.preview_images = v,
                cx,
            ))
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(div().text_sm().child("Max preview image size (MB)"))
                    .child(
                        div()
                            .w(px(120.0))
                            .child(Input::new(&self.controls.preview_max_input).xsmall()),
                    ),
            )
            .child(setting_checkbox(
                "preview-clips",
                "Preview clips",
                settings.preview_clips,
                |s, v| s.preview_clips = v,
                cx,
            ))
            .child(setting_checkbox(
                "allow-duplicate-messages",
                "Allow duplicate messages (bypass unique-chat)",
                settings.allow_duplicate_messages,
                |s, v| s.allow_duplicate_messages = v,
                cx,
            ))
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(div().text_sm().child("Scrollback lines"))
                    .child(
                        div()
                            .w(px(120.0))
                            .child(Input::new(&self.controls.scrollback_input).xsmall()),
                    ),
            )
            .child(self.render_timestamp_format(cx))
            .into_any_element()
    }
}
