//! Persistent app config stored in ~/Library/Application Support/Purrly.

use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::twitch::oauth::Tokens;
pub use purrly_core::paths::{data_dir, home_dir};

/// Saved window position and size, in logical pixels (top-left origin).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindowGeometry {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    /// UUID of the monitor the window was on (`None` in older configs).
    #[serde(default)]
    pub display: Option<String>,
}

/// A named set of settings and window geometry the user can switch between.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Preset {
    pub name: String,
    #[serde(default)]
    pub settings: Settings,
    #[serde(default)]
    pub window: Option<WindowGeometry>,
}

/// User-adjustable appearance and behaviour settings (the settings window).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Chat message font family (`None`: the app's default).
    pub font_family: Option<String>,
    /// Chat message font size, in logical pixels.
    pub font_size: f32,
    /// Alternate message row backgrounds.
    pub alternating_rows: bool,
    /// A thin separator between messages.
    pub message_separators: bool,
    /// Messages take the whole width of the chat, instead of being rounded
    /// blocks with space around them.
    pub edge_to_edge: bool,
    /// Messages have almost no space around their text.
    pub compact_messages: bool,
    /// Which buttons a message shows under the pointer: reply, copy, and copy
    /// and send.
    pub reply_button: bool,
    pub copy_button: bool,
    pub copy_send_button: bool,
    /// Tint messages that mention the signed-in user, and with which colour.
    pub highlight_mentions: bool,
    pub mention_color: String,
    /// Tint the signed-in user's own messages, and with which colour.
    pub highlight_own: bool,
    pub own_color: String,
    /// Whether the window floats above all other windows (title bar pin).
    pub always_on_top: bool,
    /// Show image previews below messages.
    pub preview_images: bool,
    /// Largest image file that gets a preview, in MB; read it through
    /// [`Settings::preview_max_bytes`].
    pub preview_max_mb: u32,
    /// Show clip cards below messages.
    pub preview_clips: bool,
    /// Load a preview only once it is asked for with a click.
    pub preview_on_click: bool,
    /// Chat lines kept per tab.
    pub scrollback_lines: usize,
    /// Shortcut that opens the recent-mentions reply list.
    pub shortcut_reply: String,
    /// Shortcut that opens/closes the mentions archive.
    pub shortcut_mentions: String,
    /// Shortcut that opens/closes the emote panel.
    pub shortcut_emotes: String,
    /// Shortcut listing the sent messages.
    pub shortcut_sent: String,
    /// Shortcut that opens the active tab's stream in the browser.
    pub shortcut_open_stream: String,
    /// Shortcut that loads emotes and badges again.
    pub shortcut_resync: String,
    /// Shortcut that toggles the window's always-on-top pin.
    pub shortcut_pin: String,
    /// Opens the settings window.
    pub shortcut_settings: String,
    /// Shortcut that switches to the next settings preset.
    pub shortcut_next_preset: String,
    /// Shortcut that switches to the previous settings preset.
    pub shortcut_previous_preset: String,
    /// Modifier prefix for switching to tab N: `<prefix>-1` .. `<prefix>-9`.
    pub shortcut_tab: String,
    /// Modifier that pauses auto-scrolling while held: "option", "cmd",
    /// "control" or "shift".
    pub pause_scroll_modifier: String,
    /// Show @mentions in the mentioned user's chat colour (otherwise in the
    /// ordinary message colour).
    pub mention_username_colors: bool,
    /// Adjust the colours of nicknames that are hard to see on the chat
    /// background (otherwise they are shown exactly as chosen).
    pub adjust_nickname_colors: bool,
    /// Which names of a user are shown; see `chat::NameStyle`.
    pub name_style: String,
    /// Timestamp format shown before each message (`off` hides it); see
    /// `chat::TimestampFormat.
    pub timestamp_format: String,
    /// Play a notification sound when someone mentions the signed-in user.
    pub mention_sound: bool,
    /// Volume of the mention notification sound, from 0.0 (silent) to 1.0.
    pub mention_sound_volume: f32,
    /// The bundled sound for mentions: a key of [`crate::sound::BUNDLED`].
    pub mention_sound_name: String,
    /// Custom mention notification sound file (absolute path or `~/...`).
    /// `None` plays the bundled sound.
    pub mention_sound_file: Option<String>,
    /// The same for the notification that a stream started.
    pub live_sound: bool,
    pub live_sound_volume: f32,
    pub live_sound_name: String,
    pub live_sound_file: Option<String>,
    /// The same for the notification about a whisper.
    pub whisper_sound: bool,
    pub whisper_sound_volume: f32,
    pub whisper_sound_name: String,
    pub whisper_sound_file: Option<String>,
    /// The same for the notification about an update.
    pub update_sound: bool,
    pub update_sound_volume: f32,
    pub update_sound_name: String,
    pub update_sound_file: Option<String>,
    /// Where the channel tabs live: "top" (a single horizontal strip in the
    /// title bar), "top_wrapped" (wrapping rows of tabs below a row of app
    /// buttons), "left" or "right" (a vertical sidebar).
    pub tab_bar_position: String,
    /// Width of the left/right tab bar (logical pixels).
    pub side_tab_width: f32,
    /// Keep the tabs of online channels first. One that went online or offline
    /// moves to the end of them.
    pub group_online_tabs: bool,
    /// The key of the colour scheme ([`crate::ui::theme::ColorScheme`]).
    /// Changed with [`Settings::set_color_scheme`].
    pub color_scheme: String,
    /// The key of the theme for the light scheme. Changed with
    /// [`Settings::set_light_flavor`].
    pub light_flavor: String,
    /// The key of the theme for the dark scheme. Changed with
    /// [`Settings::set_dark_flavor`].
    pub dark_flavor: String,
    /// The key of the theme in use ([`crate::ui::theme::Flavor`]), which
    /// follows from the three above ([`Settings::sync_flavor`]).
    pub flavor: String,
    /// Colour overrides for the theme in use (`None`: the theme's colour).
    pub theme: ThemeOverrides,
    /// The overrides of the other themes, by the theme's key.
    pub other_themes: std::collections::BTreeMap<String, ThemeOverrides>,
    /// Route 7TV/BTTV/FFZ API, CDN and WebSocket traffic through the proxy.
    pub proxy_enabled: bool,
    /// Proxy base URL (e.g. `https://ext.rte.net.ru:8443`).
    pub proxy_url: String,
    /// Include prerelease builds when checking for updates.
    pub beta_updates: bool,
    /// Show notifications through the system instead of in the chat window.
    pub system_notifications: bool,
    /// Where in the chat window notifications are shown: one of
    /// [`NOTIFICATION_POSITIONS`].
    pub notification_position: String,
    /// Notify when a stream starts in an open channel.
    pub notify_live: bool,
    /// Notify when somebody whispers to the user.
    pub notify_whispers: bool,
    /// Look for updates and notify when there is one.
    pub notify_updates: bool,
    /// Which emoji image set is used: "native", "twitter", "google",
    /// "openmoji" or "blob".
    pub emoji_style: String,
    /// Skin tone applied to emoji that support tones: 0 (none) or 1..=5.
    pub emoji_tone: u8,
    /// Animate emotes/emoji (GIF/WebP frames); unchecked shows a static frame.
    pub animate_emotes: bool,
    /// Only animate emotes while the window is focused (otherwise they run
    /// the whole time the window is visible).
    pub animate_when_focused: bool,
    /// When a message equals the last one sent in the channel, nudge it so
    /// Twitch's unique-chat check no longer sees a duplicate: double the
    /// first space, or append an invisible combining grapheme joiner to a
    /// single word.
    pub allow_duplicate_messages: bool,
}

/// Theme colour overrides (`#rrggbb` or `#rrggbbaa` each; `None` keeps the theme's colour
/// for that slot).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ThemeOverrides {
    pub background: Option<String>,
    pub foreground: Option<String>,
    pub muted_foreground: Option<String>,
    pub border: Option<String>,
    pub link: Option<String>,
    pub tab_bar: Option<String>,
    pub tab_active: Option<String>,
    pub tab_active_foreground: Option<String>,
    pub sidebar: Option<String>,
    pub accent: Option<String>,
    pub accent_foreground: Option<String>,
    pub secondary: Option<String>,
    pub input: Option<String>,
    pub selection: Option<String>,
    pub danger: Option<String>,
    /// Tab text when the tab has unread mentions (defaults to `danger`).
    pub tab_mention: Option<String>,
}

impl ThemeOverrides {
    /// (label, override value, apply) for every configurable slot.
    pub fn slots_mut(&mut self) -> Vec<(&'static str, &'static str, &mut Option<String>)> {
        vec![
            ("background", "Background", &mut self.background),
            ("foreground", "Text", &mut self.foreground),
            ("muted_foreground", "Muted text", &mut self.muted_foreground),
            ("border", "Border", &mut self.border),
            ("link", "Link", &mut self.link),
            ("tab_bar", "Tab bar background", &mut self.tab_bar),
            ("tab_active", "Active tab background", &mut self.tab_active),
            (
                "tab_active_foreground",
                "Active tab text",
                &mut self.tab_active_foreground,
            ),
            ("sidebar", "Sidebar background", &mut self.sidebar),
            ("accent", "Accent", &mut self.accent),
            (
                "accent_foreground",
                "Accent text",
                &mut self.accent_foreground,
            ),
            ("secondary", "Secondary", &mut self.secondary),
            ("input", "Input background", &mut self.input),
            ("selection", "Selection", &mut self.selection),
            ("danger", "Danger", &mut self.danger),
            ("tab_mention", "Tab with mention", &mut self.tab_mention),
        ]
    }

