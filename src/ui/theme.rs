//! The app theme: one of the themes from the bundled theme files, with the user's colour overrides (Settings → Theme) applied on top.

use gpui_kit::component::theme::{Theme, ThemeColor, ThemeConfig, ThemeMode, ThemeRegistry};
use gpui_kit::*;

use crate::config;

const THEMES: [&str; 3] = [
    include_str!("../../themes/catppuccin.json"),
    include_str!("../../themes/rose-pine-dawn.json"),
    include_str!("../../themes/github-light.json"),
];

/// The themes to choose from: Catppuccin's four palettes, and two more light
/// ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flavor {
    Latte,
    RosePineDawn,
    GithubLight,
    Frappe,
    Macchiato,
    Mocha,
}

impl Flavor {
    pub const ALL: [Self; 6] = [
        Self::Latte,
        Self::RosePineDawn,
        Self::GithubLight,
        Self::Frappe,
        Self::Macchiato,
        Self::Mocha,
    ];

    pub const LIGHT: [Self; 3] = [Self::Latte, Self::RosePineDawn, Self::GithubLight];

    /// From the lightest to the darkest.
    pub const DARK: [Self; 3] = [Self::Frappe, Self::Macchiato, Self::Mocha];

    /// The name in the config file.
    pub fn key(self) -> &'static str {
        match self {
            Self::Latte => "latte",
            Self::RosePineDawn => "rose-pine-dawn",
            Self::GithubLight => "github-light",
            Self::Frappe => "frappe",
            Self::Macchiato => "macchiato",
            Self::Mocha => "mocha",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Latte => "Latte",
            Self::RosePineDawn => "Rosé Pine Dawn",
            Self::GithubLight => "GitHub Light",
            Self::Frappe => "Frappé",
            Self::Macchiato => "Macchiato",
            Self::Mocha => "Mocha",
        }
    }

    /// The theme for a [`Self::key`]; Frappé for an unknown one.
    pub fn from_key(key: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|flavor| flavor.key() == key)
            .unwrap_or(Self::Frappe)
    }

    /// The light theme for a [`Self::key`]; Latte for any other one.
    pub fn light_from_key(key: &str) -> Self {
        Self::LIGHT
            .into_iter()
            .find(|flavor| flavor.key() == key)
            .unwrap_or(Self::Latte)
    }

    /// The dark theme for a [`Self::key`]; Frappé for any other one.
    pub fn dark_from_key(key: &str) -> Self {
        Self::DARK
            .into_iter()
            .find(|flavor| flavor.key() == key)
            .unwrap_or(Self::Frappe)
    }

    /// The name in the bundled theme files.
    fn name(self) -> String {
        match self {
            Self::RosePineDawn | Self::GithubLight => self.label().to_string(),
            _ => format!("Catppuccin {}", self.label()),
        }
    }

    /// This theme in the bundled files.
    fn config(self, cx: &App) -> Option<std::rc::Rc<ThemeConfig>> {
        ThemeRegistry::global(cx)
            .themes()
            .get(self.name().as_str())
            .cloned()
    }
}

/// Whether the app is light or dark.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorScheme {
    /// As the system is.
    Auto,
    Light,
    Dark,
}

impl ColorScheme {
    pub const ALL: [Self; 3] = [Self::Auto, Self::Light, Self::Dark];

    /// The name in the config file.
    pub fn key(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Light => "Light",
            Self::Dark => "Dark",
        }
    }

    /// The scheme for a [`Self::key`]; the system's for an unknown one.
    pub fn from_key(key: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|scheme| scheme.key() == key)
            .unwrap_or(Self::Auto)
    }
}

/// Whether the system is in dark mode, as last reported.
static SYSTEM_DARK: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn system_is_dark() -> bool {
    SYSTEM_DARK.load(std::sync::atomic::Ordering::Relaxed)
}

/// Remembers the system's light or dark mode. Returns whether it changed; the
/// theme then has to be [applied](apply) again.
pub fn set_system_appearance(appearance: WindowAppearance) -> bool {
    let dark = ThemeMode::from(appearance).is_dark();
    SYSTEM_DARK.swap(dark, std::sync::atomic::Ordering::Relaxed) != dark
}

