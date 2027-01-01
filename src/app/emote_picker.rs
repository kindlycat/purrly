//! The emote panel's state: which items it lists and what picking one does.

use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::*;

use super::{App, OnCloseFn, OnPickFn};
use crate::chat::ChatTab;
use crate::config;
use crate::ui::chatline::EmoteLayer;
use crate::ui::emote_panel::{EmoteTab, GridLayout, PanelItem};
use crate::ui::emote_tip::EmoteTip;
use crate::ui::scrolling::{ScrollTrack, Scrolling};

/// The emote panel.
#[derive(Default)]
pub(super) struct EmotePicker {
    /// Whether the emote panel popover (face icon in the message box) is open.
    pub(super) open: bool,
    /// The emote panel's selected tab.
    pub(super) tab: crate::ui::emote_panel::EmoteTab,
    /// The emote panel's search text field.
    pub(super) search: Option<Entity<InputState>>,
    /// The emote panel's full item list: of the selected tab, or of all of them
    /// for a search. Loaded when that changes; typing on filters it without
    /// touching disk.
    items: Vec<PanelItem>,
    /// The channel tab and panel tab `items` is for; no panel tab for all.
    items_for: Option<(EntityId, Option<EmoteTab>)>,
    /// Reads the emotes to list from disk; dropping it cancels that.
    items_task: Option<Task<()>>,
    /// The rows of `items` that match the search; `None` after `items` was
    /// loaded anew.
    layout: Option<GridLayout>,
    /// The view of the item grid.
    grid: Option<Entity<EmoteGrid>>,
    /// The (channel tab, its registry version, listed panel tab, emoji style, emoji
    /// tone, recent emotes version) `items` was loaded for; re-loaded when any changes (or when
    /// the panel is reopened).
    pub(super) items_key: Option<EmoteItemsKey>,
    /// Scroll position of the emote panel's item grid.
    pub(super) scroll: gpui_kit::ScrollHandle,
}

/// The emote panel's item grid, a cached view: an animation step draws only the
/// emotes again, which a layer above the grid paints (see [`EmoteLayer`]).
pub struct EmoteGrid {
    app: WeakEntity<App>,
    /// The tab it was last drawn with.
    tab: Option<EmoteTab>,
    /// The latest scroll positions of that tab.
    track: ScrollTrack,
    /// Draws the grid again when a scroll has ended.
    settle: Option<Task<()>>,
}

/// How long the grid has to rest until everything in view is loaded.
const SCROLL_SETTLE: Duration = Duration::from_millis(100);

impl EmoteGrid {
    /// How the grid is scrolling. Call once each time it is drawn.
    fn scrolling(&mut self, tab: EmoteTab, y: f32, cx: &mut Context<Self>) -> Scrolling {
        if self.tab.replace(tab) != Some(tab) {
            self.track = ScrollTrack::default();
        }
        if self.track.moved_to(y, Instant::now()) {
            self.settle = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(SCROLL_SETTLE).await;
                let _ = this.update(cx, |this, cx| {
                    this.settle = None;
                    cx.notify();
                });
            }));
        }
        // It may be drawn for another reason while it scrolls, without having
        // moved since.
        if self.settle.is_none() {
            Scrolling::No
        } else {
            Scrolling::at_speed(self.track.speed(), crate::ui::emote_panel::SCROLL_HEIGHT)
        }
    }
}

thread_local! {
    /// The grid's view, for downloads to notify.
    static GRID_VIEW: std::cell::Cell<Option<EntityId>> = const { std::cell::Cell::new(None) };
}

/// Notifies the emote panel's grid (if any) so it shows a newly downloaded
/// image.
pub fn notify_grid_view(cx: &mut gpui_kit::App) {
    if let Some(view) = GRID_VIEW.with(|v| v.get()) {
        cx.notify(view);
    }
}