    /// The override for a slot by name.
    pub fn get(&self, slot: &str) -> Option<&str> {
        let v = match slot {
            "background" => &self.background,
            "foreground" => &self.foreground,
            "muted_foreground" => &self.muted_foreground,
            "border" => &self.border,
            "link" => &self.link,
            "tab_bar" => &self.tab_bar,
            "tab_active" => &self.tab_active,
            "tab_active_foreground" => &self.tab_active_foreground,
            "sidebar" => &self.sidebar,
            "accent" => &self.accent,
            "accent_foreground" => &self.accent_foreground,
            "secondary" => &self.secondary,
            "input" => &self.input,
            "selection" => &self.selection,
            "danger" => &self.danger,
            "tab_mention" => &self.tab_mention,
            _ => return None,
        };
        v.as_deref()
    }

    /// Sets the override for a slot by name (`None` clears it).
    pub fn set(&mut self, slot: &str, value: Option<String>) {
        let target = match slot {
            "background" => &mut self.background,
            "foreground" => &mut self.foreground,
            "muted_foreground" => &mut self.muted_foreground,
            "border" => &mut self.border,
            "link" => &mut self.link,
            "tab_bar" => &mut self.tab_bar,
            "tab_active" => &mut self.tab_active,
            "tab_active_foreground" => &mut self.tab_active_foreground,
            "sidebar" => &mut self.sidebar,
            "accent" => &mut self.accent,
            "accent_foreground" => &mut self.accent_foreground,
            "secondary" => &mut self.secondary,
            "input" => &mut self.input,
            "selection" => &mut self.selection,
            "danger" => &mut self.danger,
            "tab_mention" => &mut self.tab_mention,
            _ => return,
        };
        *target = value;
    }
}

/// The default highlight colours. They stand for the red and the green of the
/// theme in use; these are Catppuccin Frappé's.
pub const DEFAULT_MENTION_COLOR: &str = "#e78284";
pub const DEFAULT_OWN_COLOR: &str = "#a6d189";

/// The values of [`Settings::notification_position`] with their names: the top
/// row, then the bottom row, each from left to right.
pub const NOTIFICATION_POSITIONS: [[(&str, &str); 3]; 2] = [
    [
        ("top_left", "Top left"),
        ("top_center", "Top center"),
        ("top_right", "Top right"),
    ],
    [
        ("bottom_left", "Bottom left"),
        ("bottom_center", "Bottom center"),
        ("bottom_right", "Bottom right"),
    ],
];

/// The preview size limits that can be set, in MB.
pub const PREVIEW_MB_RANGE: std::ops::RangeInclusive<u32> = 1..=100;

/// Whether `prefix` can be the tab-switch prefix: modifiers only (it becomes
/// `<prefix>-1` .. `<prefix>-9`), or empty when the shortcut is unset.
fn tab_prefix_ok(prefix: &str) -> bool {
    prefix.is_empty()
        || prefix.split('-').all(|part| {
            matches!(
                part.to_ascii_lowercase().as_str(),
                "ctrl" | "control" | "alt" | "shift" | "secondary" | "cmd"
            )
        })
}

// A setting missing from the config file has the value given here.
impl Default for Settings {
    fn default() -> Self {
        Self {
            font_family: None,
            font_size: 15.0,
            alternating_rows: false,
            message_separators: false,
            edge_to_edge: false,
            compact_messages: false,
            reply_button: true,
            copy_button: true,
            copy_send_button: true,
            highlight_mentions: true,
            mention_color: DEFAULT_MENTION_COLOR.to_string(),
            highlight_own: false,
            own_color: DEFAULT_OWN_COLOR.to_string(),
            always_on_top: false,
            preview_images: true,
            preview_max_mb: 10,
            preview_clips: true,
            preview_on_click: false,
            scrollback_lines: 1000,
            shortcut_reply: "secondary-r".to_string(),
            shortcut_mentions: "secondary-m".to_string(),
            shortcut_emotes: "secondary-e".to_string(),
            shortcut_sent: "secondary-h".to_string(),
            shortcut_open_stream: "secondary-o".to_string(),
            shortcut_resync: "f5".to_string(),
            shortcut_pin: "secondary-p".to_string(),
            shortcut_settings: "secondary-,".to_string(),
            shortcut_next_preset: "ctrl-]".to_string(),
            shortcut_previous_preset: "ctrl-[".to_string(),
            shortcut_tab: "secondary".to_string(),
            pause_scroll_modifier: "option".to_string(),
            mention_username_colors: true,
            adjust_nickname_colors: true,
            name_style: "both".to_string(),
            timestamp_format: "hh_mm".to_string(),
            mention_sound: true,
            mention_sound_volume: 1.0,
            mention_sound_name: "pop".to_string(),
            mention_sound_file: None,
            live_sound: true,
            live_sound_volume: 1.0,
            live_sound_name: "ping".to_string(),
            live_sound_file: None,
            whisper_sound: true,
            whisper_sound_volume: 1.0,
            whisper_sound_name: "ba-ding".to_string(),
            whisper_sound_file: None,
            update_sound: true,
            update_sound_volume: 1.0,
            update_sound_name: "bell".to_string(),
            update_sound_file: None,
            tab_bar_position: "top".to_string(),
            side_tab_width: 180.0,
            group_online_tabs: false,
            color_scheme: crate::ui::theme::ColorScheme::Auto.key().to_string(),
            light_flavor: crate::ui::theme::Flavor::Latte.key().to_string(),
            dark_flavor: crate::ui::theme::Flavor::Frappe.key().to_string(),
            flavor: crate::ui::theme::Flavor::Frappe.key().to_string(),
            theme: ThemeOverrides::default(),
            other_themes: Default::default(),
            proxy_enabled: false,
            proxy_url: crate::net::proxy::DEFAULT_URL.to_string(),
            beta_updates: true,
            system_notifications: false,
            notification_position: "top_right".to_string(),
            notify_live: true,
            notify_whispers: true,
            notify_updates: true,
            emoji_style: "twitter".to_string(),
            emoji_tone: 0,
            animate_emotes: true,
            animate_when_focused: true,
            allow_duplicate_messages: true,
        }
    }
}

/// Picks one setting out of all of them.
pub type Field<T> = fn(&mut Settings) -> &mut T;

/// What a sound is played for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SoundEvent {
    Mention,
    Live,
    Whisper,
    Update,
}

/// The settings of the sound for a [`SoundEvent`].
pub struct SoundFields {
    pub on: Field<bool>,
    /// From 0.0 (silent) to 1.0.
    pub volume: Field<f32>,
    /// The bundled sound, played unless there is a custom one.
    pub name: Field<String>,
    /// The custom sound.
    pub file: Field<Option<String>>,
}

impl SoundEvent {
    /// In the order of their numbers.
    pub const ALL: [Self; 4] = [Self::Mention, Self::Live, Self::Whisper, Self::Update];

    pub fn fields(self) -> SoundFields {
        match self {
            Self::Mention => SoundFields {
                on: |s| &mut s.mention_sound,
                volume: |s| &mut s.mention_sound_volume,
                name: |s| &mut s.mention_sound_name,
                file: |s| &mut s.mention_sound_file,
            },
            Self::Live => SoundFields {
                on: |s| &mut s.live_sound,
                volume: |s| &mut s.live_sound_volume,
                name: |s| &mut s.live_sound_name,
                file: |s| &mut s.live_sound_file,
            },
            Self::Whisper => SoundFields {
                on: |s| &mut s.whisper_sound,
                volume: |s| &mut s.whisper_sound_volume,
                name: |s| &mut s.whisper_sound_name,
                file: |s| &mut s.whisper_sound_file,
            },
            Self::Update => SoundFields {
                on: |s| &mut s.update_sound,
                volume: |s| &mut s.update_sound_volume,
                name: |s| &mut s.update_sound_name,
                file: |s| &mut s.update_sound_file,
            },
        }
    }
}

/// The settings that change the height of the messages: whether they are
/// edge-to-edge, whether there are lines between them, and whether they are
/// compact.
pub type RowLayout = (bool, bool, bool);

impl Settings {
    /// Whether notifications are shown at the bottom of the chat window.
    pub fn notifications_at_bottom(&self) -> bool {
        self.notification_position.starts_with("bottom")
    }

    /// Sends the traffic of the emote services through the proxy, or not.
    pub fn apply_proxy(&self) {
        crate::net::proxy::apply(self.proxy_enabled, &self.proxy_url);
    }

    pub fn row_layout(&self) -> RowLayout {
        (
            self.edge_to_edge,
            self.message_separators,
            self.compact_messages,
        )
    }

    /// Height of a line of chat text: GPUI's default line height.
    pub fn line_height(&self) -> f32 {
        (self.font_size * 1.618).round()
    }

    /// Space above and below the text of a message, inside its block.
    pub fn message_padding(&self) -> f32 {
        if self.compact_messages { 0.0 } else { 4.0 }
    }

