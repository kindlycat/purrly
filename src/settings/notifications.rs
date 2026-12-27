//! The Notifications page.

use gpui::prelude::FluentBuilder as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::slider::Slider;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::*;

use super::layout::{Card, Row, dropdown_button, switch_row};
use super::{SettingsWindow, changed_value, default_value, reset_button, undo_button};
use crate::app::{system_notifications_refused, system_notifications_supported};
use crate::config::{self, NOTIFICATION_POSITIONS, SoundEvent};
use crate::sound;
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
        let mentions = Card::titled("Mentions").rows(self.sound_rows(SoundEvent::Mention, cx));
        let live = self.event_card(
            "Stream goes online",
            switch_row(
                "notify-live",
                "Show a notification",
                |s| &mut s.notify_live,
                cx,
            )
            .description("For the channels open in tabs")
            .keywords("live start notify"),
            SoundEvent::Live,
            config::settings().notify_live,
            cx,
        );
        let whispers = self.event_card(
            "Whispers",
            switch_row(
                "notify-whispers",
                "Show a notification",
                |s| &mut s.notify_whispers,
                cx,
            )
            .description("Somebody sends you a private message. Shown until you close it")
            .keywords("private message dm reply notify"),
            SoundEvent::Whisper,
            config::settings().notify_whispers,
            cx,
        );
        let in_app = Card::titled("In-app notifications").row(position_row(cx));
        let mut cards = vec![in_app, Card::new().row(system), mentions, live, whispers];
        // Updates are only looked for where they can be installed.
        if cfg!(any(target_os = "macos", target_os = "windows")) {
            cards.push(
                self.event_card(
                    "Updates",
                    switch_row(
                        "notify-updates",
                        "Show a notification",
                        |s| &mut s.notify_updates,
                        cx,
                    )
                    .description("A new version of Purrly is available")
                    .keywords("release notify"),
                    SoundEvent::Update,
                    config::settings().notify_updates,
                    cx,
                ),
            );
        }
        cards
    }

    /// The card of an event with a notification. The sound comes with that, so
    /// its rows are only there while the notification is turned on.
    fn event_card(
        &self,
        heading: &'static str,
        notify: Row,
        event: SoundEvent,
        notifies: bool,
        cx: &mut Context<Self>,
    ) -> Card {
        let card = Card::titled(heading).row(notify);
        if notifies {
            card.rows(self.sound_rows(event, cx))
        } else {
            card
        }
    }

    /// The rows for the sound of `event`: whether to play it, which one and how
    /// loud.
    fn sound_rows(&self, event: SoundEvent, cx: &mut Context<Self>) -> [Row; 3] {
        let (on_id, sound_id, volume_id) = match event {
            SoundEvent::Mention => ("mention-sound", "mention-sound-file", "mention-volume"),
            SoundEvent::Live => ("live-sound", "live-sound-file", "live-volume"),
            SoundEvent::Whisper => ("whisper-sound", "whisper-sound-file", "whisper-volume"),
            SoundEvent::Update => ("update-sound", "update-sound-file", "update-volume"),
        };
        let fields = event.fields();
        let volume = *(fields.volume)(&mut (*config::settings()).clone());
        let volume = h_flex()
            .gap_3()
            .items_center()
            .child(
                div()
                    .w(px(160.0))
                    .child(Slider::new(&self.controls.sound_volumes[event as usize]).horizontal()),
            )
            .child(
                div()
                    .w(px(40.0))
                    .text_sm()
                    .text_right()
                    .text_color(cx.theme().muted_foreground)
                    .child(format!("{:.0}%", volume * 100.0)),
            );
        [
            switch_row(on_id, "Play a sound", fields.on, cx).keywords("notification ping mute"),
            self.sound_row(sound_id, event, cx),
            Row::new("Volume", volume)
                .keywords("sound loudness")
                .reset(reset_button(volume_id, fields.volume, cx)),
        ]
    }

    /// The row to pick the sound for `event`: a bundled one or a file.
    fn sound_row(&self, id: &'static str, event: SoundEvent, cx: &mut Context<Self>) -> Row {
        let fields = event.fields();
        let mut settings = (*config::settings()).clone();
        let bundled = sound::bundled((fields.name)(&mut settings));
        let custom = (fields.file)(&mut settings).as_deref().map(file_name);
        let current = match &custom {
            Some(name) => shortened(name),
            None => bundled.label.to_string(),
        };
        let weak = cx.weak_entity();
        let picker = dropdown_button(id, current, cx).dropdown_menu(move |mut menu, _, _| {
            for choice in sound::BUNDLED {
                let selected = custom.is_none() && choice.key == bundled.key;
                let clicked = weak.clone();
                menu = menu.item(
                    sound_item(choice.label.into(), event, Some(choice.key), weak.clone())
                        .checked(selected)
                        .on_click(move |_, _, cx| {
                            let _ = clicked.update(cx, |this, cx| {
                                this.set_sound(event, choice.key, cx);
                            });
                        }),
                );
            }
            menu = menu.separator();
            if let Some(name) = &custom {
                menu = menu.item(
                    sound_item(shortened(name).into(), event, None, weak.clone()).checked(true),
                );
            }
            let weak = weak.clone();
            menu.item(
                PopupMenuItem::new("Choose file…").on_click(move |_, _, cx| {
                    let _ = weak.update(cx, |this, cx| this.pick_sound_file(event, cx));
                }),
            )
        });
        let weak = cx.weak_entity();
        let picker = picker.on_open_change(move |open, _, cx| {
            if !open {
                let _ = weak.update(cx, |this, _| this.end_hover());
            }
        });
        let changed = changed_value(&settings, fields.name).is_some()
            || changed_value(&settings, fields.file).is_some();
        let reset = changed.then(|| {
            undo_button(id).on_click(cx.listener(move |this, _, _, cx| {
                this.set_sound(event, &default_value(event.fields().name), cx);
            }))
        });
        let error = self.sound_error.as_ref();
        Row::new("Sound", picker)
            .keywords("notification custom file")
            .error(
                error
                    .filter(|(failed, _)| *failed == event)
                    .map(|(_, error)| error.clone()),
            )
            .reset(reset)
    }

    /// Plays the sound under the pointer in the menu of `event` until the
    /// pointer leaves it: the bundled sound `key`, or the custom one.
    fn hover_sound(
        &mut self,
        event: SoundEvent,
        key: Option<&'static str>,
        hovered: bool,
        cx: &mut Context<Self>,
    ) {
        if hovered {
            let play = cx.spawn(async move |_, cx| {
                cx.background_executor().timer(HOVER_DELAY).await;
                sound::preview(event, key);
            });
            self.hovered_sound = Some((key, play));
        } else if self.hovered_sound.as_ref().is_some_and(|(k, _)| *k == key) {
            // Otherwise the pointer is on another one already.
            self.end_hover();
        }
    }

    /// Ends the sound played for the pointer being on it.
    fn end_hover(&mut self) {
        if self.hovered_sound.take().is_some() {
            sound::stop_preview();
        }
    }

    /// Uses a bundled sound for `event`.
    fn set_sound(&mut self, event: SoundEvent, key: &str, cx: &mut Context<Self>) {
        self.sound_error = None;
        self.end_hover();
        self.update_settings(cx, |s| {
            let fields = event.fields();
            *(fields.name)(s) = key.to_string();
            *(fields.file)(s) = None;
        });
    }

    /// Opens the platform file chooser for a custom sound, validates the picked
    /// file decodes as audio, then saves it to the settings.
    fn pick_sound_file(&mut self, event: SoundEvent, cx: &mut Context<Self>) {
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
                .background_spawn(async move { sound::validate_sound_file(&validate_path) })
                .await;
            let _ = weak.update(cx, |this, cx| match result {
                Ok(()) => {
                    this.sound_error = None;
                    let path = path.to_string_lossy().to_string();
                    this.update_settings(cx, |s| *(event.fields().file)(s) = Some(path));
                }
                Err(error) => {
                    this.sound_error = Some((event, error));
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

/// How long the pointer rests on a sound in the menu before it is played, so
/// that moving across the menu does not play them all.
const HOVER_DELAY: std::time::Duration = std::time::Duration::from_millis(150);

/// A sound in the menu of `event`, played while the pointer is on it.
fn sound_item(
    label: SharedString,
    event: SoundEvent,
    key: Option<&'static str>,
    settings: WeakEntity<SettingsWindow>,
) -> PopupMenuItem {
    let name = label.clone();
    PopupMenuItem::element(move |_, _| {
        let settings = settings.clone();
        h_flex()
            .id(ElementId::Name(
                format!("sound-{}", key.unwrap_or("custom")).into(),
            ))
            .flex_1()
            // As high as the row, so that all of it counts.
            .min_h(rems(1.625))
            .child(name.clone())
            .on_hover(move |hovered, _, cx| {
                let _ = settings.update(cx, |this, cx| this.hover_sound(event, key, *hovered, cx));
            })
    })
    .accessibility_label(label)
}

/// The name of the file at `path`.
fn file_name(path: &str) -> String {
    let name = std::path::Path::new(path.trim()).file_name();
    name.and_then(|n| n.to_str()).unwrap_or(path).to_string()
}

/// `name`, cut off when it is too long for a button.
fn shortened(name: &str) -> String {
    const MAX: usize = 24;
    if name.chars().count() <= MAX {
        return name.to_string();
    }
    let start: String = name.chars().take(MAX - 1).collect();
    format!("{start}…")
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