impl Render for EmoteGrid {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The cells drawn in this pass register their animated emotes again.
        crate::ui::chatline::begin_emote_pass(EmoteLayer::Panel);
        crate::images::decoded::begin_panel_pass(cx);
        let Some(app) = self.app.upgrade() else {
            return div().into_any_element();
        };
        let weak = self.app.clone();
        let on_pick: OnPickFn = std::rc::Rc::new(move |text, window, cx| {
            if let Some(app) = weak.upgrade() {
                app.update(cx, |this, cx| {
                    this.pick_emote(text, window, cx);
                });
            }
        });
        let picker = &app.read(cx).emote_picker;
        let tab = picker.tab;
        // A scroll at the end of the list goes past it until the grid is laid
        // out. It must not count as one, or the emotes would not play.
        let end = -picker.scroll.max_offset().y.as_f32();
        let y = picker.scroll.offset().y.as_f32().max(end).min(0.0);
        let scrolling = self.scrolling(tab, y, cx);
        app.update(cx, |app, cx| {
            let picker = &app.emote_picker;
            let Some(layout) = &picker.layout else {
                return div().into_any_element();
            };
            crate::ui::emote_panel::render_grid(
                picker.tab,
                &picker.items,
                layout,
                &picker.scroll,
                scrolling,
                &on_pick,
                window,
                cx,
            )
        })
    }
}

/// Key the emote panel's item list is cached under: the channel tab and its
/// registry version, the listed panel tab (`None` for all), the emoji style and tone, and the version of
/// the recent emotes.
pub(super) type EmoteItemsKey = (
    Option<(EntityId, u64, Option<EmoteTab>)>,
    String,
    u8,
    u64,
    u64,
);

/// One section of the panel: its emotes sorted by name, each name once. Names
/// that differ only in letter case are different emotes. `scope` is the Twitch
/// emote set for Twitch sections (global or a channel), `None` for the
/// third-party sources.
fn push_section(
    items: &mut Vec<PanelItem>,
    section: &str,
    source: crate::emotes::EmoteSource,
    scope: Option<crate::twitch::TwitchEmoteScope>,
    emotes: impl IntoIterator<Item = (String, String)>,
) {
    let mut list: Vec<(String, String)> = emotes.into_iter().collect();
    list.sort_by_cached_key(|(name, _)| (name.to_lowercase(), name.clone()));
    list.dedup_by(|later, first| later.0 == first.0);
    for (name, url) in list {
        items.push(PanelItem {
            tooltip: Some(crate::ui::emote_tip::EmoteTip::emote_scoped(
                name.clone(),
                source,
                scope.clone(),
                &url,
            )),
            search: name.to_lowercase(),
            name: name.clone(),
            image: Some(url),
            text: name,
            section: section.to_string(),
        });
    }
}

/// The emotes of a global third-party `set`, without its effects.
fn push_emotes(
    items: &mut Vec<PanelItem>,
    section: &str,
    source: crate::emotes::EmoteSource,
    set: Vec<crate::emotes::Emote>,
) {
    let emotes = set.into_iter().filter(|e| e.effect.is_none());
    push_section(
        items,
        section,
        source,
        None,
        emotes.map(|e| (e.name, e.url)),
    );
}

/// The effects of a global third-party `set`, with tooltips that show what they
/// do: those for subscribers of FrankerFaceZ only if `subscriber`.
fn push_effects(
    items: &mut Vec<PanelItem>,
    section: &str,
    source: crate::emotes::EmoteSource,
    set: Vec<crate::emotes::Emote>,
    subscriber: bool,
) {
    let start = items.len();
    let effects: std::collections::HashMap<_, _> = set
        .iter()
        .filter_map(|e| Some((e.name.clone(), e.effect?)))
        .filter(|(_, effect)| subscriber || !effect.paid)
        .collect();
    let codes = set.into_iter().filter(|e| effects.contains_key(&e.name));
    push_section(items, section, source, None, codes.map(|e| (e.name, e.url)));
    for item in &mut items[start..] {
        let effect = effects.get(&item.name).copied();
        item.tooltip = item.tooltip.take().map(|tip| tip.with_effect(effect));
    }
}

fn twitch_url(emote: &Arc<crate::twitch::Emote>) -> (String, String) {
    let url = crate::images::cache::animated_url(&emote.images.url_2x).into_owned();
    (emote.name.clone(), url)
}

/// The items of one panel tab, or how to read them.
enum Listing {
    Ready(Vec<PanelItem>),
    /// Reads them from disk, away from the UI thread.
    Read(Box<dyn FnOnce() -> Vec<PanelItem> + Send>),
}