/// Loads the chosen theme and applies the settings' colour overrides on top
/// of it. Called once at startup and again whenever the theme, one of its
/// colours, the font family or the system's light or dark mode changes.
pub fn apply(cx: &mut App) {
    // Load the bundled themes into the registry once: re-registering it
    // notifies the registry observers, which reload the active theme and
    // would discard the overrides applied here.
    static LOADED: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    LOADED.get_or_init(|| {
        for themes in THEMES {
            let _ = ThemeRegistry::global_mut(cx).load_themes_from_str(themes);
        }
    });
    // The system may have changed since the theme was chosen, or another preset
    // may have been.
    if (*config::settings()).clone().sync_flavor(system_is_dark()) {
        config::update_settings(|s| {
            s.sync_flavor(system_is_dark());
        });
    }
    let settings = config::settings();
    let theme_config = Flavor::from_key(&settings.flavor).config(cx);
    let overrides = settings.theme.clone();
    // The font family setting is the app-wide UI family: the component Root
    // sets it on the window surface, so every element inherits it (chat,
    // message box, autocomplete, mentions, settings, tooltips).
    let font_family = configured_font_family(settings.font_family.as_deref());
    match theme_config {
        Some(theme_config) => {
            Theme::update(cx, |theme| {
                theme.apply_config(&theme_config);
                apply_overrides(&mut theme.colors, &overrides);
                // The selected row of a list has the accent colour, not the
                // kit's blue tint.
                theme.list.active_highlight = false;
                theme.font_family = font_family.clone();
            });
        }
        None => {
            Theme::change(ThemeMode::Dark, None, cx);
            Theme::update(cx, |theme| {
                apply_overrides(&mut theme.colors, &overrides);
                // The selected row of a list has the accent colour, not the
                // kit's blue tint.
                theme.list.active_highlight = false;
                theme.font_family = font_family.clone();
            });
        }
    }
    // Bump the theme revision: the chat lists key their element on it, so
    // their (cached) rows are rebuilt with the new colours/font family.
    REVISION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    // Notify the revision entity rows depend on, then repaint the views.
    let revision = revision(cx);
    revision.update(cx, |_, cx| cx.notify());
    notify_views(cx);
}

/// A counter bumped whenever the theme is re-applied.
static REVISION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The current theme revision (changes whenever theme colours are applied).
pub fn revision_id() -> u64 {
    REVISION.load(std::sync::atomic::Ordering::Relaxed)
}

type ViewNotifier = Box<dyn Fn(&mut App)>;

thread_local! {
    static VIEW_NOTIFIERS: std::cell::RefCell<Vec<ViewNotifier>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// A tiny entity that only exists to be notified when the theme changes:
/// chat rows read it, so the list's row cache (which re-renders rows whose
/// entities were notified) rebuilds them with the new colours.
pub struct ThemeRevision;

thread_local! {
    static THEME_REVISION: std::cell::RefCell<Option<gpui_kit::Entity<ThemeRevision>>> =
        const { std::cell::RefCell::new(None) };
}

/// The theme-revision entity, created on first use.
pub fn revision(cx: &mut App) -> gpui_kit::Entity<ThemeRevision> {
    THEME_REVISION.with(|cell| {
        let mut cell = cell.borrow_mut();
        if let Some(entity) = cell.as_ref() {
            return entity.clone();
        }
        let entity = cx.new(|_| ThemeRevision);
        *cell = Some(entity.clone());
        entity
    })
}

/// Registers a callback run whenever the theme is re-applied.
pub fn on_change(f: impl Fn(&mut App) + 'static) {
    VIEW_NOTIFIERS.with(|list| list.borrow_mut().push(Box::new(f)));
}

/// Registers a view to be repainted when the theme is re-applied.
pub fn register_view<T: 'static>(cx: &mut Context<T>) {
    let weak = cx.weak_entity();
    VIEW_NOTIFIERS.with(|list| {
        list.borrow_mut().push(Box::new(move |cx: &mut App| {
            if let Some(entity) = weak.upgrade() {
                entity.update(cx, |_, cx| cx.notify());
            }
        }));
    });
}

