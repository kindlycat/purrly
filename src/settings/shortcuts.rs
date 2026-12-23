//! Configurable shortcuts: binding them, recording new ones, and their page.

use gpui::prelude::FluentBuilder as _;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::*;

use super::SettingsWindow;
use crate::config::{self, Settings};

/// A shortcut that can be re-bound in the settings.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Shortcut {
    Reply,
    Mentions,
    OpenStream,
    Resync,
    Pin,
    NextPreset,
    PreviousPreset,
    /// Modifier prefix for switching to tab N (`<prefix>-1` .. `<prefix>-9`).
    TabPrefix,
}

/// Key context of the main chat window's root (where the configurable
/// shortcuts are matched).
pub const APP_KEY_CONTEXT: &str = "PurrlyApp";

/// (Re)binds the configurable shortcuts from the current settings, replacing
/// any previous shortcut bindings.
pub fn bind_shortcuts(cx: &mut App) {
    let settings = config::settings();
    let keymap = cx.key_bindings();
    let (mut kept, replaced): (Vec<KeyBinding>, bool) = {
        let map = keymap.borrow();
        let mut kept = Vec::new();
        let mut replaced = false;
        for binding in map.bindings() {
            // Namespaced actions (`purrly::SelectTab`) carry their namespace
            // in `name()`; compare the bare type name so old bindings are
            // actually removed when a shortcut changes.
            let name = binding.action().name();
            let bare = name.rsplit("::").next().unwrap_or(name);
            if matches!(
                bare,
                "ReplyMentions"
                    | "ToggleMentions"
                    | "OpenTabStream"
                    | "ResyncEmotes"
                    | "TogglePin"
                    | "NextPreset"
                    | "PreviousPreset"
                    | "SelectTab"
            ) {
                replaced = true;
            } else {
                kept.push(binding.clone());
            }
        }
        (kept, replaced)
    };
    let fresh = shortcut_bindings(cx, &settings);
    if replaced {
        // `Keymap` has no per-binding removal: rebuild without the old ones.
        keymap.borrow_mut().clear();
        kept.extend(fresh);
        keymap.borrow_mut().add_bindings(kept);
    } else {
        keymap.borrow_mut().add_bindings(fresh);
    }
    cx.refresh_windows();
}

fn shortcut_bindings(cx: &App, settings: &Settings) -> Vec<KeyBinding> {
    let mut bindings = Vec::new();
    let context = gpui_kit::KeyBindingContextPredicate::parse(APP_KEY_CONTEXT)
        .ok()
        .map(std::rc::Rc::new);
    let mut push = |keys: &str, action: Box<dyn Action>| {
        let keys = keys.trim();
        if keys.is_empty() {
            return;
        }
        if let Ok(binding) = KeyBinding::load(keys, action, context.clone(), false, None, cx) {
            bindings.push(binding);
        }
    };
    for (keys, action_name) in [
        (settings.shortcut_reply.as_str(), "reply"),
        (settings.shortcut_mentions.as_str(), "mentions"),
        (settings.shortcut_open_stream.as_str(), "open-stream"),
        (settings.shortcut_resync.as_str(), "resync"),
        (settings.shortcut_pin.as_str(), "pin"),
    ] {
        let action: Box<dyn Action> = match action_name {
            "reply" => Box::new(crate::actions::ReplyMentions),
            "mentions" => Box::new(crate::actions::ToggleMentions),
            "open-stream" => Box::new(crate::actions::OpenTabStream),
            "pin" => Box::new(crate::actions::TogglePin),
            _ => Box::new(crate::actions::ResyncEmotes),
        };
        push(keys, action);
    }
    // Switch to tab N: `<prefix>-1` .. `<prefix>-9`. The prefix is modifiers
    // only (`control`/`cmd` normalized to the portable spellings).
    let prefix: String = settings
        .shortcut_tab
        .trim()
        .split('-')
        .map(|part| {
            let lower = part.to_ascii_lowercase();
            match lower.as_str() {
                "control" => "ctrl".to_string(),
                "cmd" => "secondary".to_string(),
                _ => lower,
            }
        })
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    if !prefix.is_empty() {
        for index in 1..=9 {
            push(
                &format!("{prefix}-{index}"),
                Box::new(crate::actions::SelectTab { index }),
            );
        }
    }
    bindings.extend(preset_bindings(cx, settings));
    bindings
}

