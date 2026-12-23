//! The app theme: Catppuccin Frappé from the bundled theme file, with the
//! user's colour overrides (Settings → Theme) applied on top.

use gpui_kit::component::theme::{Theme, ThemeColor, ThemeMode, ThemeRegistry};
use gpui_kit::*;

use crate::config;

/// Loads the bundled Catppuccin Frappé theme and applies the settings'
/// colour overrides on top of it. Called once at startup and again whenever
/// a theme colour or the font family changes.
pub fn apply(cx: &mut App) {
    // Load the bundled theme into the registry once: re-registering it
    // notifies the registry observers, which reload the active theme and
    // would discard the overrides applied here.
    static LOADED: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    LOADED.get_or_init(|| {
        let _ = ThemeRegistry::global_mut(cx)
            .load_themes_from_str(include_str!("../../themes/catppuccin.json"));
    });
    let frappe = ThemeRegistry::global(cx)
        .themes()
        .get("Catppuccin Frappé")
        .cloned();
    let settings = config::settings();
    let overrides = settings.theme.clone();
    // The font family setting is the app-wide UI family: the component Root
    // sets it on the window surface, so every element inherits it (chat,
    // message box, autocomplete, mentions, settings, tooltips).
    let font_family = configured_font_family(settings.font_family.as_deref());
    match frappe {
        Some(frappe) => {
            Theme::update(cx, |theme| {
                theme.apply_config(&frappe);
                apply_overrides(&mut theme.colors, &overrides);
                theme.font_family = font_family.clone();
            });
        }
        None => {
            Theme::change(ThemeMode::Dark, None, cx);
            Theme::update(cx, |theme| {
                apply_overrides(&mut theme.colors, &overrides);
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
    set!("background", background);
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
/// override when set, else the theme's `danger` colour (red by default).
pub fn tab_mention_color(colors: ThemeColor) -> Hsla {
    config::settings()
        .theme
        .tab_mention
        .as_deref()
        .and_then(config::parse_hex_color)
        .unwrap_or(colors.danger)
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

/// The bundled Catppuccin Frappé colour for a slot (ignoring overrides).
pub fn default_slot_color(cx: &App, slot: &str) -> Option<Hsla> {
    let frappe = ThemeRegistry::global(cx)
        .themes()
        .get("Catppuccin Frappé")
        .cloned()?;
    let mut theme = Theme::default();
    theme.apply_config(&frappe);
    if slot == "tab_mention" {
        // Bundled default is the theme's danger (red), ignoring overrides.
        return slot_color(theme.colors, "danger");
    }
    slot_color(theme.colors, slot)
}

#[cfg(test)]
mod tests {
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