    /// Space left and right of the text of a message, inside its block.
    /// Edge-to-edge messages have no space around them, so theirs is larger:
    /// it keeps the text off the window's edge and the scrollbar.
    pub fn message_side_padding(&self, edge_to_edge: bool) -> f32 {
        match (edge_to_edge, self.compact_messages) {
            (false, false) => crate::ui::style::BLOCK_PADDING,
            (false, true) => 6.0,
            (true, false) => 12.0,
            (true, true) => 8.0,
        }
    }

    /// Chooses the colour scheme, and with it the theme.
    pub fn set_color_scheme(&mut self, scheme: crate::ui::theme::ColorScheme, system_dark: bool) {
        self.color_scheme = scheme.key().to_string();
        self.sync_flavor(system_dark);
    }

    /// Chooses the theme for the light scheme.
    pub fn set_light_flavor(&mut self, flavor: crate::ui::theme::Flavor, system_dark: bool) {
        self.light_flavor = flavor.key().to_string();
        self.sync_flavor(system_dark);
    }

    /// Chooses the theme for the dark scheme.
    pub fn set_dark_flavor(&mut self, flavor: crate::ui::theme::Flavor, system_dark: bool) {
        self.dark_flavor = flavor.key().to_string();
        self.sync_flavor(system_dark);
    }

    /// Switches to the theme for the colour scheme, given whether the system
    /// is in dark mode. Returns whether it was another one.
    pub fn sync_flavor(&mut self, system_dark: bool) -> bool {
        use crate::ui::theme::{ColorScheme, Flavor};
        let dark = match ColorScheme::from_key(&self.color_scheme) {
            ColorScheme::Auto => system_dark,
            ColorScheme::Light => false,
            ColorScheme::Dark => true,
        };
        let flavor = if dark {
            Flavor::dark_from_key(&self.dark_flavor)
        } else {
            Flavor::light_from_key(&self.light_flavor)
        };
        let changed = self.flavor != flavor.key();
        self.set_flavor(flavor.key());
        changed
    }

    /// Switches to another theme. Each one has its own colour overrides.
    fn set_flavor(&mut self, key: &str) {
        if self.flavor == key {
            return;
        }
        let overrides = self.other_themes.remove(key).unwrap_or_default();
        let previous = std::mem::replace(&mut self.theme, overrides);
        let previous_key = std::mem::replace(&mut self.flavor, key.to_string());
        if previous != ThemeOverrides::default() {
            self.other_themes.insert(previous_key, previous);
        }
    }

    /// Space between two messages in the chat, with the line in it if there
    /// is one. The line keeps its distance from rounded messages.
    pub fn message_gap(&self) -> f32 {
        match (self.edge_to_edge, self.message_separators) {
            (true, false) => 0.0,
            (true, true) | (false, false) => 1.0,
            (false, true) => 5.0,
        }
    }

    /// The largest image file that gets a preview, in bytes.
    pub fn preview_max_bytes(&self) -> usize {
        let mb = self
            .preview_max_mb
            .clamp(*PREVIEW_MB_RANGE.start(), *PREVIEW_MB_RANGE.end());
        mb as usize * 1024 * 1024
    }

    /// These settings with the app-wide fields, which presets do not switch
    /// (shortcuts, proxy, update channel, notifications), taken from `current`.
    fn with_globals_from(mut self, current: &Settings) -> Self {
        self.shortcut_reply = current.shortcut_reply.clone();
        self.shortcut_mentions = current.shortcut_mentions.clone();
        self.shortcut_emotes = current.shortcut_emotes.clone();
        self.shortcut_sent = current.shortcut_sent.clone();
        self.shortcut_open_stream = current.shortcut_open_stream.clone();
        self.shortcut_resync = current.shortcut_resync.clone();
        self.shortcut_pin = current.shortcut_pin.clone();
        self.shortcut_settings = current.shortcut_settings.clone();
        self.shortcut_next_preset = current.shortcut_next_preset.clone();
        self.shortcut_previous_preset = current.shortcut_previous_preset.clone();
        self.shortcut_tab = current.shortcut_tab.clone();
        self.pause_scroll_modifier = current.pause_scroll_modifier.clone();
        self.proxy_enabled = current.proxy_enabled;
        self.proxy_url = current.proxy_url.clone();
        self.beta_updates = current.beta_updates;
        self.system_notifications = current.system_notifications;
        self.notification_position = current.notification_position.clone();
        self.notify_live = current.notify_live;
        self.notify_whispers = current.notify_whispers;
        self.notify_updates = current.notify_updates;
        let mut current = current.clone();
        for event in SoundEvent::ALL {
            let fields = event.fields();
            *(fields.on)(&mut self) = *(fields.on)(&mut current);
            *(fields.volume)(&mut self) = *(fields.volume)(&mut current);
            *(fields.name)(&mut self) = (fields.name)(&mut current).clone();
            *(fields.file)(&mut self) = (fields.file)(&mut current).clone();
        }
        self
    }
}

/// The file `path` stands for: symlinks are followed even when the file they
/// lead to does not exist (yet), so that a save never replaces the link.
fn link_target(path: &std::path::Path) -> std::io::Result<PathBuf> {
    let mut target = path.to_path_buf();
    for _ in 0..32 {
        if !std::fs::symlink_metadata(&target).is_ok_and(|m| m.is_symlink()) {
            return Ok(target);
        }
        let next = std::fs::read_link(&target)?;
        // A relative link is relative to the directory holding it.
        target = match target.parent() {
            Some(dir) => dir.join(next),
            None => next,
        };
    }
    Err(std::io::Error::other("too many symlinks"))
}

/// Held while the config file is read and rewritten.
fn write_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

fn settings_cell() -> &'static std::sync::RwLock<Arc<Settings>> {
    static SETTINGS: std::sync::OnceLock<std::sync::RwLock<Arc<Settings>>> =
        std::sync::OnceLock::new();
    SETTINGS.get_or_init(Default::default)
}

/// The current settings, shared app-wide so rendering code can read them
/// without threading the config through every call.
///
/// Cheap: every caller shares one copy, which [`set_settings`] replaces.
pub fn settings() -> Arc<Settings> {
    settings_cell()
        .read()
        .map(|s| s.clone())
        .unwrap_or_default()
}

/// Replaces the shared settings (after loading or changing them).
pub fn set_settings(settings: Settings) {
    purrly_core::options::set(purrly_core::options::Options {
        emoji_tone: settings.emoji_tone,
        name_style: crate::chat::NameStyle::from_key(&settings.name_style),
    });
    if let Ok(mut guard) = settings_cell().write() {
        *guard = Arc::new(settings);
    }
}

/// Changes the shared settings with `f` and saves them soon.
pub fn update_settings(f: impl FnOnce(&mut Settings)) {
    let mut changed = (*settings()).clone();
    f(&mut changed);
    set_settings(changed);
    if !std::mem::replace(&mut *unsaved_settings(), true) {
        std::thread::spawn(|| {
            std::thread::sleep(SETTINGS_SAVE_DELAY);
            save_changed_settings();
        });
    }
}

/// How long after a change the settings are saved, with all changes made by
/// then: dragging a slider changes them many times a second.
const SETTINGS_SAVE_DELAY: std::time::Duration = std::time::Duration::from_millis(500);

/// Whether the shared settings were changed since they were last handed over
/// for saving.
fn unsaved_settings() -> std::sync::MutexGuard<'static, bool> {
    static UNSAVED: std::sync::Mutex<bool> = std::sync::Mutex::new(false);
    UNSAVED.lock().unwrap_or_else(|e| e.into_inner())
}

/// Saves the settings now if a change by [`update_settings`] is not saved yet.
fn save_changed_settings() {
    if std::mem::take(&mut *unsaved_settings()) {
        save_settings();
    }
}

/// Writes the shared settings to the config file, leaving the rest of it as
/// it is.
pub fn save_settings() {
    update_later(|config| config.settings = (*settings()).clone());
}

/// Runs `job` after the earlier ones, on a thread that does nothing else: the
/// UI thread never waits for the config file.
fn in_background(job: impl FnOnce() + Send + 'static) {
    type Job = Box<dyn FnOnce() + Send>;
    static JOBS: std::sync::OnceLock<std::sync::mpsc::Sender<Job>> = std::sync::OnceLock::new();
    let jobs = JOBS.get_or_init(|| {
        let (jobs, queue) = std::sync::mpsc::channel::<Job>();
        std::thread::spawn(move || {
            for job in queue {
                // One that fails must not stop the later ones.
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
            }
        });
        jobs
    });
    let _ = jobs.send(Box::new(job));
}

/// [`Config::update_file`] of the user's config, in the background.
pub fn update_later(f: impl FnOnce(&mut Config) + Send + 'static) {
    in_background(|| {
        let _ = Config::update_file(&config_path(), f);
    });
}

/// Waits until everything handed over for saving so far was written. Not for
/// the UI thread, except when the app quits.
pub fn finish_saving() {
    let (done, wait) = std::sync::mpsc::channel::<()>();
    in_background(move || drop(done));
    // Fails once `done` is dropped.
    let _ = wait.recv();
}

/// Saves what is not saved yet. Called when the app quits.
pub fn save_before_quit() {
    save_changed_settings();
    save_last_channel();
    if has_unwritten_account(&config_path()) {
        update_later(|_| {});
    }
    finish_saving();
}

