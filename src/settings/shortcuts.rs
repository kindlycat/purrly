//! Configurable shortcuts: binding them, recording new ones, and their page.

use gpui::prelude::FluentBuilder as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{DialogAction, DialogClose, DialogFooter};
use gpui_kit::component::h_flex;
use gpui_kit::*;

use super::layout::{Card, Row, pill_button, segmented};
use super::{SettingsWindow, reset_button, undo_button};
use crate::config::{self, Settings};

/// A shortcut that can be re-bound in the settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Shortcut {
    Reply,
    Mentions,
    Emotes,
    SentMessages,
    OpenStream,
    Resync,
    Pin,
    Settings,
    NextPreset,
    PreviousPreset,
    /// Modifier prefix for switching to tab N (`<prefix>-1` .. `<prefix>-9`).
    TabPrefix,
}

impl Shortcut {
    const ALL: [Self; 11] = [
        Self::Reply,
        Self::Mentions,
        Self::Emotes,
        Self::SentMessages,
        Self::OpenStream,
        Self::Resync,
        Self::Pin,
        Self::Settings,
        Self::NextPreset,
        Self::PreviousPreset,
        Self::TabPrefix,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Reply => "Fast reply",
            Self::Mentions => "Open mentions",
            Self::Emotes => "Open emote panel",
            Self::SentMessages => "Search sent messages",
            Self::OpenStream => "Open stream in browser",
            Self::Resync => "Reload emotes/badges",
            Self::Pin => "Pin window on top",
            Self::Settings => "Open settings",
            Self::NextPreset => "Next preset",
            Self::PreviousPreset => "Previous preset",
            Self::TabPrefix => "Switch to tab",
        }
    }

    fn binding(self, settings: &Settings) -> &str {
        match self {
            Self::Reply => &settings.shortcut_reply,
            Self::Mentions => &settings.shortcut_mentions,
            Self::Emotes => &settings.shortcut_emotes,
            Self::SentMessages => &settings.shortcut_sent,
            Self::OpenStream => &settings.shortcut_open_stream,
            Self::Resync => &settings.shortcut_resync,
            Self::Pin => &settings.shortcut_pin,
            Self::Settings => &settings.shortcut_settings,
            Self::NextPreset => &settings.shortcut_next_preset,
            Self::PreviousPreset => &settings.shortcut_previous_preset,
            Self::TabPrefix => &settings.shortcut_tab,
        }
    }

    /// Binds the shortcut to `binding`; an empty one unsets it.
    fn set_binding(self, settings: &mut Settings, binding: String) {
        let slot = match self {
            Self::Reply => &mut settings.shortcut_reply,
            Self::Mentions => &mut settings.shortcut_mentions,
            Self::Emotes => &mut settings.shortcut_emotes,
            Self::SentMessages => &mut settings.shortcut_sent,
            Self::OpenStream => &mut settings.shortcut_open_stream,
            Self::Resync => &mut settings.shortcut_resync,
            Self::Pin => &mut settings.shortcut_pin,
            Self::Settings => &mut settings.shortcut_settings,
            Self::NextPreset => &mut settings.shortcut_next_preset,
            Self::PreviousPreset => &mut settings.shortcut_previous_preset,
            Self::TabPrefix => &mut settings.shortcut_tab,
        };
        *slot = binding;
    }

    /// Whether `binding` can be recorded for this shortcut.
    fn allows(self, binding: &str) -> bool {
        self.combinations(binding)
            .iter()
            .all(|keys| keys.is_shortcut() && !keys.edits_text())
    }

    /// What to press, shown while recording.
    fn hint(self) -> &'static str {
        let mac = cfg!(target_os = "macos");
        match (self, mac) {
            (Self::TabPrefix, true) => "Press ⌘, ⌃ or ⌥. To include ⇧, hold it first",
            (Self::TabPrefix, false) => "Press Ctrl or Alt. To include Shift, hold it first",
            (_, true) => "Press a key with ⌘, ⌃ or ⌥, or one like F5, Home or Page Up. Esc cancels",
            (_, false) => {
                "Press a key with Ctrl or Alt, or one like F5, Home or Page Up. Esc cancels"
            }
        }
    }

    fn is_changed(self, settings: &Settings) -> bool {
        self.combinations(self.binding(settings))
            != self.combinations(self.binding(&Settings::default()))
    }

    /// `binding` as shown to the user when it is this shortcut's.
    fn format(self, binding: &str) -> String {
        let keys = format_key_binding(binding);
        if self == Self::TabPrefix {
            format!("{keys} 1–9")
        } else {
            keys
        }
    }

    /// The key combinations this shortcut takes up when bound to `binding`.
    fn combinations(self, binding: &str) -> Vec<Combination> {
        let binding = binding.trim();
        if binding.is_empty() {
            Vec::new()
        } else if self == Self::TabPrefix {
            (1..=9)
                .map(|index| Combination::parse(&format!("{binding}-{index}")))
                .collect()
        } else {
            vec![Combination::parse(binding)]
        }
    }
}