impl Listing {
    fn read(self) -> Vec<PanelItem> {
        match self {
            Listing::Ready(items) => items,
            Listing::Read(read) => read(),
        }
    }
}

/// The tabs a search looks in. The recent emotes are all in one of these too.
const SEARCHED: [EmoteTab; 5] = [
    EmoteTab::Channel,
    EmoteTab::Mine,
    EmoteTab::Global,
    EmoteTab::Effects,
    EmoteTab::Emoji,
];

/// The items of `tab` as a search lists them: their headings name the tab.
fn found_in(tab: EmoteTab, mut items: Vec<PanelItem>) -> Vec<PanelItem> {
    for item in &mut items {
        item.section = match item.section.as_str() {
            "" => tab.label().to_string(),
            section => format!("{} · {section}", tab.label()),
        };
    }
    items
}

/// The emotes of `names` that the channel still has, in that order.
fn recent_items(names: Vec<String>, registry: &crate::twitch::EmoteRegistry) -> Vec<PanelItem> {
    let known = names.into_iter().filter_map(|name| {
        let known = registry.get(&name)?;
        let url = known.url().into_owned();
        Some(PanelItem {
            tooltip: Some(EmoteTip::emote_scoped(
                name.clone(),
                known.source,
                known.scope.clone(),
                &url,
            )),
            search: name.to_lowercase(),
            text: name.clone(),
            name,
            image: Some(url),
            section: String::new(),
        })
    });
    known.collect()
}

/// The third-party emotes of the channel with this id. Reads them from disk.
fn channel_items(broadcaster_id: &str) -> Vec<PanelItem> {
    use crate::emotes::EmoteSource;
    let (ffz, bttv, seven) = crate::chat::channel_emote_sets(broadcaster_id);
    let mut items = Vec::new();
    for (section, source, emotes) in [
        ("7TV", EmoteSource::SevenTv, seven),
        ("FrankerFaceZ", EmoteSource::Ffz, ffz),
        ("BetterTTV", EmoteSource::Bttv, bttv),
    ] {
        let emotes = emotes.into_iter().map(|e| (e.name, e.url));
        push_section(&mut items, section, source, None, emotes);
    }
    items
}

/// The emotes that work in every channel: Twitch's own and the third-party
/// ones, which are read from disk.
fn global_items(twitch: Vec<Arc<crate::twitch::Emote>>) -> Vec<PanelItem> {
    use crate::emotes::EmoteSource;
    let mut items = Vec::new();
    push_section(
        &mut items,
        "Twitch",
        EmoteSource::Twitch,
        Some(crate::twitch::TwitchEmoteScope::Global),
        twitch.iter().map(twitch_url),
    );
    for (section, file, source) in [
        ("7TV", "7tv_global.json", EmoteSource::SevenTv),
        ("FrankerFaceZ", "ffz_global.json", EmoteSource::Ffz),
        ("BetterTTV", "bttv_global.json", EmoteSource::Bttv),
    ] {
        push_emotes(&mut items, section, source, crate::emotes::cached_set(file));
    }
    items
}

/// The effects that the account `user_id` can use. Reads them from disk.
fn effect_items(user_id: Option<&str>) -> Vec<PanelItem> {
    use crate::emotes::EmoteSource;
    let subscriber = user_id
        .and_then(|id| id.parse().ok())
        .is_some_and(|id| crate::emotes::ffz::subscribers().contains(&id));
    let mut items = Vec::new();
    for (section, file, source) in [
        ("FrankerFaceZ", "ffz_global.json", EmoteSource::Ffz),
        ("BetterTTV", "bttv_global.json", EmoteSource::Bttv),
    ] {
        let set = crate::emotes::cached_set(file);
        push_effects(&mut items, section, source, set, subscriber);
    }
    items
}