/// Whether emote/emoji animations should run in a window with the given
/// focus state: gated by the "animate emotes" setting, then by "animate only
/// when focused" when `focused` is false.
pub fn animate_emotes(focused: bool) -> bool {
    let s = settings();
    s.animate_emotes && (!s.animate_when_focused || focused)
}

fn channel_ids_cell() -> &'static std::sync::RwLock<std::collections::HashMap<String, String>> {
    static IDS: std::sync::OnceLock<std::sync::RwLock<std::collections::HashMap<String, String>>> =
        std::sync::OnceLock::new();
    IDS.get_or_init(|| std::sync::RwLock::new(std::collections::HashMap::new()))
}

/// The remembered broadcaster id of a channel login, if known.
pub fn channel_id(login: &str) -> Option<String> {
    channel_ids_cell()
        .read()
        .ok()
        .and_then(|m| m.get(&login.to_lowercase()).cloned())
}

/// Remembers a channel's broadcaster id (written into the config file on
/// the next `Config::save`).
pub fn remember_channel_id(login: &str, id: &str) {
    if let Ok(mut map) = channel_ids_cell().write() {
        map.insert(login.to_lowercase(), id.to_string());
    }
}

/// Replaces the shared channel-id map (after loading the config).
pub fn set_channel_ids(ids: std::collections::HashMap<String, String>) {
    if let Ok(mut guard) = channel_ids_cell().write() {
        *guard = ids;
    }
}

/// The recent emotes of each channel, by login, and a number that changes with
/// them.
#[derive(Default)]
struct RecentEmotes {
    channels: std::collections::HashMap<String, Vec<String>>,
    version: u64,
}

fn recent_emotes_cell() -> std::sync::MutexGuard<'static, RecentEmotes> {
    static RECENT: std::sync::OnceLock<std::sync::Mutex<RecentEmotes>> = std::sync::OnceLock::new();
    let recent = RECENT.get_or_init(Default::default);
    recent.lock().unwrap_or_else(|e| e.into_inner())
}

/// The names of the emotes last sent in a channel, latest first.
pub fn recent_emotes(login: &str) -> Vec<String> {
    let recent = recent_emotes_cell();
    let names = recent.channels.get(&login.to_lowercase());
    names.cloned().unwrap_or_default()
}

/// Changes with [`add_recent_emotes`].
pub fn recent_emotes_version() -> u64 {
    recent_emotes_cell().version
}

/// Remembers the emotes sent in a channel and saves them.
pub fn add_recent_emotes(login: &str, used: &[&str]) {
    let login = login.to_lowercase();
    let names = {
        let mut recent = recent_emotes_cell();
        recent.version += 1;
        let names = recent.channels.entry(login.clone()).or_default();
        purrly_core::chat::recent_emotes::add(names, used);
        names.clone()
    };
    update_later(move |config| {
        config.recent_emotes.insert(login, names);
    });
}

/// Replaces the shared recent emotes (after loading the config).
fn set_recent_emotes(channels: std::collections::HashMap<String, Vec<String>>) {
    recent_emotes_cell().channels = channels;
}

/// Parses a `#rrggbb` or `#rrggbbaa` colour (the `#` is optional); `None` when
/// malformed.
pub fn parse_hex_color(hex: &str) -> Option<gpui_kit::Hsla> {
    let hex = hex.trim().trim_start_matches('#');
    if !matches!(hex.len(), 6 | 8) || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let value = u32::from_str_radix(hex, 16).ok()?;
    let rgba = if hex.len() == 6 {
        value << 8 | 0xff
    } else {
        value
    };
    Some(gpui_kit::Hsla::from(gpui_kit::rgba(rgba)))
}

/// A colour as [`parse_hex_color`] reads it: `#rrggbb`, or `#rrggbbaa` when it
/// is not opaque.
pub fn hex_color(color: gpui_kit::Hsla) -> String {
    let rgb = color.to_rgb();
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    let mut hex = format!("#{:02x}{:02x}{:02x}", byte(rgb.r), byte(rgb.g), byte(rgb.b));
    if byte(rgb.a) < 0xff {
        hex.push_str(&format!("{:02x}", byte(rgb.a)));
    }
    hex
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub tokens: Option<Tokens>,
    pub channels: Vec<String>,
    pub last_channel: Option<String>,
    pub login: Option<String>,
    /// The account's Twitch display name (for showing our own messages).
    pub display_name: Option<String>,
    /// The account's Twitch user id.
    pub user_id: Option<String>,
    /// Window position and size from the last run.
    pub window: Option<WindowGeometry>,
    /// Appearance and behaviour settings.
    pub settings: Settings,
    /// Channel login -> Twitch broadcaster id, remembered so the cached
    /// per-channel emote/badge sets can be loaded at startup (before the
    /// user-by-login API call returns).
    pub channel_ids: std::collections::HashMap<String, String>,
    /// Channel login -> the emotes last sent there, latest first.
    pub recent_emotes: std::collections::HashMap<String, Vec<String>>,
    /// Update version the user chose to ignore ("Skip this version" on the
    /// update notice), so it is not shown again; installing from the
    /// About page still works.
    pub ignored_update: Option<String>,
    /// Unix seconds of the last automatic update check, used to throttle the
    /// hourly check across restarts.
    pub last_update_check: Option<u64>,
    /// The user's presets. `settings` and `window` above are the live state
    /// of the active one; its stored copy is only refreshed on switching away.
    pub presets: Vec<Preset>,
    /// Index of the preset in use.
    pub active_preset: usize,
}

/// Moves data saved under the app's previous name (`poglet`) to the current
/// location (`Purrly`), so login, channels, window geometry and emote caches
/// carry over.
pub fn migrate_legacy_data() {
    let base = data_dir();
    let current = base.join("Purrly");
    let legacy = base.join("poglet");
    if !current.exists() && legacy.exists() {
        let _ = std::fs::rename(&legacy, &current);
    }
}

/// Expands a leading `~` or `~/` to the user's home directory.
pub fn expand_tilde(path: &str) -> PathBuf {
    if path == "~" {
        return home_dir();
    }
    if let Some(rest) = path.strip_prefix("~/").or_else(|| path.strip_prefix("~\\")) {
        return home_dir().join(rest);
    }
    PathBuf::from(path)
}

pub fn config_path() -> PathBuf {
    data_dir().join("Purrly").join("config.json")
}

/// The account in the config file.
static LAST_ACCOUNT: std::sync::Mutex<Option<Account>> = std::sync::Mutex::new(None);

fn last_account() -> Option<Account> {
    LAST_ACCOUNT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

fn set_last_account(account: Account) {
    *LAST_ACCOUNT.lock().unwrap_or_else(|e| e.into_inner()) = Some(account);
}

/// The tokens last read from or written to the config file, without reading it.
pub fn saved_tokens() -> Option<Tokens> {
    last_account()?.tokens
}

/// The selected channel, when it has not been saved yet.
static LAST_CHANNEL: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// Remembers the selected channel for [`save_last_channel`]; `None` when there
/// is nothing to save.
pub fn remember_last_channel(login: Option<String>) {
    *LAST_CHANNEL.lock().unwrap_or_else(|e| e.into_inner()) = login;
}

/// Saves the channel to select at the next start. Only when the app quits, so
/// that switching tabs does not write the file.
fn save_last_channel() {
    let last = LAST_CHANNEL
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    if let Some(login) = last {
        update_later(|config| config.last_channel = Some(login));
    }
}

/// The signed-in account, as far as the config holds it.
#[derive(Debug, Clone, PartialEq)]
struct Account {
    tokens: Option<Tokens>,
    login: Option<String>,
    display_name: Option<String>,
    user_id: Option<String>,
}

type UnwrittenAccounts = std::collections::HashMap<PathBuf, Account>;

/// The accounts that could not be written to a config file, by its path. A
/// refreshed token replaces the one in the file for good, so it is written as
/// soon as that works again, and used in place of the saved one until then.
fn unwritten_accounts() -> std::sync::MutexGuard<'static, UnwrittenAccounts> {
    static UNWRITTEN: std::sync::OnceLock<std::sync::Mutex<UnwrittenAccounts>> =
        std::sync::OnceLock::new();
    let unwritten = UNWRITTEN.get_or_init(Default::default);
    unwritten.lock().unwrap_or_else(|e| e.into_inner())
}

fn has_unwritten_account(path: &std::path::Path) -> bool {
    unwritten_accounts().contains_key(path)
}

/// Remembers what could not be written to `path`, and keeps trying to.
fn keep_unwritten(path: &std::path::Path, account: Account) {
    unwritten_accounts().insert(path.to_path_buf(), account);
    if path == config_path() {
        write_again_later();
    }
}

/// Tries to write the config until nothing is left to write.
fn write_again_later() {
    use std::sync::atomic::{AtomicBool, Ordering};
    static TRYING: AtomicBool = AtomicBool::new(false);
    if TRYING.swap(true, Ordering::Relaxed) {
        return;
    }
    std::thread::spawn(|| {
        let mut delay = 1;
        while has_unwritten_account(&config_path()) {
            std::thread::sleep(std::time::Duration::from_secs(delay));
            delay = (delay * 2).min(60);
            update_later(|_| {});
            finish_saving();
        }
        TRYING.store(false, Ordering::Relaxed);
        // One may have been added just before.
        if has_unwritten_account(&config_path()) {
            write_again_later();
        }
    });
}