/// The keys besides F1–F24 that can be a shortcut without a modifier.
const NAVIGATION_KEYS: [&str; 5] = ["home", "end", "pageup", "pagedown", "insert"];

/// A key combination in a form that compares equal however it was spelled.
#[derive(Debug, Default, PartialEq, Eq)]
struct Combination {
    ctrl: bool,
    alt: bool,
    shift: bool,
    cmd: bool,
    key: String,
}

impl Combination {
    fn parse(binding: &str) -> Self {
        let binding = binding.to_ascii_lowercase();
        let mut this = Self::default();
        let mut rest = binding.as_str();
        // The key itself can be `-`, so only modifiers are split off.
        while let Some((part, tail)) = rest.split_once('-') {
            match part {
                "ctrl" | "control" => this.ctrl = true,
                "alt" | "option" => this.alt = true,
                "shift" => this.shift = true,
                // Cmd on macOS, Ctrl elsewhere.
                "secondary" | "cmd" if cfg!(target_os = "macos") => this.cmd = true,
                "secondary" | "cmd" => this.ctrl = true,
                _ => break,
            }
            rest = tail;
        }
        this.key = rest.to_string();
        this
    }

    /// Whether this is one of [`NAVIGATION_KEYS`] on its own.
    fn is_navigation_key(&self) -> bool {
        let modified = self.ctrl || self.alt || self.shift || self.cmd;
        !modified && NAVIGATION_KEYS.contains(&self.key.as_str())
    }

    /// Whether the system uses these keys to edit text (copy, paste, undo, …)
    /// or, on macOS, to quit: they would stop working in the message box.
    fn edits_text(&self) -> bool {
        let mac = cfg!(target_os = "macos");
        let secondary = if mac {
            self.cmd && !self.ctrl
        } else {
            self.ctrl && !self.cmd
        };
        let key = self.key.as_str();
        secondary
            && !self.alt
            && match self.shift {
                false => {
                    ["a", "c", "v", "x", "z"].contains(&key) || key == if mac { "q" } else { "y" }
                }
                true => key == "z",
            }
    }

    /// Whether this can be a shortcut: it has a modifier other than Shift, or
    /// its key is F1–F24 or a lone navigation key. Anything else is needed for
    /// typing.
    fn is_shortcut(&self) -> bool {
        let function_key = self
            .key
            .strip_prefix('f')
            .and_then(|number| number.parse::<u8>().ok())
            .is_some_and(|number| (1..=24).contains(&number));
        self.ctrl || self.alt || self.cmd || function_key || self.is_navigation_key()
    }
}

/// The other shortcuts that already use a key combination `shortcut` would
/// take up when bound to `binding`.
fn shortcut_conflicts(settings: &Settings, shortcut: Shortcut, binding: &str) -> Vec<Shortcut> {
    let wanted = shortcut.combinations(binding);
    Shortcut::ALL
        .into_iter()
        .filter(|other| {
            *other != shortcut
                && other
                    .combinations(other.binding(settings))
                    .iter()
                    .any(|taken| wanted.contains(taken))
        })
        .collect()
}