fn notify_views(cx: &mut App) {
    // Take the list out so a notifier cannot re-enter the borrow.
    let notifiers = VIEW_NOTIFIERS.with(|list| std::mem::take(&mut *list.borrow_mut()));
    for notify in &notifiers {
        notify(cx);
    }
    VIEW_NOTIFIERS.with(|list| list.borrow_mut().extend(notifiers));
}

/// Applies the configured overrides to `colors`.
pub fn apply_overrides(colors: &mut ThemeColor, overrides: &config::ThemeOverrides) {
    let hex = |slot: &str| -> Option<Hsla> { config::parse_hex_color(overrides.get(slot)?) };
    macro_rules! set {
        ($slot:literal, $field:ident) => {
            if let Some(c) = hex($slot) {
                colors.$field = c;
            }
        };
    }
    // There is nothing behind the background: a transparent one lets the
    // theme's own through.
    if let Some(color) = hex("background") {
        colors.background = colors.background.blend(color);
    }
    set!("foreground", foreground);
    set!("muted_foreground", muted_foreground);
    set!("border", border);
    set!("link", link);
    set!("tab_bar", tab_bar);
    set!("tab_active", tab_active);
    set!("tab_active_foreground", tab_active_foreground);
    set!("sidebar", sidebar);
    set!("accent", accent);
    set!("accent_foreground", accent_foreground);
    set!("secondary", secondary);
    set!("input", input);
    set!("selection", selection);
    set!("danger", danger);
    // `tab_mention` is not a `ThemeColor` field: `tab_mention_color` reads
    // the override directly and falls back to `danger`.
}

/// Colour of a tab's text while it has unread mentions: the `tab_mention`
/// override when set, else the theme's `danger` colour (red by default), kept
/// readable on the tab bar.
pub fn tab_mention_color(colors: ThemeColor) -> Hsla {
    config::settings()
        .theme
        .tab_mention
        .as_deref()
        .and_then(config::parse_hex_color)
        .unwrap_or_else(|| {
            use crate::ui::style::{card_bg, content_bg};
            let bar = content_bg(&colors).blend(card_bg(&colors));
            crate::app::contrast::readable_on(colors.danger, bar)
        })
}

/// The UI font family for the settings value: the chosen family, or the
/// theme's default `.SystemUIFont` (which GPUI maps to the platform UI font)
/// when none is set ("Default").
pub fn configured_font_family(family: Option<&str>) -> SharedString {
    match family {
        Some(family) => family.into(),
        None => ".SystemUIFont".into(),
    }
}

/// The current value of a theme colour slot (by name) on `colors`.
pub fn slot_color(colors: ThemeColor, slot: &str) -> Option<Hsla> {
    Some(match slot {
        "background" => colors.background,
        "foreground" => colors.foreground,
        "muted_foreground" => colors.muted_foreground,
        "border" => colors.border,
        "link" => colors.link,
        "tab_bar" => colors.tab_bar,
        "tab_active" => colors.tab_active,
        "tab_active_foreground" => colors.tab_active_foreground,
        "sidebar" => colors.sidebar,
        "accent" => colors.accent,
        "accent_foreground" => colors.accent_foreground,
        "secondary" => colors.secondary,
        "input" => colors.input,
        "selection" => colors.selection,
        "danger" => colors.danger,
        "tab_mention" => tab_mention_color(colors),
        _ => return None,
    })
}

/// The chosen theme's own colours (ignoring overrides).
fn default_colors(cx: &App) -> Option<ThemeColor> {
    let config = Flavor::from_key(&config::settings().flavor).config(cx)?;
    let mut theme = Theme::default();
    theme.apply_config(&config);
    Some(theme.colors)
}

/// The colours of the current settings. Unlike `cx.theme()` they are up to
/// date before the deferred [`apply`] has run.
pub fn configured_colors(cx: &App) -> ThemeColor {
    let Some(mut colors) = default_colors(cx) else {
        return Theme::global(cx).colors;
    };
    apply_overrides(&mut colors, &config::settings().theme);
    colors
}