/// The presets and the index of the one in use. The file has the same, once it
/// is written.
static PRESETS: std::sync::Mutex<(Vec<Preset>, usize)> = std::sync::Mutex::new((Vec::new(), 0));

pub fn presets() -> (Vec<Preset>, usize) {
    PRESETS.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn set_presets(presets: Vec<Preset>, active: usize) {
    *PRESETS.lock().unwrap_or_else(|e| e.into_inner()) = (presets, active);
}

/// Renames a preset and saves it.
pub fn rename_preset(index: usize, name: &str) {
    let (presets, active_preset) = presets();
    let mut config = Config {
        presets,
        active_preset,
        ..Default::default()
    };
    config.rename_preset(index, name);
    set_presets(config.presets.clone(), active_preset);
    update_later(move |saved| saved.presets = config.presets);
}

impl Config {
    pub fn load() -> Self {
        let config = Self::read_file();
        set_settings(config.settings.clone());
        set_channel_ids(config.channel_ids.clone());
        set_recent_emotes(config.recent_emotes.clone());
        set_last_account(config.account());
        set_presets(config.presets.clone(), config.active_preset);
        config
    }

    /// Reads the config file without touching the shared settings.
    pub fn read_file() -> Self {
        let mut config = Self::read_from(&config_path());
        // Older configs stored the macOS-only `cmd-*` defaults: treat them as
        // the portable `secondary-*` binding (Cmd on macOS, Ctrl elsewhere).
        if cfg!(not(target_os = "macos")) {
            if config.settings.shortcut_reply == "cmd-r" {
                config.settings.shortcut_reply = Settings::default().shortcut_reply;
            }
            if config.settings.shortcut_mentions == "cmd-m" {
                config.settings.shortcut_mentions = Settings::default().shortcut_mentions;
            }
        }
        // An early version could save a full key combination like `ctrl-1` as
        // the tab-switch prefix: reset those to the default.
        if !tab_prefix_ok(&config.settings.shortcut_tab) {
            config.settings.shortcut_tab = Settings::default().shortcut_tab;
        }
        config.ensure_preset();
        config
    }

    /// Guarantees there is at least one preset (older configs have none) and
    /// that `active_preset` points at one.
    fn ensure_preset(&mut self) {
        if self.presets.is_empty() {
            self.presets.push(Preset {
                name: "Preset 1".into(),
                settings: self.settings.clone(),
                window: self.window.clone(),
            });
        }
        self.active_preset = self.active_preset.min(self.presets.len() - 1);
    }

    /// Copies the live settings and window into the active preset.
    fn store_active_preset(&mut self) {
        if let Some(preset) = self.presets.get_mut(self.active_preset) {
            preset.settings = self.settings.clone();
            preset.window = self.window.clone();
        }
    }

    /// Makes preset `index` the live one. A preset without saved geometry
    /// keeps the window where it is.
    fn load_preset(&mut self, index: usize) {
        let preset = self.presets[index].clone();
        self.settings = preset.settings.with_globals_from(&self.settings);
        if preset.window.is_some() {
            self.window = preset.window;
        }
        self.active_preset = index;
    }

    /// Adds a copy of the current settings and window as a new preset and
    /// switches to it.
    pub fn add_preset(&mut self) {
        self.ensure_preset();
        self.store_active_preset();
        let name = (1..)
            .map(|n| format!("Preset {n}"))
            .find(|name| self.presets.iter().all(|p| &p.name != name))
            .expect("unbounded range");
        self.presets.push(Preset {
            name,
            settings: self.settings.clone(),
            window: self.window.clone(),
        });
        self.active_preset = self.presets.len() - 1;
    }

    pub fn switch_preset(&mut self, index: usize) {
        if index != self.active_preset && index < self.presets.len() {
            self.store_active_preset();
            self.load_preset(index);
        }
    }

    /// Switches to the following preset, wrapping around.
    pub fn next_preset(&mut self) {
        if !self.presets.is_empty() {
            self.switch_preset((self.active_preset + 1) % self.presets.len());
        }
    }

    /// Switches to the preceding preset, wrapping around.
    pub fn previous_preset(&mut self) {
        let count = self.presets.len();
        if count > 0 {
            self.switch_preset((self.active_preset + count - 1) % count);
        }
    }

    /// Deletes a preset (never the last one). Deleting the active preset
    /// switches to its neighbour.
    pub fn delete_preset(&mut self, index: usize) {
        if self.presets.len() <= 1 || index >= self.presets.len() {
            return;
        }
        if index == self.active_preset {
            let neighbour = if index + 1 < self.presets.len() {
                index + 1
            } else {
                index - 1
            };
            self.load_preset(neighbour);
        }
        self.presets.remove(index);
        if self.active_preset > index {
            self.active_preset -= 1;
        }
    }

    pub fn rename_preset(&mut self, index: usize, name: &str) {
        let name = name.trim();
        if let Some(preset) = self.presets.get_mut(index)
            && !name.is_empty()
        {
            preset.name = name.to_string();
        }
    }

    /// Applies a preset operation to these settings and this window, publishes
    /// the resulting settings and saves them.
    pub fn update_presets(&mut self, f: impl FnOnce(&mut Config)) {
        self.settings = (*settings()).clone();
        (self.presets, self.active_preset) = presets();
        f(self);
        set_settings(self.settings.clone());
        set_presets(self.presets.clone(), self.active_preset);
        let (presets, active_preset) = (self.presets.clone(), self.active_preset);
        let window = self.window.clone();
        update_later(move |saved| {
            saved.settings = (*settings()).clone();
            saved.window = window;
            saved.presets = presets;
            saved.active_preset = active_preset;
        });
    }

    /// Saves the config in the background.
    pub fn save(&self) {
        let config = self.clone();
        in_background(move || config.save_to(&config_path()));
    }

    fn account(&self) -> Account {
        Account {
            tokens: self.tokens.clone(),
            login: self.login.clone(),
            display_name: self.display_name.clone(),
            user_id: self.user_id.clone(),
        }
    }

    fn set_account(&mut self, account: Account) {
        self.tokens = account.tokens;
        self.login = account.login;
        self.display_name = account.display_name;
        self.user_id = account.user_id;
    }

    /// Puts the account that could not be written to `path` in place of the
    /// older one read from there.
    fn with_unwritten_account(mut self, path: &std::path::Path) -> Self {
        if let Some(account) = unwritten_accounts().get(path) {
            let age = |tokens: &Tokens| (tokens.sign_in, tokens.expires_at);
            let newer_saved = account.tokens.is_some()
                && self.tokens.as_ref().map(age) > account.tokens.as_ref().map(age);
            if !newer_saved {
                self.set_account(account.clone());
            }
        }
        self
    }

    /// [`save`] against an explicit config path (used by tests).
    fn save_to(&self, path: &std::path::Path) {
        // A long-lived `Config` (the chat window's) is a snapshot from
        // startup, but several fields are written straight to the file by
        // other owners: the settings window (and the side-tab drag) own
        // `settings`, the background updater owns `last_update_check`, the
        // update notice owns `ignored_update`, the chat tabs own
        // `channel_ids` and `recent_emotes`, preset operations own `presets` and `active_preset`,
        // and the background token refresh owns `tokens`.
        // Re-read the file and keep the newer value of each so a stale save
        // does not undo those changes.
        let _guard = write_lock();
        // Not replaced when it is there but cannot be read.
        let Ok(on_disk) = Self::read_to_replace(path) else {
            return;
        };
        let saved_account = on_disk.account();
        let mut config = self.clone();
        config.settings = (*settings()).clone();
        config.last_update_check = on_disk.last_update_check.or(self.last_update_check);
        config.ignored_update = on_disk.ignored_update.or(config.ignored_update);
        for (login, id) in on_disk.channel_ids {
            config.channel_ids.entry(login).or_insert(id);
        }
        config.recent_emotes = on_disk.recent_emotes;
        config.tokens = Self::newer_tokens(self.tokens.as_ref(), on_disk.tokens.as_ref());
        let sign_in = |tokens: &Option<Tokens>| tokens.as_ref().map(|t| t.sign_in);
        if sign_in(&config.tokens) != sign_in(&self.tokens) {
            // The saved tokens are from a later sign-in: so is the account.
            config.login = on_disk.login;
            config.display_name = on_disk.display_name;
            config.user_id = on_disk.user_id;
        }
        if !on_disk.presets.is_empty() {
            config.presets = on_disk.presets;
            config.active_preset = on_disk.active_preset;
        }
        let _ = config.write_over(path, &saved_account);
    }

    /// Changes the saved config in place: reads the file, applies `f` and
    /// writes it back with no other writer in between. For owners of a single
    /// field, which must not save an older copy of everything else.
    pub fn update_file(path: &std::path::Path, f: impl FnOnce(&mut Config)) -> std::io::Result<()> {
        let _guard = write_lock();
        let mut config = Self::read_to_replace(path)?;
        let saved_account = config.account();
        f(&mut config);
        config.write_over(path, &saved_account)
    }

    /// Writes the file, which holds the account `saved`. When that fails, a
    /// changed account is kept to be written later.
    fn write_over(&self, path: &std::path::Path, saved: &Account) -> std::io::Result<()> {
        let written = self.write_to(path);
        let account = self.account();
        if written.is_ok() {
            unwritten_accounts().remove(path);
        } else if account != *saved {
            keep_unwritten(path, account);
        }
        written
    }

    /// Replaces the refresh token `used` of the config at `path`, which cannot
    /// be read now, with `fresh`. Returns whether it was the saved one when the
    /// file was last read.
    pub fn keep_refreshed(path: &std::path::Path, used: &str, fresh: &Tokens) -> bool {
        let refreshes = |tokens: &Tokens| tokens.refresh_token.as_deref() == Some(used);
        let Some(mut account) = last_account().filter(|a| a.tokens.as_ref().is_some_and(refreshes))
        else {
            return false;
        };
        account.tokens = Some(fresh.clone());
        set_last_account(account.clone());
        keep_unwritten(path, account);
        true
    }

    /// Replaces the file in one step (temporary file, then rename), so that a
    /// reader or a crash never sees it half written: an unreadable config is
    /// loaded as the default one, losing the sign-in and the channels.
    fn write_to(&self, path: &std::path::Path) -> std::io::Result<()> {
        use std::io::Write;
        // Also when writing fails: a refreshed token has replaced the old one.
        if path == config_path() {
            set_last_account(self.account());
        }
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let json = serde_json::to_vec_pretty(self)?;
        let target = link_target(path)?;
        // Always the same name, so that one left by a killed process is
        // replaced by the next save: it holds the sign-in tokens.
        let temp = target.with_extension("json.tmp");
        let _ = std::fs::remove_file(&temp);
        let written = (|| {
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
            let mut file = options.open(&temp)?;
            if let Ok(existing) = std::fs::metadata(&target) {
                file.set_permissions(existing.permissions())?;
            }
            file.write_all(&json)?;
            // Not synced to disk: quitting waits for the last save.
            drop(file);
            std::fs::rename(&temp, &target)
        })();
        if written.is_err() {
            let _ = std::fs::remove_file(&temp);
        }
        written
    }

    /// The fresher of two token pairs: the one from the later sign-in, or, of
    /// the same sign-in, the one with the later expiry. A `None` in `current`
    /// is a sign-out and wins over anything on disk.
    pub fn newer_tokens(
        current: Option<&crate::twitch::oauth::Tokens>,
        on_disk: Option<&crate::twitch::oauth::Tokens>,
    ) -> Option<crate::twitch::oauth::Tokens> {
        match (current, on_disk) {
            (None, _) => None,
            (Some(cur), Some(disk))
                if (disk.sign_in, disk.expires_at) > (cur.sign_in, cur.expires_at) =>
            {
                Some(disk.clone())
            }
            (Some(cur), _) => Some(cur.clone()),
        }
    }

    fn read_from(path: &std::path::Path) -> Self {
        std::fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Self>(&bytes).ok())
            .unwrap_or_default()
            .with_unwritten_account(path)
    }

    /// Reads the config in order to write it back. A damaged file is copied to
    /// `config.json.bak` first, since the defaults are about to replace it.
    fn read_to_replace(path: &std::path::Path) -> std::io::Result<Self> {
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default().with_unwritten_account(path));
            }
            Err(e) => return Err(e),
        };
        if let Ok(config) = serde_json::from_slice::<Self>(&bytes) {
            return Ok(config.with_unwritten_account(path));
        }
        if !bytes.is_empty() {
            let target = link_target(path)?;
            // A copy has the permissions of the original.
            std::fs::copy(&target, target.with_extension("json.bak"))?;
        }
        Ok(Self::default())
    }

    pub fn add_channel(&mut self, login: &str) {
        let login = login.trim().trim_start_matches('#').to_lowercase();
        if login.is_empty() {
            return;
        }
        if !self.channels.contains(&login) {
            self.channels.push(login.clone());
        }
        self.last_channel = Some(login);
    }
}