/// The account's usable sub emotes across all channels (`/chat/emotes/user`),
/// grouped by the owning channel, the one of `active_login` first.
fn my_items(
    mut groups: Vec<(String, Vec<Arc<crate::twitch::Emote>>)>,
    active_login: &str,
) -> Vec<PanelItem> {
    groups.sort_by_cached_key(|(login, _)| {
        let login = login.to_lowercase();
        (login != active_login, login)
    });
    let mut items = Vec::new();
    for (login, emotes) in groups {
        push_section(
            &mut items,
            &login,
            crate::emotes::EmoteSource::Twitch,
            Some(crate::twitch::TwitchEmoteScope::Channel(login.clone())),
            emotes.iter().map(twitch_url),
        );
    }
    items
}

impl App {
    /// The account's usable Twitch sub emotes, grouped by the login of the
    /// channel that owns them, from the shared account emote store. Used by
    /// the emote panel's "My" tab.
    fn my_sub_emote_groups(&self) -> Vec<(String, Vec<Arc<crate::twitch::Emote>>)> {
        let account = self.auth.account_emotes.borrow();
        let Some(account) = account.as_deref() else {
            return Vec::new();
        };
        crate::chat::my_sub_emote_groups(&account.mine, &account.mine_logins)
    }

    /// A random emote of the active channel, for the tooltip of an effect to show
    /// it on; one that can be shown at once, if there is any.
    pub(super) fn random_emote(&self, cx: &gpui_kit::App) -> Option<EmoteTip> {
        let registry = &self.tabs.get(self.active)?.read(cx).registry;
        let emotes: Vec<_> = registry
            .emotes()
            .filter(|known| !known.zero_width && !known.emote.images.url_2x.is_empty())
            .collect();
        let cached = emotes.iter().copied();
        let cached: Vec<_> = cached
            .filter(|known| crate::images::cache::is_cached(&known.url()))
            .collect();
        let emotes = if cached.is_empty() { emotes } else { cached };
        let mut random = [0; 8];
        // Any emote will do, so the first one would too.
        let _ = getrandom::fill(&mut random);
        let count = emotes.len() as u64;
        let start = u64::from_le_bytes(random).checked_rem(count)? as usize;
        // The tooltip shows it up to four times side by side, so a wide one is
        // passed over if there is another near it.
        let mut near = emotes[start..].iter().chain(&emotes[..start]).take(10);
        let narrow = near.find(|known| known.dims().is_none_or(|(w, h)| w <= 2 * h));
        let known = narrow.unwrap_or(&emotes[start]);
        Some(EmoteTip::sample(
            &known.emote.name,
            known.source,
            &known.url(),
        ))
    }

    /// Loads the emote panel's full item list for `tab`, or for all tabs
    /// without one (unfiltered; the search filters it while rendering), in the
    /// background if it has to be read from disk. Items carry the section they
    /// belong to: the emote source (7TV, FrankerFaceZ, BetterTTV, Twitch) or
    /// the name of the channel whose sub emotes they are; sections follow each
    /// other in that fixed order.
    fn load_emote_panel_items(&mut self, tab: Option<EmoteTab>, cx: &mut Context<Self>) {
        self.emote_picker.items_task = None;
        let Some(channel) = self.tabs.get(self.active).cloned() else {
            return;
        };
        let items_for = (channel.entity_id(), tab);
        let listing = match tab {
            Some(tab) => self.listing(tab, &channel, cx),
            None => {
                let listings = SEARCHED.map(|tab| (tab, self.listing(tab, &channel, cx)));
                Listing::Read(Box::new(move || {
                    let found = listings.into_iter();
                    found
                        .flat_map(|(tab, listing)| found_in(tab, listing.read()))
                        .collect()
                }))
            }
        };
        let load = match listing {
            Listing::Ready(items) => return self.show_emote_panel_items(items_for, items, cx),
            Listing::Read(load) => load,
        };
        self.emote_picker.items_task = Some(cx.spawn(async move |this, cx| {
            let items = smol::unblock(load).await;
            let _ = this.update(cx, |this, cx| {
                this.show_emote_panel_items(items_for, items, cx);
                this.changed(cx);
            });
        }));
    }

