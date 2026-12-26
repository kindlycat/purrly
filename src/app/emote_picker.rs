//! The emote panel's state: which items it lists and what picking one does.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::*;

use super::{App, OnCloseFn, OnPickFn};
use crate::config;
use crate::ui::chatline::EmoteLayer;
use crate::ui::emote_image::Scrolling;
use crate::ui::emote_panel::{EmoteTab, GridLayout, PanelItem};

/// The emote panel.
#[derive(Default)]
pub(super) struct EmotePicker {
    /// Whether the emote panel popover (face icon in the message box) is open.
    pub(super) open: bool,
    /// The emote panel's selected tab.
    pub(super) tab: crate::ui::emote_panel::EmoteTab,
    /// The emote panel's search text field.
    pub(super) search: Option<Entity<InputState>>,
    /// The emote panel's full item list for the selected tab, loaded when the
    /// panel opens or the tab changes (searching filters it without touching
    /// disk).
    items: Vec<PanelItem>,
    /// The channel tab and panel tab `items` is for.
    items_for: Option<(EntityId, EmoteTab)>,
    /// Reads the emotes to list from disk; dropping it cancels that.
    items_task: Option<Task<()>>,
    /// The rows of `items` that match the search; `None` after `items` was
    /// loaded anew.
    layout: Option<GridLayout>,
    /// The view of the item grid.
    grid: Option<Entity<EmoteGrid>>,
    /// The (channel tab, its registry version, panel tab, emoji style, emoji
    /// tone) `items` was loaded for; re-loaded when any changes (or when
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

/// The speed, in pixels a second, from which emotes scrolling into view are
/// not downloaded, and only the openings of animations are decoded: they are
/// gone within that time.
const FAST_SCROLL: f32 = 500.0;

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
        let speed = self.track.speed();
        if self.settle.is_none() {
            Scrolling::No
        } else if speed <= FAST_SCROLL {
            Scrolling::Slow
        } else {
            Scrolling::Fast(time_in_view(speed))
        }
    }
}

/// The scroll positions of about the last [`Self::WINDOW`]. The speed is their
/// average, because the time between two redraws says little about it: images
/// that arrive cause some too, and a mouse wheel moves in jumps.
#[derive(Default)]
struct ScrollTrack {
    /// When each position was reached, the oldest first.
    moves: VecDeque<(Instant, f32)>,
}

impl ScrollTrack {
    const WINDOW: Duration = Duration::from_millis(100);

    /// Adds the position `y` at `now`, and tells whether that is a scroll.
    fn moved_to(&mut self, y: f32, now: Instant) -> bool {
        if self.moves.back().is_some_and(|&(_, last)| last == y) {
            return false;
        }
        self.moves.push_back((now, y));
        // A move after a pause is measured from before the pause.
        while self.moves.len() > 2 && now.duration_since(self.moves[0].0) > Self::WINDOW {
            self.moves.pop_front();
        }
        self.moves.len() > 1
    }

    /// The speed in pixels a second, in either direction.
    fn speed(&self) -> f32 {
        // No shorter than a frame of a fast display.
        const SHORTEST: f32 = 0.008;
        let (Some((start, _)), Some((end, _))) = (self.moves.front(), self.moves.back()) else {
            return 0.0;
        };
        let positions = self.moves.iter().map(|&(_, y)| y);
        let distance: f32 = positions
            .clone()
            .zip(positions.skip(1))
            .map(|(from, to)| (to - from).abs())
            .sum();
        distance / end.duration_since(*start).as_secs_f32().max(SHORTEST)
    }
}