/// Binds `shortcut` to `binding`, unsetting the shortcuts that used its keys.
fn assign(settings: &mut Settings, shortcut: Shortcut, binding: String) {
    for other in shortcut_conflicts(settings, shortcut, &binding) {
        other.set_binding(settings, String::new());
    }
    shortcut.set_binding(settings, binding);
}

/// The title and text of the question whether `shortcut` may take `binding`
/// from the shortcuts in `taken`.
fn conflict_question(
    settings: &Settings,
    shortcut: Shortcut,
    binding: &str,
    taken: &[Shortcut],
) -> (String, String) {
    let keys = shortcut.format(binding);
    let label = shortcut.label();
    if shortcut == Shortcut::TabPrefix {
        let used = taken
            .iter()
            .map(|other| {
                let keys = other.format(other.binding(settings));
                format!("{keys} ({})", other.label())
            })
            .collect::<Vec<_>>()
            .join(", ");
        return (
            format!("{keys} includes {used}."),
            format!("Use it for {label} instead?"),
        );
    }
    let names: Vec<_> = taken.iter().map(|other| other.label()).collect();
    let mut text = format!("Use it for {label} instead?");
    if taken.contains(&Shortcut::TabPrefix) {
        let tab = Shortcut::TabPrefix.label();
        text.push_str(&format!(" {tab} will be unset for all tabs 1–9."));
    }
    (format!("{keys} is {}.", names.join(" and ")), text)
}

/// Key context of the main chat window's root (where the configurable
/// shortcuts are matched).
pub const APP_KEY_CONTEXT: &str = "PurrlyApp";

/// The key context of the image viewer. Only the shortcut that opens the
/// settings works there; the others are about the chat.
pub const VIEWER_KEY_CONTEXT: &str = "PurrlyViewer";

/// The symbols on the keys of a US keyboard, without and with Shift.
const US_SYMBOLS: &str = "`-=[]\\;',./0123456789~_+{}|:\"<>?)!@#$%^&*(";

/// What the current layout types with the key that has `symbol` on a US
/// keyboard.
fn typed_by_us_key(cx: &App, symbol: char) -> String {
    let keystroke = Keystroke {
        key: symbol.to_string(),
        ..Default::default()
    };
    cx.keyboard_mapper()
        .map_key_equivalent(keystroke, true)
        .inner()
        .key
        .clone()
}

/// Whether a layout has letters of another alphabet on the symbol
/// keys, like the Russian one with `х` on `[`. Latin layouts can have letters
/// there too (`ü`), but their users expect the symbols where they are printed.
/// `typed` is [`typed_by_us_key`] for the layout.
fn is_non_latin_layout(typed: impl Fn(char) -> String) -> bool {
    "`[];',.".chars().any(|symbol| {
        typed(symbol)
            .chars()
            .any(|c| c.is_alphabetic() && c > '\u{24f}')
    })
}

/// Whether to match shortcuts by the position of their keys on a US keyboard.
/// Only Windows needs it: there GPUI reports Latin letters in any layout, but
/// symbol keys as the current layout types them (`ctrl-[` as `ctrl-х`). On
/// macOS and Linux it falls back to the Latin keys itself.
fn binds_by_position(cx: &App) -> bool {
    cfg!(target_os = "windows") && is_non_latin_layout(|symbol| typed_by_us_key(cx, symbol))
}

/// The US symbol on the key that types `key` in a layout, to record a shortcut
/// that works in every layout. `typed` is [`typed_by_us_key`] for the layout.
fn us_symbol(typed: impl Fn(char) -> String, key: &str) -> Option<String> {
    US_SYMBOLS
        .chars()
        .find(|symbol| typed(*symbol) == key)
        .map(String::from)
}