    /// The items of the panel tab `tab` in the channel tab `channel`.
    fn listing(&self, tab: EmoteTab, channel: &Entity<ChatTab>, cx: &gpui_kit::App) -> Listing {
        let channel = channel.read(cx);
        match tab {
            EmoteTab::Recent => {
                let names = config::recent_emotes(&channel.login);
                Listing::Ready(recent_items(names, &channel.registry))
            }
            EmoteTab::Emoji => {
                let settings = crate::config::settings();
                let tone = settings.emoji_tone;
                let style = crate::emotes::emoji::Style::from_key(&settings.emoji_style);
                let items = crate::emotes::emoji::all()
                    .iter()
                    .map(|e| crate::ui::emote_panel::emoji_item(e, tone, style))
                    .collect();
                Listing::Ready(items)
            }
            EmoteTab::Mine => {
                let login = channel.login.to_lowercase();
                Listing::Ready(my_items(self.my_sub_emote_groups(), &login))
            }
            EmoteTab::Channel => {
                let id = channel
                    .broadcaster_id
                    .clone()
                    .or_else(|| config::channel_id(&channel.login));
                match id {
                    Some(id) => Listing::Read(Box::new(move || channel_items(&id))),
                    None => Listing::Ready(Vec::new()),
                }
            }
            EmoteTab::Global => {
                // Twitch's are in the shared account store.
                let account = self.auth.account_emotes.borrow();
                let twitch = account.as_deref().map(|account| account.global.clone());
                Listing::Read(Box::new(move || global_items(twitch.unwrap_or_default())))
            }
            EmoteTab::Effects => {
                let user_id = self.config.user_id.clone();
                Listing::Read(Box::new(move || effect_items(user_id.as_deref())))
            }
        }
    }

    /// Lists `items` in the emote panel from now on.
    fn show_emote_panel_items(
        &mut self,
        items_for: (EntityId, Option<EmoteTab>),
        items: Vec<PanelItem>,
        cx: &mut Context<Self>,
    ) {
        let urls = items.iter().filter_map(|item| item.image.as_deref());
        // A search looks in everything there is.
        let all = items_for.1.is_some();
        crate::images::decoded::load_first_frames(urls, all, cx);
        self.emote_picker.items = items;
        self.emote_picker.items_for = Some(items_for);
        self.emote_picker.layout = None;
    }

    /// Inserts an emote name or emoji into the message box at the cursor (as
    /// an emote token when it names a channel emote), then refocuses it.
    fn pick_emote(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        if text.is_empty() || !self.can_write(cx) {
            return;
        }
        let is_emote = self.tabs.get(self.active).is_some_and(|tab| {
            let user_id = self.config.user_id.as_deref();
            tab.read(cx).registry.get_for(text, user_id).is_some()
        });
        let needs_leading_space = is_emote && !text.starts_with(':') && {
            let input = self.message_input.read(cx);
            let sel = input.selected_range();
            let before = &input.value().to_string()[..sel.start.min(input.value().len())];
            !before.is_empty() && !before.ends_with(char::is_whitespace)
        };
        if is_emote {
            let insert = if needs_leading_space {
                format!(" {text}")
            } else {
                text.to_string()
            };
            self.message_input
                .update(cx, |input, cx| input.replace(insert.clone(), window, cx));
            let input = self.message_input.clone();
            self.tokenize_emotes(&input, window, cx);
        } else {
            self.message_input
                .update(cx, |input, cx| input.replace(text.to_string(), window, cx));
            // A picked emoji glyph becomes an emoji token (drawn as its
            // image), like one typed or completed.
            if !crate::emotes::emoji::find_raw(text).is_empty() {
                let input = self.message_input.clone();
                self.tokenize_emotes(&input, window, cx);
            }
        }
        self.focus_message_input(window, cx);
        self.changed(cx);
    }
}

