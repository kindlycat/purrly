//! The emote panel's state: which items it lists and what picking one does.

use std::sync::Arc;

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::*;

use super::{App, OnCloseFn, OnPickFn};
use crate::config;
use crate::ui::emote_panel::PanelItem;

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
    pub(super) items: Vec<PanelItem>,
    /// The positions in `items` of those that match a search, and that search.
    /// Kept because the panel is drawn again for every animation step.
    matching: Option<(String, Vec<usize>)>,
    /// The (channel tab, its registry version, panel tab, emoji style, emoji
    /// tone) `items` was loaded for; re-loaded when any changes (or when
    /// the panel is reopened).
    pub(super) items_key: Option<EmoteItemsKey>,
    /// Scroll position of the emote panel's item grid.
    pub(super) scroll: gpui_kit::ScrollHandle,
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
    /// search filters it while rendering). Items carry the section they belong
    /// to: the emote source (7TV, FrankerFaceZ, BetterTTV, Twitch) or the name
    /// of the channel whose sub emotes they are; sections follow each other in
    /// that fixed order.
    fn load_emote_panel_items(
        &mut self,
        tab: crate::ui::emote_panel::EmoteTab,
        cx: &mut Context<Self>,
    ) -> Vec<PanelItem> {
        let third_party = |e: crate::emotes::Emote| (e.name, e.url);
        let twitch_url = |e: &Arc<crate::twitch::Emote>| {
            (
                e.name.clone(),
                crate::images::cache::animated_url(&e.images.url_2x).into_owned(),
            )
        };

        match tab {
            crate::ui::emote_panel::EmoteTab::Emoji => {
                let settings = crate::config::settings();
                let tone = settings.emoji_tone;
                let style = crate::emotes::emoji::Style::from_key(&settings.emoji_style);
                crate::emotes::emoji::all()
                    .iter()
                    .map(|e| crate::ui::emote_panel::emoji_item(e, tone, style))
                    .collect()
            }
            crate::ui::emote_panel::EmoteTab::Channel => {
                let Some(tab_entity) = self.tabs.get(self.active) else {
                    return Vec::new();
                };
                let broadcaster_id = {
                    let t = tab_entity.read(cx);
                    t.broadcaster_id
                        .clone()
                        .or_else(|| config::channel_id(&t.login))
                };
                let Some(id) = broadcaster_id else {
                    return Vec::new();
                };
                // Channel-scoped third-party sets: (FFZ, BTTV, 7TV).
                let (ffz, bttv, seven) = crate::chat::channel_emote_sets(&id);
                let mut items = Vec::new();
                use crate::emotes::EmoteSource;
                push_section(
                    &mut items,
                    "7TV",
                    EmoteSource::SevenTv,
                    None,
                    seven.into_iter().map(third_party),
                );
                push_section(
                    &mut items,
                    "FrankerFaceZ",
                    EmoteSource::Ffz,
                    None,
                    ffz.into_iter().map(third_party),
                );
                push_section(
                    &mut items,
                    "BetterTTV",
                    EmoteSource::Bttv,
                    None,
                    bttv.into_iter().map(third_party),
                );
                items
            }
            crate::ui::emote_panel::EmoteTab::Mine => {
                // The account's usable sub emotes across all channels
                // (`/chat/emotes/user`), grouped by the owning channel, the
                // active one first.
                let active_login = self
                    .tabs
                    .get(self.active)
                    .map(|t| t.read(cx).login.to_lowercase());
                let mut groups = self.my_sub_emote_groups();
                groups.sort_by_key(|(login, _)| {
                    (
                        Some(login.to_lowercase()) != active_login,
                        login.to_lowercase(),
                    )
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
            crate::ui::emote_panel::EmoteTab::Global => {
                let mut items = Vec::new();
                // Twitch's global emotes (from the shared account store).
                if let Some(account) = self.auth.account_emotes.borrow().as_deref() {
                    let global = account.global.clone();
                    push_section(
                        &mut items,
                        "Twitch",
                        crate::emotes::EmoteSource::Twitch,
                        Some(crate::twitch::TwitchEmoteScope::Global),
                        global.iter().map(twitch_url),
                    );
                }
                for (section, file, source) in [
                    (
                        "7TV",
                        "7tv_global.json",
                        crate::emotes::EmoteSource::SevenTv,
                    ),
                    (
                        "FrankerFaceZ",
                        "ffz_global.json",
                        crate::emotes::EmoteSource::Ffz,
                    ),
                    (
                        "BetterTTV",
                        "bttv_global.json",
                        crate::emotes::EmoteSource::Bttv,
                    ),
                ] {
                    push_section(
                        &mut items,
                        section,
                        source,
                        None,
                        crate::emotes::cached_set(file).into_iter().map(third_party),
                    );
                }
                items
            }
        }
    }

    /// Inserts an emote name or emoji into the message box at the cursor (as
    /// an emote token when it names a channel emote), then refocuses it.
    fn pick_emote(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        if text.is_empty() {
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
    let query_lower = query.trim().to_lowercase();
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
        // Load the list when the channel or panel tab changed (it reads the
        // cached emote sets from disk, so it is not done every frame); the
        // search filters it below.
        app.emote_picker.items = app.load_emote_panel_items(tab, cx);
        app.emote_picker.matching = None;
        app.emote_picker.items_key = Some(item_key);
    }
    if !matches!(&app.emote_picker.matching, Some((q, _)) if *q == query_lower) {
        let all = app.emote_picker.items.iter().enumerate();
        let matching = all
            .filter(|(_, item)| item.matches(&query_lower))
            .map(|(ix, _)| ix)
            .collect();
        app.emote_picker.matching = Some((query_lower, matching));
    }
    // By reference: the panel only needs the items' fields for the cells it
    // renders.
    let picker = &app.emote_picker;
    let matching = picker.matching.iter().flat_map(|(_, matching)| matching);
    let items: Vec<&PanelItem> = matching.map(|&ix| &picker.items[ix]).collect();
    let scroll = app.emote_picker.scroll.clone();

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
    let weak_pick = cx.weak_entity();
    let on_pick: OnPickFn = std::rc::Rc::new(move |text, window, cx| {
        if let Some(app) = weak_pick.upgrade() {
            app.update(cx, |this, cx| {
                this.pick_emote(text, window, cx);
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

    let weak_scroll = cx.weak_entity();
    let on_scroll: crate::ui::emote_panel::OnScrollFn = std::rc::Rc::new(move |_window, cx| {
        // A scroll of the item grid changes which cells are inside the
        // viewport (only those get their image decoded), so re-render.
        if let Some(app) = weak_scroll.upgrade() {
            app.update(cx, |_this, cx| cx.notify());
        }
    });

    let panel = crate::ui::emote_panel::render_panel(
        tab,
        &query,
        &items,
        &search,
        &scroll,
        &colors,
        &on_tab,
        &on_pick,
        &on_close,
        Some(&on_tone),
        &on_scroll,
        bounds,
        cx,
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
    use super::push_section;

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