/// Binds the configurable shortcuts and keeps them working when the keyboard
/// layout changes.
pub fn init_shortcuts(cx: &mut App) {
    bind_shortcuts(cx);
    if cfg!(target_os = "windows") {
        // The bindings hold the keys of the layout they were made in.
        cx.on_keyboard_layout_change(bind_shortcuts).detach();
    }
}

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
                    | "ToggleEmotePanel"
                    | "ToggleSentMessages"
                    | "OpenTabStream"
                    | "ResyncEmotes"
                    | "TogglePin"
                    | "OpenSettings"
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
    let by_position = binds_by_position(cx);
    let mut push_in = |contexts: &[&str], keys: &str, action: Box<dyn Action>| {
        let keys = keys.trim();
        if keys.is_empty() {
            return;
        }
        for context in contexts {
            let context = gpui_kit::KeyBindingContextPredicate::parse(context)
                .ok()
                .map(std::rc::Rc::new);
            if let Ok(binding) =
                KeyBinding::load(keys, action.boxed_clone(), context, by_position, None, cx)
            {
                bindings.push(binding);
            }
        }
    };
    push_in(
        &[VIEWER_KEY_CONTEXT],
        &settings.shortcut_settings,
        Box::new(crate::actions::OpenSettings),
    );
    let mut push = |keys: &str, action| push_in(key_contexts(keys), keys, action);
    for (keys, action_name) in [
        // First, so that a shortcut set to the same keys before these three
        // existed still wins.
        (settings.shortcut_emotes.as_str(), "emotes"),
        (settings.shortcut_sent.as_str(), "sent"),
        (settings.shortcut_settings.as_str(), "settings"),
        (settings.shortcut_reply.as_str(), "reply"),
        (settings.shortcut_mentions.as_str(), "mentions"),
        (settings.shortcut_open_stream.as_str(), "open-stream"),
        (settings.shortcut_resync.as_str(), "resync"),
        (settings.shortcut_pin.as_str(), "pin"),
    ] {
        let action: Box<dyn Action> = match action_name {
            "settings" => Box::new(crate::actions::OpenSettings),
            "reply" => Box::new(crate::actions::ReplyMentions),
            "mentions" => Box::new(crate::actions::ToggleMentions),
            "emotes" => Box::new(crate::actions::ToggleEmotePanel),
            "sent" => Box::new(crate::actions::ToggleSentMessages),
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

/// The app's key context, and text inputs inside it. The message box usually
/// has focus and has its own use for some keys. Bound inside inputs too, a
/// shortcut wins: at that depth the later binding (ours) does.
const INPUT_KEY_CONTEXTS: [&str; 2] = [APP_KEY_CONTEXT, "PurrlyApp > Input"];

/// The key contexts to bind `keys` in. Text inputs move the cursor with the
/// navigation keys; other keys are left to the input.
fn key_contexts(keys: &str) -> &'static [&'static str] {
    if Combination::parse(keys).is_navigation_key() {
        &INPUT_KEY_CONTEXTS
    } else {
        &INPUT_KEY_CONTEXTS[..1]
    }
}

/// The preset shortcuts are always bound inside inputs, which use `ctrl-[` and
/// `ctrl-]` for outdent and indent on Windows/Linux.
fn preset_bindings(cx: &App, settings: &Settings) -> Vec<KeyBinding> {
    let mut bindings = Vec::new();
    let by_position = binds_by_position(cx);
    for context in INPUT_KEY_CONTEXTS {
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
                    KeyBinding::load(keys, action, context.clone(), by_position, None, cx)
            {
                bindings.push(binding);
            }
        }
    }
    bindings
}

impl SettingsWindow {
    fn render_pause_modifier(&self, cx: &Context<Self>) -> Row {
        let settings = config::settings();
        let modifiers = segmented(
            "pause-modifier",
            [
                ("option", pause_label("Option", "Alt")),
                ("cmd", pause_label("Cmd", "Ctrl")),
                ("control", "Ctrl"),
                ("shift", "Shift"),
            ]
            .map(|(value, label)| (value, label.into(), settings.pause_scroll_modifier == value)),
            |s, value| s.pause_scroll_modifier = value.to_string(),
            cx,
        );
        Row::new("Pause scrolling", modifiers)
            .description("Modifier that pauses auto-scrolling while held")
            .keywords("hotkey keyboard keys")
            .reset(reset_button(
                "pause-modifier",
                |s| &mut s.pause_scroll_modifier,
                cx,
            ))
    }