/// The emote panel: the face icon in the message box opens a searchable grid
/// of the channel's emotes, the user's/global emotes and emoji. Drawn as a
/// deferred layer above the emote overlay (like the autocomplete popup),
/// anchored above the message box.
pub(super) fn render_emote_panel_overlay(
    app: &mut App,
    window: &mut Window,
    colors: gpui_kit::component::theme::ThemeColor,
    cx: &mut Context<App>,
) -> Option<AnyElement> {
    if !app.emote_picker.open {
        // Dropping the key makes the next open reload the list.
        app.emote_picker.items_key = None;
        app.emote_picker.items_task = None;
        return None;
    }
    let bounds = app.input_bounds.get();
    let mut created = false;
    if app.emote_picker.search.is_none() {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Search emotes…"));
        cx.subscribe(&input, |this, _, ev: &InputEvent, cx| {
            if let InputEvent::Change = ev {
                // The results start at the top.
                this.emote_picker.scroll = gpui_kit::ScrollHandle::new();
                // The app is being updated here (`this` is already borrowed),
                // so notify it directly instead of going through `update`.
                this.changed(cx);
            }
        })
        .detach();
        app.emote_picker.search = Some(input);
        created = true;
    }
    if created && let Some(search) = app.emote_picker.search.clone() {
        // Focus the search field as soon as the panel first opens.
        search.update(cx, |input, cx| input.focus(window, cx));
    }
    let search = app.emote_picker.search.clone().unwrap();
    let query = search.read(cx).value().to_string();
    let tab = app.emote_picker.tab;
    let settings = crate::config::settings();
    let emoji_style = settings.emoji_style.clone();
    let emoji_tone = settings.emoji_tone;
    let channel = app
        .tabs
        .get(app.active)
        .map(|t| (t.entity_id(), t.read(cx).registry_version));
    let query = query.trim().to_lowercase();
    // A search looks in all tabs.
    let listed = query.is_empty().then_some(tab);
    let key = channel.map(|(id, version)| (id, version, listed));
    // The emoji tab's items depend on the style and tone too, so refresh
    // them when those settings change (checked on every render).
    let item_key = (
        key,
        emoji_style.clone(),
        emoji_tone,
        crate::emotes::emoji::version(),
        config::recent_emotes_version(),
    );
    if created || app.emote_picker.items_key.as_ref() != Some(&item_key) {
        // Load the list when the channel or listed tab changed; the
        // search filters it below.
        app.load_emote_panel_items(listed, cx);
        app.emote_picker.items_key = Some(item_key);
    }
    let picker = &mut app.emote_picker;
    let redraw = if picker.items_for == channel.map(|(id, _)| (id, listed)) {
        GridLayout::update(&mut picker.layout, &picker.items, &query, &picker.scroll)
    } else {
        // Empty until the emotes are read, rather than showing another tab's.
        picker.layout.take().is_some()
    };
    let grid = picker.grid.get_or_insert_with(|| {
        let app = cx.weak_entity();
        let grid = cx.new(|cx| {
            crate::ui::theme::register_view(cx);
            EmoteGrid {
                app,
                tab: None,
                track: ScrollTrack::default(),
                settle: None,
            }
        });
        GRID_VIEW.with(|v| v.set(Some(grid.entity_id())));
        grid
    });
    let grid = grid.clone();

    let weak_close = cx.weak_entity();
    let on_close: OnCloseFn = std::rc::Rc::new(move |window, cx| {
        if let Some(app) = weak_close.upgrade() {
            app.update(cx, |this, cx| {
                this.close_emote_panel(window, cx);
            });
        }
    });
    let weak_tab = cx.weak_entity();
    let on_tab: crate::ui::emote_panel::OnTabFn = std::rc::Rc::new(move |t, window, cx| {
        if let Some(app) = weak_tab.upgrade() {
            app.update(cx, |this, cx| {
                this.emote_picker.tab = t;
                this.emote_picker.items_key = None;
                this.emote_picker.scroll = gpui_kit::ScrollHandle::new();
                if let Some(search) = this.emote_picker.search.clone() {
                    search.update(cx, |input, cx| {
                        input.set_value(String::new(), window, cx);
                    });
                }
                this.changed(cx);
            });
        }
    });
    let weak_tone = cx.weak_entity();
    let on_tone: crate::ui::emote_panel::OnToneFn = std::rc::Rc::new(move |tone, _window, cx| {
        if let Some(app) = weak_tone.upgrade() {
            app.update(cx, |this, cx| {
                crate::config::update_settings(|s| s.emoji_tone = tone);
                this.emote_picker.items_key = None;
                this.changed(cx);
            });
        }
    });

    let panel = crate::ui::emote_panel::render_panel(
        tab,
        listed.is_none(),
        &search,
        grid.into(),
        redraw,
        &colors,
        &on_tab,
        &on_close,
        &on_tone,
        bounds,
    );
    Some(
        deferred(
            gpui_kit::base::Positioner::side(bounds)
                .placement(gpui_kit::base::Placement::Top)
                .align(gpui_kit::base::Align::End)
                .offset(px(6.))
                .child(panel),
        )
        .with_priority(gpui_kit::base::POPUP_PRIORITY)
        .into_any_element(),
    )
}