/// The key contexts of the preset shortcuts. Text inputs use `ctrl-[` and
/// `ctrl-]` for outdent and indent on Windows/Linux, and the message box
/// usually has focus, so they are also bound inside inputs: at that depth the
/// later binding (ours) wins.
const PRESET_KEY_CONTEXTS: [&str; 2] = [APP_KEY_CONTEXT, "PurrlyApp > Input"];

fn preset_bindings(cx: &App, settings: &Settings) -> Vec<KeyBinding> {
    let mut bindings = Vec::new();
    for context in PRESET_KEY_CONTEXTS {
        let context = gpui_kit::KeyBindingContextPredicate::parse(context)
            .ok()
            .map(std::rc::Rc::new);
        let actions: [(&str, Box<dyn Action>); 2] = [
            (
                &settings.shortcut_next_preset,
                Box::new(crate::actions::NextPreset),
            ),
            (
                &settings.shortcut_previous_preset,
                Box::new(crate::actions::PreviousPreset),
            ),
        ];
        for (keys, action) in actions {
            let keys = keys.trim();
            if !keys.is_empty()
                && let Ok(binding) =
                    KeyBinding::load(keys, action, context.clone(), false, None, cx)
            {
                bindings.push(binding);
            }
        }
    }
    bindings
}

impl SettingsWindow {
    pub(super) fn render_shortcuts(&self, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme().colors;
        let settings = config::settings();

        let shortcut_button =
            |shortcut: Shortcut, binding: &str, default: &'static str| -> AnyElement {
                let capturing = self.capturing == Some(shortcut);
                let label = if capturing {
                    "Press keys…".to_string()
                } else {
                    format_key_binding(binding)
                };
                Button::new(ElementId::Name(format!("shortcut-{default}").into()))
                    .ghost()
                    .xsmall()
                    .when(capturing, |b| b.primary())
                    .label(label)
                    .on_click(cx.listener(move |this, _, _window, cx| {
                        this.capturing = Some(shortcut);
                        cx.notify();
                    }))
                    .into_any_element()
            };

        let shortcut_row = |label: &'static str, description: &'static str, button: AnyElement| {
            h_flex()
                .w_full()
                .gap_4()
                .items_center()
                .justify_between()
                .child(
                    v_flex().child(div().text_sm().child(label)).child(
                        div()
                            .text_xs()
                            .text_color(colors.muted_foreground)
                            .child(description),
                    ),
                )
                .child(button)
                .into_any_element()
        };