/// About how long an emote stays in view while the grid scrolls at `speed`, with
/// some time to spare because a scroll slows down. It is not worth decoding more
/// of an animation, nor any of it if the emote only flies past.
fn time_in_view(speed: f32) -> Duration {
    const FLIES_PAST: f32 = 2000.0;
    const SPARE: f32 = 1.5;
    if speed > FLIES_PAST {
        return Duration::ZERO;
    }
    let time = SPARE * crate::ui::emote_panel::SCROLL_HEIGHT / speed.max(1.0);
    Duration::from_secs_f32(time).min(crate::images::decoded::OPENING)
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
/// registry version, the panel tab, and the emoji style and tone.
pub(super) type EmoteItemsKey = (
    Option<(EntityId, u64, crate::ui::emote_panel::EmoteTab)>,
    String,
    u8,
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

fn twitch_url(emote: &Arc<crate::twitch::Emote>) -> (String, String) {
    let url = crate::images::cache::animated_url(&emote.images.url_2x).into_owned();
    (emote.name.clone(), url)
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
        let emotes = crate::emotes::cached_set(file);
        let emotes = emotes.into_iter().map(|e| (e.name, e.url));
        push_section(&mut items, section, source, None, emotes);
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
    /// the emote panel's "My emotes" tab.
    fn my_sub_emote_groups(&self) -> Vec<(String, Vec<Arc<crate::twitch::Emote>>)> {
        let account = self.auth.account_emotes.borrow();
        let Some(account) = account.as_deref() else {
            return Vec::new();
        };
        crate::chat::my_sub_emote_groups(&account.mine, &account.mine_logins)
    }

    /// Loads the emote panel's full item list for `tab` (unfiltered; the
    /// search filters it while rendering), in the background if it has to be
    /// read from disk. Items carry the section they belong
    /// to: the emote source (7TV, FrankerFaceZ, BetterTTV, Twitch) or the name
    /// of the channel whose sub emotes they are; sections follow each other in
    /// that fixed order.
    fn load_emote_panel_items(&mut self, tab: EmoteTab, cx: &mut Context<Self>) {
        self.emote_picker.items_task = None;
        let Some(channel) = self.tabs.get(self.active).cloned() else {
            return;
        };
        let items_for = (channel.entity_id(), tab);
        let load: Box<dyn FnOnce() -> Vec<PanelItem> + Send> = match tab {
            EmoteTab::Emoji => {
                let settings = crate::config::settings();
                let tone = settings.emoji_tone;
                let style = crate::emotes::emoji::Style::from_key(&settings.emoji_style);
                let items = crate::emotes::emoji::all()
                    .iter()
                    .map(|e| crate::ui::emote_panel::emoji_item(e, tone, style))
                    .collect();
                return self.show_emote_panel_items(items_for, items, cx);
            }
            EmoteTab::Mine => {
                let login = channel.read(cx).login.to_lowercase();
                let items = my_items(self.my_sub_emote_groups(), &login);
                return self.show_emote_panel_items(items_for, items, cx);
            }
            EmoteTab::Channel => {
                let channel = channel.read(cx);
                let id = channel
                    .broadcaster_id
                    .clone()
                    .or_else(|| config::channel_id(&channel.login));
                let Some(id) = id else {
                    return self.show_emote_panel_items(items_for, Vec::new(), cx);
                };
                Box::new(move || channel_items(&id))
            }
            EmoteTab::Global => {
                // Twitch's are in the shared account store.
                let account = self.auth.account_emotes.borrow();
                let twitch = account.as_deref().map(|account| account.global.clone());
                Box::new(move || global_items(twitch.unwrap_or_default()))
            }
        };
        self.emote_picker.items_task = Some(cx.spawn(async move |this, cx| {
            let items = smol::unblock(load).await;
            let _ = this.update(cx, |this, cx| {
                this.show_emote_panel_items(items_for, items, cx);
                this.changed(cx);
            });
        }));
    }

    /// Lists `items` in the emote panel from now on.
    fn show_emote_panel_items(
        &mut self,
        items_for: (EntityId, EmoteTab),
        items: Vec<PanelItem>,
        cx: &mut Context<Self>,
    ) {
        let urls = items.iter().filter_map(|item| item.image.as_deref());
        crate::images::decoded::load_first_frames(urls, cx);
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
        let is_emote = self
            .tabs
            .get(self.active)
            .is_some_and(|tab| tab.read(cx).registry.contains(text));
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
    let key = channel.map(|(id, version)| (id, version, tab));
    // The emoji tab's items depend on the style and tone too, so refresh
    // them when those settings change (checked on every render).
    let item_key = (
        key,
        emoji_style.clone(),
        emoji_tone,
        crate::emotes::emoji::version(),
    );
    if created || app.emote_picker.items_key.as_ref() != Some(&item_key) {
        // Load the list when the channel or panel tab changed; the
        // search filters it below.
        app.load_emote_panel_items(tab, cx);
        app.emote_picker.items_key = Some(item_key);
    }
    let picker = &mut app.emote_picker;
    let query = query.trim().to_lowercase();
    let redraw = if picker.items_for == channel.map(|(id, _)| (id, tab)) {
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
    use super::{FAST_SCROLL, ScrollTrack, push_section, time_in_view};
    use std::time::{Duration, Instant};

    #[test]
    fn the_scroll_speed_is_an_average() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut track = ScrollTrack::default();
        assert!(!track.moved_to(0.0, at(0)));
        assert_eq!(track.speed(), 0.0);
        // One notch of a mouse wheel after a pause.
        assert!(track.moved_to(-100.0, at(1000)));
        assert_eq!(track.speed(), 100.0);

        // 1000 pixels a second, but every other redraw comes late.
        let mut y = -100.0;
        for i in 1..=20 {
            y -= 16.0;
            assert!(track.moved_to(y, at(1000 + i * 16 + i % 2 * 10)));
            assert!(!track.moved_to(y, at(1000 + i * 16 + i % 2 * 10 + 3)));
            if i > 6 {
                assert!(
                    (850.0..1150.0).contains(&track.speed()),
                    "{}",
                    track.speed()
                );
            }
        }
        // Back up, as fast.
        assert!(track.moved_to(y + 16.0, at(1336)));
        assert!((850.0..1150.0).contains(&track.speed()));

        let mut track = ScrollTrack::default();
        track.moved_to(0.0, start);
        track.moved_to(5.0, start);
        assert!(track.speed().is_finite());
    }

    #[test]
    fn less_is_decoded_the_faster_it_scrolls() {
        assert_eq!(time_in_view(FAST_SCROLL), crate::images::decoded::OPENING);
        assert!(time_in_view(1500.0) < Duration::from_millis(400));
        assert_eq!(time_in_view(3000.0), Duration::ZERO);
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
}