impl App {
    /// Opens the emote panel with its search field focused, or closes it. It is
    /// not opened while no message can be written.
    pub(super) fn toggle_emote_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.emote_picker.open {
            self.close_emote_panel(window, cx);
        } else if self.can_write(cx) {
            self.emote_picker.open = true;
            // A new one is focused when the panel is first drawn.
            if let Some(search) = self.emote_picker.search.clone() {
                search.update(cx, |input, cx| input.focus(window, cx));
            }
            self.changed(cx);
        }
    }

    /// Closes the emote panel and dismisses its hover tooltip (the panel is
    /// gone, so no mouse move would report the pointer leaving the cell).
    pub(super) fn close_emote_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.emote_picker.open = false;
        self.focus_message_input(window, cx);
        self.changed(cx);
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui's glob brings its own `#[test]` along.
    use super::push_section;

    #[test]
    fn search_headings_name_the_tab() {
        use crate::ui::emote_panel::EmoteTab;
        let mut items = Vec::new();
        push_section(
            &mut items,
            "7TV",
            crate::emotes::EmoteSource::SevenTv,
            None,
            [("Pog".to_string(), String::new())],
        );
        let found = super::found_in(EmoteTab::Global, items.clone());
        assert_eq!(found[0].section, "Global · 7TV");
        items[0].section.clear();
        assert_eq!(super::found_in(EmoteTab::Emoji, items)[0].section, "Emoji");
    }

    #[test]
    fn emotes_that_differ_in_letter_case_are_all_listed() {
        let emotes = ["pog", "Zed", "POG", "Pog", "abc", "pog"];
        let mut items = Vec::new();
        push_section(
            &mut items,
            "7TV",
            crate::emotes::EmoteSource::SevenTv,
            None,
            emotes.map(|name| (name.to_string(), String::new())),
        );
        let names: Vec<_> = items.iter().map(|item| item.name.as_str()).collect();
        assert_eq!(names, ["abc", "POG", "Pog", "pog", "Zed"]);
        // A search finds them in any case.
        let found = items.iter().filter(|item| item.matches("pog")).count();
        assert_eq!(found, 3);
    }

    #[test]
    fn effects_are_listed_apart_from_emotes() {
        use crate::emotes::{Emote, EmoteSource, effects};
        let emote = |name: &str, paid: Option<bool>| Emote {
            id: name.into(),
            name: name.into(),
            url: String::new(),
            width: 0,
            height: 0,
            zero_width: false,
            source: None,
            effect: paid.map(|paid| effects::EffectCode {
                effects: effects::Effects::SPIN,
                before: false,
                paid,
            }),
        };
        let set = || {
            vec![
                emote("ffzX", Some(false)),
                emote("ffzSpin", Some(true)),
                emote("ZrehplaR", None),
            ]
        };
        let names = |items: &[super::PanelItem]| -> Vec<String> {
            items.iter().map(|item| item.name.clone()).collect()
        };
        let mut items = Vec::new();
        super::push_emotes(&mut items, "FrankerFaceZ", EmoteSource::Ffz, set());
        assert_eq!(names(&items), ["ZrehplaR"]);
        for (subscriber, expected) in [(true, vec!["ffzSpin", "ffzX"]), (false, vec!["ffzX"])] {
            let mut items = Vec::new();
            super::push_effects(
                &mut items,
                "FrankerFaceZ",
                EmoteSource::Ffz,
                set(),
                subscriber,
            );
            assert_eq!(names(&items), expected);
            let has_effect =
                |item: &super::PanelItem| item.tooltip.as_ref().is_some_and(|t| t.effect.is_some());
            assert!(items.iter().all(has_effect));
        }
    }
}