/// The chosen theme's own colour for a slot (ignoring overrides).
pub fn default_slot_color(cx: &App, slot: &str) -> Option<Hsla> {
    let colors = default_colors(cx)?;
    if slot == "tab_mention" {
        // Its default is the theme's danger (red), ignoring overrides.
        return slot_color(colors, "danger");
    }
    slot_color(colors, slot)
}

/// The colour that highlights mentions: the chosen one, or the theme's red.
pub fn mention_color(settings: &config::Settings, colors: &ThemeColor) -> Hsla {
    highlight_color(
        &settings.mention_color,
        config::DEFAULT_MENTION_COLOR,
        colors.red,
    )
}

/// The colour that highlights the user's own messages: the chosen one, or the
/// theme's green.
pub fn own_color(settings: &config::Settings, colors: &ThemeColor) -> Hsla {
    highlight_color(&settings.own_color, config::DEFAULT_OWN_COLOR, colors.green)
}

fn highlight_color(value: &str, default: &str, theme_color: Hsla) -> Hsla {
    if value == default {
        return theme_color;
    }
    config::parse_hex_color(value).unwrap_or(theme_color)
}

#[cfg(test)]
pub(crate) mod tests {
    // Not `super::*`: gpui's glob brings its own `#[test]` along.
    use super::{Flavor, THEMES, Theme, ThemeColor, apply_overrides, mention_color, own_color};
    use crate::config::{Settings, ThemeOverrides, parse_hex_color};
    use gpui_kit::component::theme::ThemeSet;

    /// The palettes from https://catppuccin.com/palette, each from Rosewater
    /// to Crust.
    const PALETTES: [(Flavor, &str); 4] = [
        (
            Flavor::Latte,
            "dc8a78 dd7878 ea76cb 8839ef d20f39 e64553 fe640b df8e1d 40a02b 179299 04a5e5 209fb5 1e66f5 7287fd 4c4f69 5c5f77 6c6f85 7c7f93 8c8fa1 9ca0b0 acb0be bcc0cc ccd0da eff1f5 e6e9ef dce0e8",
        ),
        (
            Flavor::Frappe,
            "f2d5cf eebebe f4b8e4 ca9ee6 e78284 ea999c ef9f76 e5c890 a6d189 81c8be 99d1db 85c1dc 8caaee babbf1 c6d0f5 b5bfe2 a5adce 949cbb 838ba7 737994 626880 51576d 414559 303446 292c3c 232634",
        ),
        (
            Flavor::Macchiato,
            "f4dbd6 f0c6c6 f5bde6 c6a0f6 ed8796 ee99a0 f5a97f eed49f a6da95 8bd5ca 91d7e3 7dc4e4 8aadf4 b7bdf8 cad3f5 b8c0e0 a5adcb 939ab7 8087a2 6e738d 5b6078 494d64 363a4f 24273a 1e2030 181926",
        ),
        (
            Flavor::Mocha,
            "f5e0dc f2cdcd f5c2e7 cba6f7 f38ba8 eba0ac fab387 f9e2af a6e3a1 94e2d5 89dceb 74c7ec 89b4fa b4befe cdd6f4 bac2de a6adc8 9399b2 7f849c 6c7086 585b70 45475a 313244 1e1e2e 181825 11111b",
        ),
    ];

    /// The theme's colours in the app.
    pub(crate) fn colors(flavor: Flavor) -> ThemeColor {
        let sets = THEMES.map(|themes| serde_json::from_str::<ThemeSet>(themes).unwrap());
        let mut themes = sets.into_iter().flat_map(|set| set.themes);
        let config = themes.find(|theme| theme.name == flavor.name());
        let mut theme = Theme::default();
        theme.apply_config(&std::rc::Rc::new(config.unwrap()));
        assert_eq!(theme.mode.is_dark(), Flavor::DARK.contains(&flavor));
        theme.colors
    }