/// The tokens in the config file, for the core to refresh.
pub struct SavedTokens;

impl crate::twitch::oauth::TokenStore for SavedTokens {
    fn load(&self) -> Option<Tokens> {
        // A sign-in or sign-out may still be on its way to the file.
        finish_saving();
        Config::read_file().tokens
    }

    fn replace(&self, used: &str, fresh: &Tokens) -> bool {
        store_refreshed(&config_path(), used, fresh)
    }
}

/// Saves `fresh`, obtained with the refresh token `used`, unless the saved
/// tokens are no longer the ones it replaces: the user signed out or switched
/// accounts during the request. Returns whether `fresh` is still wanted.
fn store_refreshed(path: &std::path::Path, used: &str, fresh: &Tokens) -> bool {
    let mut wanted = None;
    let _ = Config::update_file(path, |config| {
        let refreshed = config
            .tokens
            .as_mut()
            .filter(|t| t.refresh_token.as_deref() == Some(used));
        wanted = Some(refreshed.is_some());
        if let Some(tokens) = refreshed {
            *tokens = fresh.clone();
        }
    });
    // Unknown when the file could not be read.
    wanted.unwrap_or_else(|| Config::keep_refreshed(path, used, fresh))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_config_has_the_default_settings() {
        let json = |settings: &Settings| serde_json::to_value(settings).unwrap();
        let empty: Config = serde_json::from_str("{}").unwrap();
        assert_eq!(json(&empty.settings), json(&Settings::default()));
        let empty: Config = serde_json::from_str(r#"{"settings":{}}"#).unwrap();
        assert_eq!(json(&empty.settings), json(&Settings::default()));
        let some: Settings = serde_json::from_str(r#"{"font_size":20.0}"#).unwrap();
        assert_eq!((some.font_size, some.scrollback_lines), (20.0, 1000));
    }

    #[test]
    fn preview_size_limit_defaults_and_is_clamped() {
        let mut settings: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(settings.preview_max_bytes(), 10 * 1024 * 1024);
        settings.preview_max_mb = 0;
        assert_eq!(settings.preview_max_bytes(), 1024 * 1024);
        settings.preview_max_mb = u32::MAX;
        assert_eq!(settings.preview_max_bytes(), 100 * 1024 * 1024);
    }

    #[test]
    fn stale_save_keeps_file_owned_fields() {
        let path =
            std::env::temp_dir().join(format!("purrly-stale-save-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&path);
        // Long-lived app config loaded at startup (an earlier check and
        // ignored version, signed in with the old token pair).
        let mut stale = Config {
            login: Some("kindlycat".into()),
            last_update_check: Some(1_600_000_000),
            ignored_update: Some("0.1.0".into()),
            tokens: Some(tokens("new-access", 1_000)),
            ..Default::default()
        };
        std::fs::write(&path, serde_json::to_vec_pretty(&stale).unwrap()).unwrap();
        // Other owners write straight to the file: the updater records a
        // check, the update notice ignores a version, a chat tab
        // remembers a broadcaster id and the token refresh rotates the
        // tokens.
        let mut on_disk: Config = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        on_disk.last_update_check = Some(1_700_000_000);
        on_disk.ignored_update = Some("0.2.0".into());
        on_disk
            .channel_ids
            .insert("c_a_k_e".into(), "43899589".into());
        on_disk.tokens = Some(tokens("new-access", 2_000_000_000));
        std::fs::write(&path, serde_json::to_vec_pretty(&on_disk).unwrap()).unwrap();
        // The stale clone saves after changing an unrelated field.
        stale.display_name = Some("KindlyCat".into());
        stale.save_to(&path);
        let saved: Config = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved.last_update_check, Some(1_700_000_000));
        assert_eq!(saved.ignored_update.as_deref(), Some("0.2.0"));
        assert_eq!(
            saved.channel_ids.get("c_a_k_e").map(String::as_str),
            Some("43899589")
        );
        assert_eq!(
            saved.tokens.as_ref().map(|t| t.access_token.as_str()),
            Some("new-access")
        );
        assert_eq!(saved.login.as_deref(), Some("kindlycat"));
        assert_eq!(saved.display_name.as_deref(), Some("KindlyCat"));
        let _ = std::fs::remove_file(&path);
    }

    fn geometry(x: f32) -> WindowGeometry {
        WindowGeometry {
            x,
            y: 0.0,
            width: 400.0,
            height: 600.0,
            display: None,
        }
    }

    fn two_presets() -> Config {
        let mut config = Config {
            window: Some(geometry(1.0)),
            ..Default::default()
        };
        config.add_preset();
        config.settings.font_size = 20.0;
        config.window = Some(geometry(2.0));
        config
    }

    #[test]
    fn colours_keep_their_alpha() {
        for hex in ["#e78284", "#e7828480", "#00000000", "#12345601"] {
            assert_eq!(hex_color(parse_hex_color(hex).unwrap()), hex);
        }
        assert_eq!(parse_hex_color("#e78284").unwrap().a, 1.0);
        assert_eq!(parse_hex_color("e78284ff"), parse_hex_color("#e78284"));
        for malformed in ["", "#fff", "#e782848", "#e78284801", "#gg8284"] {
            assert_eq!(parse_hex_color(malformed), None);
        }
    }

    #[test]
    fn messages_are_plain_unless_the_config_says_otherwise() {
        let read = |json: &str| serde_json::from_str::<Settings>(json).unwrap();
        for plain in [Settings::default(), read("{}")] {
            assert!(!plain.alternating_rows && !plain.message_separators);
            assert!(!plain.highlight_own && plain.highlight_mentions);
        }
        let saved = read(
            r#"{"alternating_rows": true, "message_separators": true, "highlight_own": true}"#,
        );
        assert!(saved.alternating_rows && saved.message_separators && saved.highlight_own);
    }

    #[test]
    fn message_buttons_show_unless_the_config_says_otherwise() {
        let read = |json: &str| serde_json::from_str::<Settings>(json).unwrap();
        for settings in [Settings::default(), read("{}")] {
            assert!(settings.reply_button && settings.copy_button && settings.copy_send_button);
        }
        let saved = read(r#"{"copy_send_button": false}"#);
        assert!(saved.reply_button && saved.copy_button && !saved.copy_send_button);
    }

    #[test]
    fn compact_messages_have_less_padding() {
        let normal: Settings = serde_json::from_str("{}").unwrap();
        let compact = Settings {
            compact_messages: true,
            ..normal.clone()
        };
        assert_eq!(normal.message_padding(), 4.0);
        assert_eq!(compact.message_padding(), 0.0);
        for edge_to_edge in [false, true] {
            let side = |s: &Settings| s.message_side_padding(edge_to_edge);
            assert!(side(&compact) < side(&normal));
        }
        // Without space around the block there is more inside it.
        for settings in [&normal, &compact] {
            assert!(settings.message_side_padding(true) > settings.message_side_padding(false));
        }
        // The chat measures its rows again when this changes.
        assert_ne!(normal.row_layout(), compact.row_layout());
    }

    #[test]
    fn each_theme_keeps_its_own_colours() {
        // A config from before there was a choice of themes.
        let mut settings: Settings =
            serde_json::from_str(r##"{"theme": {"background": "#101010"}}"##).unwrap();
        assert_eq!(settings.flavor, "frappe");
        settings.set_flavor("latte");
        assert_eq!(settings.theme, ThemeOverrides::default());
        settings.theme.set("link", Some("#123456".into()));
        settings.set_flavor("frappe");
        assert_eq!(settings.theme.get("background"), Some("#101010"));
        assert_eq!(settings.theme.get("link"), None);
        // Choosing the theme in use changes nothing.
        settings.set_flavor("frappe");
        assert_eq!(settings.theme.get("background"), Some("#101010"));
        settings.set_flavor("latte");
        assert_eq!(settings.theme.get("link"), Some("#123456"));
    }

    #[test]
    fn the_theme_follows_the_colour_scheme() {
        use crate::ui::theme::{ColorScheme, Flavor};
        let mut settings: Settings =
            serde_json::from_str(r##"{"theme": {"background": "#101010"}}"##).unwrap();
        // By default the system decides.
        assert!(!settings.sync_flavor(true));
        assert_eq!(settings.flavor, "frappe");
        assert!(settings.sync_flavor(false));
        assert_eq!(settings.flavor, "latte");
        assert_eq!(settings.theme, ThemeOverrides::default());
        // The dark theme can be chosen while the light one is shown.
        settings.set_dark_flavor(Flavor::Mocha, false);
        assert_eq!(settings.flavor, "latte");
        assert!(settings.sync_flavor(true));
        assert_eq!(settings.flavor, "mocha");
        settings.set_color_scheme(ColorScheme::Light, true);
        assert_eq!(settings.flavor, "latte");
        assert!(!settings.sync_flavor(true));
        settings.set_color_scheme(ColorScheme::Dark, false);
        assert_eq!(settings.flavor, "mocha");
        // The colours chosen for the first theme are still there.
        settings.set_dark_flavor(Flavor::Frappe, false);
        assert_eq!(settings.theme.get("background"), Some("#101010"));
        // Latte is no dark theme.
        settings.dark_flavor = "latte".into();
        settings.sync_flavor(false);
        assert_eq!(settings.flavor, "frappe");
        // The same for the light one.
        settings.set_light_flavor(Flavor::GithubLight, false);
        assert_eq!(settings.flavor, "frappe");
        settings.set_color_scheme(ColorScheme::Light, true);
        assert_eq!(settings.flavor, "github-light");
        settings.light_flavor = "mocha".into();
        settings.sync_flavor(true);
        assert_eq!(settings.flavor, "latte");
    }

    #[test]
    fn old_config_becomes_a_single_preset() {
        let mut config: Config =
            serde_json::from_str(r#"{"settings": {"font_size": 18.0}, "active_preset": 7}"#)
                .unwrap();
        config.ensure_preset();
        assert_eq!(config.presets.len(), 1);
        assert_eq!(config.presets[0].name, "Preset 1");
        assert_eq!(config.presets[0].settings.font_size, 18.0);
        assert_eq!(config.active_preset, 0);
    }

    #[test]
    fn switching_presets_swaps_settings_and_window() {
        let mut config = two_presets();
        config.next_preset();
        assert_eq!(config.active_preset, 0);
        assert_eq!(config.settings.font_size, Settings::default().font_size);
        assert_eq!(config.window, Some(geometry(1.0)));
        config.next_preset();
        assert_eq!(config.active_preset, 1);
        assert_eq!(config.settings.font_size, 20.0);
        assert_eq!(config.window, Some(geometry(2.0)));
    }

    #[test]
    fn previous_and_next_preset_go_opposite_ways() {
        let mut config = two_presets();
        config.add_preset();
        config.switch_preset(0);
        config.previous_preset();
        assert_eq!(config.active_preset, 2);
        config.previous_preset();
        assert_eq!(config.active_preset, 1);
        config.next_preset();
        assert_eq!(config.active_preset, 2);
    }

    #[test]
    fn the_tab_prefix_is_modifiers_or_unset() {
        assert!(tab_prefix_ok(&Settings::default().shortcut_tab));
        assert!(tab_prefix_ok("ctrl-alt"));
        assert!(tab_prefix_ok(""));
        assert!(!tab_prefix_ok("ctrl-1"));
        assert!(!tab_prefix_ok("f5"));
    }

    #[test]
    fn global_settings_survive_a_switch() {
        let mut config = two_presets();
        config.settings.shortcut_next_preset = "f6".into();
        config.settings.proxy_enabled = true;
        config.settings.beta_updates = false;
        config.settings.notify_live = false;
        config.settings.notify_whispers = false;
        config.settings.notification_position = "bottom_left".into();
        config.settings.mention_sound = false;
        config.settings.whisper_sound_name = "bubble".into();
        config.settings.live_sound_file = Some("/a.wav".into());
        config.settings.update_sound_volume = 0.5;
        config.switch_preset(0);
        assert_eq!(config.settings.shortcut_next_preset, "f6");
        assert!(config.settings.proxy_enabled);
        assert!(!config.settings.beta_updates);
        assert!(!config.settings.notify_live);
        assert!(!config.settings.notify_whispers);
        assert_eq!(config.settings.notification_position, "bottom_left");
        assert!(!config.settings.mention_sound);
        assert_eq!(config.settings.whisper_sound_name, "bubble");
        assert_eq!(config.settings.live_sound_file.as_deref(), Some("/a.wav"));
        assert_eq!(config.settings.update_sound_volume, 0.5);
    }

    #[test]
    fn deleting_presets_keeps_a_valid_active_one() {
        let mut config = two_presets();
        config.add_preset();
        // Deleting one before the active preset shifts the index.
        config.delete_preset(0);
        assert_eq!(config.active_preset, 1);
        assert_eq!(config.presets[1].name, "Preset 3");
        // Deleting the active (last) preset loads its neighbour.
        config.window = Some(geometry(3.0));
        config.delete_preset(1);
        assert_eq!(config.active_preset, 0);
        assert_eq!(config.window, Some(geometry(2.0)));
        // The last preset cannot be deleted.
        config.delete_preset(0);
        assert_eq!(config.presets.len(), 1);
    }

    #[test]
    fn new_and_renamed_presets_get_usable_names() {
        let mut config = two_presets();
        config.rename_preset(0, "  Stream  ");
        config.rename_preset(1, "   ");
        config.add_preset();
        let names: Vec<_> = config.presets.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["Stream", "Preset 2", "Preset 1"]);
    }

    #[test]
    fn stale_save_keeps_presets() {
        let path = std::env::temp_dir().join(format!("purrly-presets-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let mut stale = Config::default();
        stale.ensure_preset();
        two_presets().write_to(&path).unwrap();
        stale.save_to(&path);
        let saved = Config::read_from(&path);
        assert_eq!(saved.presets.len(), 2);
        assert_eq!(saved.active_preset, 1);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_token_that_could_not_be_written_is_written_later() {
        let dir = std::env::temp_dir().join(format!("purrly-unwritten-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("config.json");
        let set = |t: Option<Tokens>| Config::update_file(&path, |c| c.tokens = t);
        let on_disk = || {
            let config: Config = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            config.tokens.map(|t| t.access_token)
        };
        set(Some(tokens("old", 1))).unwrap();
        // A folder in the place of the temporary file: nothing can be written.
        let blocked = dir.join("config.json.tmp");
        std::fs::create_dir(&blocked).unwrap();
        assert!(set(Some(tokens("fresh", 2))).is_err());
        assert_eq!(on_disk().as_deref(), Some("old"));
        // It is the one in use, also when another write fails.
        assert!(Config::update_file(&path, |c| c.last_channel = Some("a".into())).is_err());
        let used = Config::read_from(&path).tokens.unwrap();
        assert_eq!(used.access_token, "fresh");

        std::fs::remove_dir(&blocked).unwrap();
        Config::update_file(&path, |_| {}).unwrap();
        assert_eq!(on_disk().as_deref(), Some("fresh"));
        assert!(!has_unwritten_account(&path));

        // The same for signing out.
        std::fs::create_dir(&blocked).unwrap();
        assert!(set(None).is_err());
        assert!(Config::read_from(&path).tokens.is_none());
        std::fs::remove_dir(&blocked).unwrap();
        Config::update_file(&path, |_| {}).unwrap();
        assert_eq!(on_disk(), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn background_work_is_done_in_order() {
        let done = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        for n in 0..20 {
            let done = done.clone();
            in_background(move || {
                assert!(n != 5, "one that fails");
                done.lock().unwrap().push(n);
            });
        }
        finish_saving();
        let expected: Vec<i32> = (0..20).filter(|n| *n != 5).collect();
        assert_eq!(*done.lock().unwrap(), expected);
    }

    #[test]
    fn old_config_gets_default_mention_sound_volume() {
        let settings: Settings = serde_json::from_str("{\"mention_sound\": true}").unwrap();
        assert_eq!(settings.mention_sound_volume, 1.0);
        assert_eq!(settings.mention_sound_name, "pop");
        assert_eq!(settings.mention_sound_file, None);
    }

    #[test]
    fn expand_tilde_expands_home() {
        let home = std::env::var("HOME").unwrap_or_else(|_| home_dir().display().to_string());
        assert_eq!(expand_tilde("~/a.wav"), PathBuf::from(&home).join("a.wav"));
        assert_eq!(expand_tilde("/abs/a.wav"), PathBuf::from("/abs/a.wav"));
    }

    fn tokens(access: &str, expires_at: u64) -> crate::twitch::oauth::Tokens {
        crate::twitch::oauth::Tokens {
            access_token: access.into(),
            refresh_token: Some(format!("refresh-{access}")),
            expires_at,
            scopes: Vec::new(),
            sign_in: 0,
        }
    }

    #[test]
    fn stale_save_keeps_rotated_tokens_but_honours_sign_out() {
        let path = std::env::temp_dir().join(format!("purrly-tokens-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let mut stale = Config {
            tokens: Some(tokens("old", 1_000)),
            ..Default::default()
        };
        std::fs::write(&path, serde_json::to_vec_pretty(&stale).unwrap()).unwrap();
        // A background refresh rotated the tokens on disk (later expiry).
        let mut rotated: Config = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        rotated.tokens = Some(tokens("new", 2_000));
        std::fs::write(&path, serde_json::to_vec_pretty(&rotated).unwrap()).unwrap();
        // The stale clone saves after changing an unrelated field.
        stale.display_name = Some("KindlyCat".into());
        stale.save_to(&path);
        let saved: Config = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(
            saved.tokens.as_ref().map(|t| t.access_token.as_str()),
            Some("new")
        );
        // Signing out clears the tokens even though the file still has them.
        stale.tokens = None;
        stale.save_to(&path);
        let saved: Config = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert!(saved.tokens.is_none());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn newer_tokens_picks_later_expiry_and_respects_sign_out() {
        let cur = tokens("cur", 1_000);
        let disk = tokens("disk", 2_000);
        assert_eq!(
            Config::newer_tokens(Some(&cur), Some(&disk)).map(|t| t.access_token),
            Some("disk".into())
        );
        assert_eq!(
            Config::newer_tokens(Some(&disk), Some(&cur)).map(|t| t.access_token),
            Some("disk".into())
        );
        // A later sign-in wins over any expiry of an earlier one.
        let switched = crate::twitch::oauth::Tokens {
            sign_in: 5,
            ..cur.clone()
        };
        for (a, b) in [(&switched, &disk), (&disk, &switched)] {
            let newer = Config::newer_tokens(Some(a), Some(b));
            assert_eq!(newer.map(|t| t.access_token), Some("cur".into()));
        }
        // No in-memory tokens (signed out) stays signed out.
        assert!(Config::newer_tokens(None, Some(&disk)).is_none());
        // Nothing on disk keeps the in-memory pair.
        assert_eq!(
            Config::newer_tokens(Some(&cur), None).map(|t| t.access_token),
            Some("cur".into())
        );
    }

    #[test]
    fn an_account_switch_is_not_undone_by_older_copies() {
        let dir = std::env::temp_dir().join(format!("purrly-switch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("config.json");
        let account = |name: &str, sign_in, expires_at| Config {
            tokens: Some(crate::twitch::oauth::Tokens {
                sign_in,
                ..tokens(name, expires_at)
            }),
            login: Some(name.into()),
            user_id: Some(format!("id-{name}")),
            ..Default::default()
        };
        // The old account's token would live longer.
        let old = account("old", 1, 9_000);
        old.save_to(&path);
        account("new", 2, 1_000).save_to(&path);
        for _ in 0..2 {
            let saved = Config::read_from(&path);
            assert_eq!(saved.tokens.unwrap().access_token, "new");
            assert_eq!(saved.login.as_deref(), Some("new"));
            assert_eq!(saved.user_id.as_deref(), Some("id-new"));
            // Another copy of the app still has the old account.
            old.save_to(&path);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_damaged_config_is_kept_aside() {
        let dir = std::env::temp_dir().join(format!("purrly-damaged-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");
        let damaged = br#"{ "channels": ["a", "b"], oops"#;
        std::fs::write(&path, damaged).unwrap();
        Config::default().save_to(&path);
        assert!(serde_json::from_slice::<Config>(&std::fs::read(&path).unwrap()).is_ok());
        let backup = dir.join("config.json.bak");
        assert_eq!(std::fs::read(&backup).unwrap(), damaged);
        // Later saves leave the copy alone.
        Config::default().save_to(&path);
        assert_eq!(std::fs::read(&backup).unwrap(), damaged);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_config_that_cannot_be_read_is_not_replaced() {
        // Stands for a file without the permission to read it.
        let path = std::env::temp_dir().join(format!("purrly-unreadable-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Config::default().save_to(&path);
        assert!(Config::update_file(&path, |_| ()).is_err());
        assert!(path.is_dir());
        std::fs::remove_dir_all(&path).unwrap();
    }

    #[test]
    fn concurrent_updates_keep_every_change() {
        let dir = std::env::temp_dir().join(format!("purrly-update-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("config.json");
        std::thread::scope(|scope| {
            for n in 0..8 {
                let path = &path;
                scope.spawn(move || {
                    Config::update_file(path, |config| config.channels.push(n.to_string()))
                        .unwrap();
                });
            }
        });
        assert_eq!(Config::read_from(&path).channels.len(), 8);
        // The temporary file was renamed away.
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn rewriting_keeps_the_symlink_and_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("purrly-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (real, link) = (dir.join("real.json"), dir.join("config.json"));
        Config::default().write_to(&real).unwrap();
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        Config::update_file(&link, |config| config.add_channel("someone")).unwrap();
        assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(Config::read_from(&real).channels, ["someone"]);
        let mode = std::fs::metadata(&real).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn dangling_symlink_is_written_through_or_left_alone() {
        let dir = std::env::temp_dir().join(format!("purrly-dangling-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let link = dir.join("config.json");
        std::os::unix::fs::symlink("synced/real.json", &link).unwrap();
        // The folder is missing: the save fails and the link stays.
        assert!(Config::default().write_to(&link).is_err());
        assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
        // Only the file is missing: it is created behind the link.
        std::fs::create_dir(dir.join("synced")).unwrap();
        Config::default().write_to(&link).unwrap();
        assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
        assert!(dir.join("synced/real.json").is_file());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn new_config_is_private_and_a_stale_temp_file_is_replaced() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("purrly-private-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");
        std::fs::write(dir.join("config.json.tmp"), b"left over").unwrap();
        Config::default().write_to(&path).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn refreshed_tokens(name: &str) -> Tokens {
        Tokens {
            access_token: format!("access-{name}"),
            refresh_token: Some(name.to_string()),
            expires_at: 0,
            scopes: Vec::new(),
            sign_in: 0,
        }
    }

    #[test]
    fn refresh_does_not_undo_a_sign_out_or_account_switch() {
        let dir = std::env::temp_dir().join(format!("purrly-refresh-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("config.json");
        let save = |t: Option<Tokens>| Config::update_file(&path, |c| c.tokens = t).unwrap();
        let saved = || {
            let bytes = std::fs::read(&path).unwrap();
            let config: Config = serde_json::from_slice(&bytes).unwrap();
            config.tokens.and_then(|t| t.refresh_token)
        };

        save(Some(refreshed_tokens("old")));
        assert!(store_refreshed(&path, "old", &refreshed_tokens("new")));
        assert_eq!(saved().as_deref(), Some("new"));

        save(Some(refreshed_tokens("other-account")));
        assert!(!store_refreshed(&path, "old", &refreshed_tokens("new")));
        assert_eq!(saved().as_deref(), Some("other-account"));

        save(None);
        assert!(!store_refreshed(&path, "old", &refreshed_tokens("new")));
        assert_eq!(saved(), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_default_name_style_is_known() {
        let default = Settings::default().name_style;
        assert_eq!(default, crate::chat::NameStyle::default().key());
    }
}