        v_flex()
            .gap_4()
            .child(shortcut_row(
                "Fast reply",
                "Open the list of recent mentions to reply to",
                shortcut_button(Shortcut::Reply, &settings.shortcut_reply, "reply"),
            ))
            .child(shortcut_row(
                "Open mentions",
                "Show or hide the mentions archive",
                shortcut_button(Shortcut::Mentions, &settings.shortcut_mentions, "mentions"),
            ))
            .child(shortcut_row(
                "Open stream in browser",
                "Open the active tab's Twitch stream in the browser",
                shortcut_button(
                    Shortcut::OpenStream,
                    &settings.shortcut_open_stream,
                    "open-stream",
                ),
            ))
            .child(shortcut_row(
                "Reload emotes/badges",
                "Drop the emote caches and reload emotes and badges",
                shortcut_button(Shortcut::Resync, &settings.shortcut_resync, "resync"),
            ))
            .child(shortcut_row(
                "Pin window on top",
                "Toggle whether the window floats above all other windows",
                shortcut_button(Shortcut::Pin, &settings.shortcut_pin, "pin"),
            ))
            .child(shortcut_row(
                "Next preset",
                "Switch to the next settings preset",
                shortcut_button(
                    Shortcut::NextPreset,
                    &settings.shortcut_next_preset,
                    "next-preset",
                ),
            ))
            .child(shortcut_row(
                "Previous preset",
                "Switch to the previous settings preset",
                shortcut_button(
                    Shortcut::PreviousPreset,
                    &settings.shortcut_previous_preset,
                    "previous-preset",
                ),
            ))
            .child(shortcut_row(
                "Switch to tab",
                "Modifier for switching to tab 1–9: press a modifier to record it",
                shortcut_button(
                    Shortcut::TabPrefix,
                    &format!("{}-1", settings.shortcut_tab),
                    "tab-prefix",
                ),
            ))
            .child(
                v_flex()
                    .gap_1()
                    .child(div().text_sm().child("Pause scrolling"))
                    .child(
                        div()
                            .text_xs()
                            .text_color(colors.muted_foreground)
                            .child("Modifier that pauses auto-scrolling while held"),
                    )
                    .child(
                        h_flex().gap_2().mt_1().children(
                            [
                                ("option", pause_label("Option", "Alt")),
                                ("cmd", pause_label("Cmd", "Ctrl")),
                                ("control", "Ctrl"),
                                ("shift", "Shift"),
                            ]
                            .into_iter()
                            .map(|(value, label)| {
                                let active = settings.pause_scroll_modifier == value;
                                let weak = cx.weak_entity();
                                Button::new(ElementId::Name(
                                    format!("pause-modifier-{label}").into(),
                                ))
                                .xsmall()
                                .when(active, |b| b.primary())
                                .label(label)
                                .on_click(move |_, _, cx| {
                                    if let Some(app) = weak.upgrade() {
                                        app.update(cx, |this, cx| {
                                            this.update_settings(cx, |s| {
                                                s.pause_scroll_modifier = value.to_string()
                                            });
                                        });
                                    }
                                })
                            }),
                        ),
                    ),
            )
            .into_any_element()
    }

    /// A modifier press while capturing the tab-switch prefix: records the
    /// held modifiers as `<prefix>` (so `<prefix>-1` .. `<prefix>-9` switch
    /// tabs). Modifier keys arrive as `ModifiersChanged`, not `KeyDown`.
    pub(super) fn on_capture_modifiers(
        &mut self,
        event: &ModifiersChangedEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.capturing != Some(Shortcut::TabPrefix) {
            return false;
        }
        let m = event.modifiers;
        let mut parts: Vec<&str> = Vec::new();
        if m.control {
            parts.push("ctrl");
        }
        if m.alt {
            parts.push("alt");
        }
        if m.platform {
            parts.push("secondary");
        }
        if m.shift {
            parts.push("shift");
        }
        // Only record when a modifier is held (ignore the release to none).
        if parts.is_empty() {
            return true;
        }
        parts.sort_unstable();
        let binding = parts.join("-");
        self.update_settings(cx, |s| s.shortcut_tab = binding);
        self.capturing = None;
        cx.notify();
        true
    }

    /// A key press while capturing a shortcut: records the combination.
    pub(super) fn on_capture_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) -> bool {
        let Some(shortcut) = self.capturing else {
            return false;
        };
        let key = event.keystroke.key.to_ascii_lowercase();
        // Escape cancels, plain modifiers are ignored (wait for the key).
        if key == "escape" {
            self.capturing = None;
            cx.notify();
            return true;
        }
        let m = &event.keystroke.modifiers;
        let mut parts: Vec<&str> = Vec::new();
        if m.control {
            parts.push("ctrl");
        }
        if m.alt {
            parts.push("alt");
        }
        if m.platform {
            // Record the portable `secondary` modifier (Cmd on macOS, Ctrl
            // on Windows/Linux) instead of a platform-specific `cmd`.
            parts.push("secondary");
        }
        if m.shift {
            parts.push("shift");
        }
        if [
            "shift", "control", "alt", "platform", "cmd", "ctrl", "option",
        ]
        .contains(&key.as_str())
        {
            return true;
        }
        // The tab prefix is captured from modifier presses
        // (`on_capture_modifiers`); ignore ordinary keys here.
        if shortcut == Shortcut::TabPrefix {
            return true;
        }
        parts.push(&key);
        let binding = parts.join("-");
        match shortcut {
            Shortcut::Reply => self.update_settings(cx, |s| s.shortcut_reply = binding),
            Shortcut::Mentions => self.update_settings(cx, |s| s.shortcut_mentions = binding),
            Shortcut::OpenStream => self.update_settings(cx, |s| s.shortcut_open_stream = binding),
            Shortcut::Resync => self.update_settings(cx, |s| s.shortcut_resync = binding),
            Shortcut::Pin => self.update_settings(cx, |s| s.shortcut_pin = binding),
            Shortcut::NextPreset => self.update_settings(cx, |s| s.shortcut_next_preset = binding),
            Shortcut::PreviousPreset => {
                self.update_settings(cx, |s| s.shortcut_previous_preset = binding)
            }
            Shortcut::TabPrefix => unreachable!(),
        }
        self.capturing = None;
        cx.notify();
        true
    }
}