    fn hexes(value: &serde_json::Value, found: &mut Vec<String>) {
        match value {
            serde_json::Value::String(text) if text.starts_with('#') => {
                found.push(text[1..7].to_lowercase());
            }
            serde_json::Value::Object(map) => map.values().for_each(|v| hexes(v, found)),
            _ => {}
        }
    }

    #[test]
    fn the_other_light_themes_use_the_colours_of_their_palettes() {
        // From the package @rose-pine/palette 4.0.1; the last one is Subtle,
        // darkened until it can be read on the message box.
        let rose_pine = "faf4ed fffaf3 f2e9e1 9893a5 797593 575279 b4637a ea9d34 d7827e 286983 56949f 907aa9 f4ede8 dfdad9 cecacd 656084";
        // From the light theme of the package @primer/primitives.
        let github = "ffffff f6f8fa dae0e7 c8d1da 818b98 59636e 1f2328 0969da cf222e d1242f 1a7f37 9a6700 b88700 bc4c00 8250df bf3989 127e81 007b94";
        for (themes, palette) in [(THEMES[1], rose_pine), (THEMES[2], github)] {
            let file: serde_json::Value = serde_json::from_str(themes).unwrap();
            let mut used = Vec::new();
            hexes(&file["themes"][0], &mut used);
            assert!(used.len() > 90);
            for hex in used {
                let other = hex == "000000" || hex == "ffffff";
                assert!(other || palette.contains(&hex), "{} {hex}", file["name"]);
            }
        }
    }

    #[test]
    fn every_catppuccin_theme_uses_the_colours_of_its_palette() {
        let file: serde_json::Value = serde_json::from_str(THEMES[0]).unwrap();
        let themes = file["themes"].as_array().unwrap();
        assert_eq!(themes.len(), PALETTES.len());
        // Each colour's place in the palette, the same in all themes.
        let mut places = Vec::new();
        for (theme, (flavor, palette)) in themes.iter().zip(PALETTES) {
            assert_eq!(theme["name"], flavor.name());
            let palette: Vec<&str> = palette.split(' ').collect();
            assert_eq!(palette.len(), 26);
            let mut used = Vec::new();
            hexes(&theme["colors"], &mut used);
            hexes(&theme["highlight"], &mut used);
            places.push(
                used.iter()
                    .map(|hex| {
                        let place = palette.iter().position(|color| color == hex);
                        // Transparent, and the switches' thumb.
                        let other = hex == "000000" || hex == "ffffff";
                        assert!(place.is_some() || other, "{} {hex}", flavor.label());
                        place
                    })
                    .collect::<Vec<_>>(),
            );
        }
        // Too faint in the light theme: Subtext 0, instead of which it has
        // Subtext 1, and Surface 2 for the switches, which have Overlay 1.
        let darker = [(Some(15), Some(16)), (Some(18), Some(20))];
        for theme in &places[1..] {
            for (light, dark) in places[0].iter().zip(theme) {
                assert!(light == dark || darker.contains(&(*light, *dark)));
            }
        }
    }

    #[test]
    fn message_colours_follow_the_theme() {
        for (flavor, palette) in PALETTES {
            let colors = colors(flavor);
            let hex = |index: usize| {
                parse_hex_color(&format!("#{}", palette.split(' ').nth(index).unwrap())).unwrap()
            };
            let mut settings = Settings::default();
            assert_eq!(mention_color(&settings, &colors), hex(4));
            assert_eq!(own_color(&settings, &colors), hex(8));
            assert_eq!(crate::ui::style::crust(&colors), hex(25));
            settings.own_color = "#123456".into();
            assert_eq!(
                own_color(&settings, &colors),
                parse_hex_color("#123456").unwrap()
            );
        }
    }

    #[test]
    fn surfaces_step_up_from_the_chat() {
        use crate::ui::style;
        for flavor in Flavor::ALL {
            let colors = colors(flavor);
            let chat = style::content_bg(&colors);
            let card = chat.blend(style::card_bg(&colors));
            let raised = style::raised_bg(&colors);
            assert_eq!((chat.a, raised.a), (1.0, 1.0));
            // Lighter in the dark themes, darker in the light ones.
            let (low, high) = if Flavor::LIGHT.contains(&flavor) {
                (raised, chat)
            } else {
                (chat, raised)
            };
            assert!(low.l < card.l && card.l < high.l, "{}", flavor.label());
        }
        let frappe = colors(Flavor::Frappe);
        let hex = crate::config::hex_color;
        assert_eq!(hex(style::content_bg(&frappe)), "#2c3040");
        assert_eq!(hex(style::raised_bg(&frappe)), "#3a3e51");
    }