    pub(super) fn render_shortcuts(&self, cx: &mut Context<Self>) -> Vec<Card> {
        let settings = config::settings();

        let shortcut_row = |shortcut: Shortcut, description: &'static str| {
            let binding = shortcut.binding(&settings).trim();
            let capturing = self.capturing == Some(shortcut);
            let label = if capturing {
                "Press keys…".to_string()
            } else if binding.is_empty() {
                "Record shortcut".to_string()
            } else {
                shortcut.format(binding)
            };
            let id = |part: &str| {
                ElementId::Name(format!("shortcut-{part}-{}", shortcut.label()).into())
            };
            let reset = shortcut.is_changed(&settings).then(|| {
                undo_button(shortcut.label()).on_click(cx.listener(move |this, _, window, cx| {
                    let defaults = Settings::default();
                    let binding = shortcut.binding(&defaults).to_string();
                    this.record(shortcut, binding, window, cx);
                }))
            });
            let control = h_flex()
                .gap_2()
                .items_center()
                .when(!binding.is_empty(), |el| {
                    el.child(
                        Button::new(id("remove"))
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::Close))
                            .tooltip("Remove shortcut")
                            .on_click(cx.listener(move |this, _, _window, cx| {
                                this.capturing = None;
                                this.update_settings(cx, |s| {
                                    shortcut.set_binding(s, String::new())
                                });
                            })),
                    )
                })
                .child(
                    pill_button(id("record"))
                        .map(|b| match (capturing, binding.is_empty()) {
                            (true, _) => b.primary(),
                            (false, true) => b.ghost(),
                            (false, false) => b,
                        })
                        .label(label)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            // The keys must not go into the search field.
                            window.focus(&this.focus, cx);
                            this.capturing = Some(shortcut);
                            this.refused_keys = None;
                            cx.notify();
                        })),
                );
            Row::new(shortcut.label(), control)
                .description(match &self.refused_keys {
                    Some(keys) if capturing => {
                        format!("{keys} is needed for editing text or quitting. Press other keys")
                    }
                    _ if capturing => shortcut.hint().to_string(),
                    _ => description.to_string(),
                })
                // The description too: it is replaced while recording.
                .keywords(format!("{description} hotkey keyboard keys"))
                .reset(reset)
        };

        let chat = Card::titled("Chat")
            .row(shortcut_row(
                Shortcut::Reply,
                "Open the list of recent mentions to reply to",
            ))
            .row(shortcut_row(
                Shortcut::Mentions,
                "Show or hide the mentions archive",
            ))
            .row(shortcut_row(
                Shortcut::Emotes,
                "Open or close the emote panel",
            ))
            .row(shortcut_row(
                Shortcut::SentMessages,
                "List the messages you sent in this tab, to use one again",
            ))
            .row(self.render_pause_modifier(cx));
        let window = Card::titled("Window and tabs")
            .row(shortcut_row(
                Shortcut::OpenStream,
                "Open the active tab's Twitch stream in the browser",
            ))
            .row(shortcut_row(
                Shortcut::Pin,
                "Toggle whether the window floats above all other windows",
            ))
            .row(shortcut_row(
                Shortcut::Settings,
                "Open this window, or bring it to the front",
            ))
            .row(shortcut_row(
                Shortcut::TabPrefix,
                "Modifier for switching to tab 1–9: press a modifier to record it",
            ));
        let presets = Card::titled("Presets")
            .row(shortcut_row(
                Shortcut::NextPreset,
                "Switch to the next settings preset",
            ))
            .row(shortcut_row(
                Shortcut::PreviousPreset,
                "Switch to the previous settings preset",
            ));
        let emotes = Card::titled("Emotes").row(shortcut_row(
            Shortcut::Resync,
            "Load emotes and badges again",
        ));

        vec![chat, window, presets, emotes]
    }

    /// Ends the capture with `binding` chosen for `shortcut`: binds it, or
    /// asks first when that takes the keys from another shortcut.
    fn record(
        &mut self,
        shortcut: Shortcut,
        binding: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.capturing = None;
        cx.notify();
        let settings = config::settings();
        let taken = shortcut_conflicts(&settings, shortcut, &binding);
        if taken.is_empty() {
            self.update_settings(cx, |s| assign(s, shortcut, binding));
            return;
        }
        let (title, text) = conflict_question(&settings, shortcut, &binding, &taken);
        let weak = cx.weak_entity();
        window.open_alert_dialog(cx, move |dialog, _, _| {
            let weak = weak.clone();
            let binding = binding.clone();
            dialog
                .width(px(320.))
                .centered()
                .title(title.clone())
                .description(text.clone())
                .footer(
                    DialogFooter::new()
                        .flex_col()
                        .child(
                            DialogAction::new().child(
                                Button::new("use-shortcut")
                                    .primary()
                                    .w_full()
                                    .label(format!("Use for {}", shortcut.label())),
                            ),
                        )
                        .child(
                            DialogClose::new()
                                .trigger(|button| button.secondary().w_full().label("Cancel")),
                        ),
                )
                .on_ok(move |_, _, cx| {
                    if let Some(this) = weak.upgrade() {
                        let binding = binding.clone();
                        this.update(cx, |this, cx| {
                            this.update_settings(cx, |s| assign(s, shortcut, binding));
                        });
                    }
                    true
                })
        });
    }

    /// A modifier press while capturing the tab-switch prefix: records the
    /// held modifiers as `<prefix>` (so `<prefix>-1` .. `<prefix>-9` switch
    /// tabs). Modifier keys arrive as `ModifiersChanged`, not `KeyDown`.
    pub(super) fn on_capture_modifiers(
        &mut self,
        event: &ModifiersChangedEvent,
        window: &mut Window,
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
        // Shift alone is not enough: keep waiting for another modifier.
        if Shortcut::TabPrefix.allows(&binding) {
            self.record(Shortcut::TabPrefix, binding, window, cx);
        }
        true
    }

    /// A key press while capturing a shortcut: records the combination.
    pub(super) fn on_capture_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(shortcut) = self.capturing else {
            return false;
        };
        let mut key = event.keystroke.key.to_ascii_lowercase();
        if binds_by_position(cx)
            && let Some(symbol) = us_symbol(|symbol| typed_by_us_key(cx, symbol), &key)
        {
            key = symbol;
        }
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
        // A key used for typing would no longer reach the message box: keep
        // waiting for another combination.
        if shortcut.allows(&binding) {
            self.record(shortcut, binding, window, cx);
        } else {
            let edits_text = Combination::parse(&binding).edits_text();
            self.refused_keys = edits_text.then(|| shortcut.format(&binding));
            cx.notify();
        }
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
            match part {
                "home" => return "Home".to_string(),
                "end" => return "End".to_string(),
                "pageup" => return "Page Up".to_string(),
                "pagedown" => return "Page Down".to_string(),
                "insert" => return "Insert".to_string(),
                _ => {}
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
    use super::{
        APP_KEY_CONTEXT, INPUT_KEY_CONTEXTS, NAVIGATION_KEYS, Settings, Shortcut, assign,
        conflict_question, is_non_latin_layout, key_contexts, shortcut_conflicts, us_symbol,
    };
    use gpui_kit::{
        KeyBinding, KeyBindingContextPredicate, KeyContext, Keymap, Keystroke, actions,
    };

    actions!(preset_test, [Preset, Indent]);

    /// What the Russian Windows layout types with a US keyboard's symbol keys.
    fn russian(symbol: char) -> String {
        match symbol {
            '`' => 'ё',
            '[' => 'х',
            ']' => 'ъ',
            '{' => 'Х',
            '}' => 'Ъ',
            ';' => 'ж',
            ':' => 'Ж',
            '\'' => 'э',
            '"' => 'Э',
            ',' => 'б',
            '<' => 'Б',
            '.' => 'ю',
            '>' => 'Ю',
            '/' => '.',
            '?' => ',',
            '~' => 'Ё',
            '|' => '/',
            '@' => '"',
            '#' => '№',
            '$' => ';',
            '^' => ':',
            '&' => '?',
            other => other,
        }
        .to_string()
    }

    #[test]
    fn symbol_keys_are_found_by_position_in_non_latin_layouts() {
        let german = |symbol| {
            match symbol {
                ';' => 'ü',
                '\'' => 'ä',
                '`' => 'ö',
                '[' => 'ß',
                other => other,
            }
            .to_string()
        };
        assert!(is_non_latin_layout(russian));
        assert!(!is_non_latin_layout(german));
        assert!(!is_non_latin_layout(String::from));
    }

    #[test]
    fn recorded_symbol_keys_do_not_depend_on_the_layout() {
        for (typed, us) in [
            ("х", "["),
            ("ъ", "]"),
            ("Х", "{"),
            ("б", ","),
            // These symbols are on other keys than in the US layout.
            (".", "/"),
            (",", "?"),
            ("\"", "@"),
            ("1", "1"),
            ("-", "-"),
        ] {
            assert_eq!(us_symbol(russian, typed).as_deref(), Some(us), "{typed}");
        }
        // Letters and named keys are the same in every layout.
        for key in ["r", "f5", "home"] {
            assert_eq!(us_symbol(russian, key), None);
        }
    }

    #[test]
    fn finds_the_shortcuts_that_use_the_same_keys() {
        let mut settings = Settings::default();
        // The defaults are unique, and re-recording a shortcut's own keys is
        // fine.
        for shortcut in Shortcut::ALL {
            let binding = shortcut.binding(&settings);
            assert_eq!(shortcut_conflicts(&settings, shortcut, binding), []);
        }
        let conflicts = |settings: &Settings, binding: &str| {
            shortcut_conflicts(settings, Shortcut::Pin, binding)
        };
        assert_eq!(conflicts(&settings, "secondary-r"), [Shortcut::Reply]);
        assert_eq!(conflicts(&settings, "secondary-shift-r"), []);
        // Tabs 1–9 are taken, 0 is not.
        assert_eq!(conflicts(&settings, "secondary-9"), [Shortcut::TabPrefix]);
        assert_eq!(conflicts(&settings, "secondary-0"), []);
        // The order of the modifiers does not matter, and `-` is a key too.
        settings.shortcut_reply = "shift-alt--".into();
        assert_eq!(conflicts(&settings, "alt-shift--"), [Shortcut::Reply]);
        // Cmd and Ctrl are the same modifier outside macOS.
        settings.shortcut_reply = "secondary-k".into();
        assert_eq!(
            conflicts(&settings, "ctrl-k").is_empty(),
            cfg!(target_os = "macos")
        );
        // Unset shortcuts use no keys.
        for shortcut in Shortcut::ALL {
            shortcut.set_binding(&mut settings, String::new());
        }
        for shortcut in Shortcut::ALL {
            assert_eq!(shortcut_conflicts(&settings, shortcut, ""), []);
        }
    }

    #[test]
    fn a_shortcut_needs_a_modifier_or_a_function_key() {
        for binding in [
            "secondary-r",
            "ctrl-]",
            "alt-shift-r",
            "f1",
            "shift-f12",
            "f24",
        ] {
            assert!(Shortcut::Pin.allows(binding), "{binding}");
        }
        for binding in NAVIGATION_KEYS {
            assert!(Shortcut::Pin.allows(binding), "{binding}");
            // With Shift they select text (or paste).
            assert!(!Shortcut::Pin.allows(&format!("shift-{binding}")));
        }
        for binding in [
            "up", "delete", "r", "f", "1", "shift-r", "space", "enter", "-", "f0", "f25",
        ] {
            assert!(!Shortcut::Pin.allows(binding), "{binding}");
        }
        // Copying, pasting and the like keep working.
        for binding in ["a", "c", "v", "x", "z", "shift-z"] {
            assert!(!Shortcut::Pin.allows(&format!("secondary-{binding}")));
        }
        assert!(Shortcut::Pin.allows("secondary-shift-c"));
        assert!(Shortcut::Pin.allows("alt-c"));
        assert!(Shortcut::TabPrefix.allows("alt"));
        assert!(Shortcut::TabPrefix.allows("secondary-shift"));
        assert!(!Shortcut::TabPrefix.allows("shift"));
        // Every default can be recorded again.
        let defaults = Settings::default();
        assert!(Shortcut::ALL.iter().all(|s| s.allows(s.binding(&defaults))));
    }

    #[test]
    fn a_shortcut_is_changed_when_its_keys_differ() {
        let mut settings = Settings::default();
        assert!(Shortcut::ALL.iter().all(|s| !s.is_changed(&settings)));
        // The same keys spelled differently.
        settings.shortcut_reply = if cfg!(target_os = "macos") {
            "cmd-r".into()
        } else {
            "ctrl-r".into()
        };
        assert!(!Shortcut::Reply.is_changed(&settings));
        settings.shortcut_reply = String::new();
        assert!(Shortcut::Reply.is_changed(&settings));
        settings.shortcut_tab = "alt".into();
        assert!(Shortcut::TabPrefix.is_changed(&settings));
    }

    #[test]
    fn taken_keys_move_to_the_new_shortcut() {
        let mut settings = Settings::default();
        assign(&mut settings, Shortcut::Pin, "secondary-r".into());
        assert_eq!(settings.shortcut_pin, "secondary-r");
        assert_eq!(settings.shortcut_reply, "");
        assert_eq!(settings.shortcut_mentions, "secondary-m");

        // A tab modifier takes all nine digits.
        settings.shortcut_reply = "alt-1".into();
        settings.shortcut_mentions = "alt-5".into();
        assign(&mut settings, Shortcut::TabPrefix, "alt".into());
        assert_eq!(settings.shortcut_tab, "alt");
        assert_eq!(settings.shortcut_reply, "");
        assert_eq!(settings.shortcut_mentions, "");
        assert_eq!(settings.shortcut_pin, "secondary-r");

        // And loses all of them to a single one.
        let (_, text) =
            conflict_question(&settings, Shortcut::Pin, "alt-3", &[Shortcut::TabPrefix]);
        assert!(text.ends_with("Switch to tab will be unset for all tabs 1–9."));
        assign(&mut settings, Shortcut::Pin, "alt-3".into());
        assert_eq!(settings.shortcut_tab, "");
    }

    #[test]
    fn navigation_keys_win_inside_the_message_box() {
        assert_eq!(key_contexts("secondary-r"), [APP_KEY_CONTEXT]);
        for key in NAVIGATION_KEYS {
            // The input's own binding comes first, as it does at startup.
            let mut keymap = Keymap::default();
            keymap.add_bindings([KeyBinding::new(key, Indent, Some("Input"))]);
            keymap.add_bindings(
                key_contexts(key)
                    .iter()
                    .map(|context| KeyBinding::new(key, Preset, Some(context))),
            );
            let focused: Vec<KeyContext> = ["Root", "PurrlyApp", "Input"]
                .map(|c| KeyContext::parse(c).unwrap())
                .into();
            let (matches, _) =
                keymap.bindings_for_input(&[Keystroke::parse(key).unwrap()], &focused);
            assert!(matches[0].action().partial_eq(&Preset), "{key}");
        }
    }

    #[test]
    fn preset_shortcuts_win_inside_the_message_box() {
        let keys = Settings::default();
        assert_eq!(keys.shortcut_next_preset, "ctrl-]");
        assert_eq!(keys.shortcut_previous_preset, "ctrl-[");
        for context in INPUT_KEY_CONTEXTS {
            assert!(KeyBindingContextPredicate::parse(context).is_ok());
        }
        // The input's own binding comes first, as it does at startup.
        let mut keymap = Keymap::default();
        keymap.add_bindings([KeyBinding::new("ctrl-]", Indent, Some("Input"))]);
        keymap.add_bindings(
            INPUT_KEY_CONTEXTS.map(|context| KeyBinding::new("ctrl-]", Preset, Some(context))),
        );
        let focused: Vec<KeyContext> = ["Root", "PurrlyApp", "Input"]
            .map(|c| KeyContext::parse(c).unwrap())
            .into();
        let (matches, _) =
            keymap.bindings_for_input(&[Keystroke::parse("ctrl-]").unwrap()], &focused);
        assert!(matches[0].action().partial_eq(&Preset));
    }
}