/// A pause-scroll modifier label: the macOS name on macOS, the PC name
/// elsewhere.
fn pause_label(mac: &'static str, other: &'static str) -> &'static str {
    if cfg!(target_os = "macos") {
        mac
    } else {
        other
    }
}

/// "secondary-r" -> "⌘ R" on macOS, "Ctrl R" elsewhere; "cmd-r" -> "⌘ R".
pub(super) fn format_key_binding(binding: &str) -> String {
    let mac = cfg!(target_os = "macos");
    binding
        .split('-')
        .map(|part| {
            if mac {
                match part {
                    "cmd" | "secondary" => return "⌘".to_string(),
                    "ctrl" | "control" => return "⌃".to_string(),
                    "alt" | "option" => return "⌥".to_string(),
                    "shift" => return "⇧".to_string(),
                    _ => {}
                }
            } else {
                match part {
                    "cmd" | "secondary" | "ctrl" | "control" => {
                        return "Ctrl".to_string();
                    }
                    "alt" | "option" => return "Alt".to_string(),
                    "shift" => return "Shift".to_string(),
                    _ => {}
                }
            }
            if part.len() == 1 {
                part.to_uppercase()
            } else {
                part.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui's glob brings its own `#[test]` along.
    use super::{PRESET_KEY_CONTEXTS, Settings};
    use gpui_kit::{
        KeyBinding, KeyBindingContextPredicate, KeyContext, Keymap, Keystroke, actions,
    };

    actions!(preset_test, [Preset, Indent]);

    #[test]
    fn preset_shortcuts_win_inside_the_message_box() {
        let keys = Settings::default();
        assert_eq!(keys.shortcut_next_preset, "ctrl-]");
        assert_eq!(keys.shortcut_previous_preset, "ctrl-[");
        for context in PRESET_KEY_CONTEXTS {
            assert!(KeyBindingContextPredicate::parse(context).is_ok());
        }
        // The input's own binding comes first, as it does at startup.
        let mut keymap = Keymap::default();
        keymap.add_bindings([KeyBinding::new("ctrl-]", Indent, Some("Input"))]);
        keymap.add_bindings(
            PRESET_KEY_CONTEXTS.map(|context| KeyBinding::new("ctrl-]", Preset, Some(context))),
        );
        let focused: Vec<KeyContext> = ["Root", "PurrlyApp", "Input"]
            .map(|c| KeyContext::parse(c).unwrap())
            .into();
        let (matches, _) =
            keymap.bindings_for_input(&[Keystroke::parse("ctrl-]").unwrap()], &focused);
        assert!(matches[0].action().partial_eq(&Preset));
    }
}