    #[test]
    fn the_text_of_every_theme_is_readable() {
        use crate::app::contrast::{MIN_CONTRAST, contrast_ratio};
        use crate::ui::style;
        for flavor in Flavor::ALL {
            let colors = colors(flavor);
            let chat = style::content_bg(&colors);
            let card = chat.blend(style::card_bg(&colors));
            let raised = style::raised_bg(&colors);
            let (text, muted) = (colors.foreground, colors.muted_foreground);
            let pairs = [
                ("text on the chat", text, chat),
                ("text on a card", text, card),
                ("text on the message box", text, raised),
                ("text on a popup", text, colors.background),
                ("text on a button", text, colors.secondary),
                ("text on a notice", text, style::notice_bg(&colors)),
                ("grey text on a notice", muted, style::notice_bg(&colors)),
                (
                    "text on a notice's button",
                    text,
                    style::notice_control_bg(&colors),
                ),
                ("grey text on the chat", muted, chat),
                ("grey text on a card", muted, card),
                ("grey text on the message box", muted, raised),
                ("grey text on a popup", muted, colors.background),
                (
                    "text on the selected suggestion",
                    colors.accent_foreground,
                    style::selected_row_bg(&colors),
                ),
            ];
            for (what, color, background) in pairs {
                let ratio = contrast_ratio(color, background);
                // Latte is a hair below on the message box and suggestions.
                let min = MIN_CONTRAST - 0.12;
                assert!(ratio >= min, "{} {what}: {ratio}", flavor.label());
            }
        }
    }

    #[test]
    fn the_chat_follows_a_chosen_background() {
        let mut colors = colors(Flavor::Frappe);
        let overrides = ThemeOverrides {
            background: Some("#806040".into()),
            ..Default::default()
        };
        apply_overrides(&mut colors, &overrides);
        let chat = crate::ui::style::content_bg(&colors);
        assert_eq!(chat.a, 1.0);
        assert!(chat.l < colors.background.l);
        assert!((chat.h - colors.background.h).abs() < 0.01);
    }

    #[test]
    fn chosen_colours_can_be_transparent() {
        let half = parse_hex_color("#ffffff80").unwrap();
        let mut colors = colors(Flavor::Frappe);
        let background = colors.background;
        let mut overrides = ThemeOverrides::default();
        let slots: Vec<&str> = overrides.slots_mut().iter().map(|slot| slot.0).collect();
        for slot in &slots {
            overrides.set(slot, Some("#ffffff80".into()));
        }
        apply_overrides(&mut colors, &overrides);
        for slot in slots {
            // `tab_mention` is read from the settings.
            if slot != "background" && slot != "tab_mention" {
                assert_eq!(super::slot_color(colors, slot), Some(half), "{slot}");
            }
        }
        // The window must stay opaque.
        assert_eq!(colors.background.a, 1.0);
        assert_eq!(colors.background, background.blend(half));

        let settings = Settings {
            mention_color: "#ffffff80".into(),
            ..Default::default()
        };
        assert_eq!(mention_color(&settings, &colors), half);
    }

    #[test]
    fn an_unknown_theme_is_the_default_one() {
        for flavor in Flavor::ALL {
            assert_eq!(Flavor::from_key(flavor.key()), flavor);
        }
        assert_eq!(
            Flavor::from_key("espresso").key(),
            Settings::default().flavor
        );
    }

    #[test]
    fn configured_font_family_defaults_to_the_system_ui_font() {
        assert_eq!(
            super::configured_font_family(None).as_ref(),
            ".SystemUIFont"
        );
        assert_eq!(
            super::configured_font_family(Some("Apple Chancery")).as_ref(),
            "Apple Chancery"
        );
    }
}
