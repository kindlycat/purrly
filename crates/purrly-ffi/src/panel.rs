//! What the emote panel lists.

use std::collections::HashSet;
use std::sync::Arc;

use purrly_core::chat::emote_sets::{AccountEmotes, channel_emote_sets, my_sub_emote_groups};
use purrly_core::emotes::{Emote, cached_set, emoji, ffz};
use purrly_core::images::files::animated_url;
use purrly_core::options;
use purrly_core::twitch::{self, EmoteRegistry};

use crate::recent;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum EmoteTab {
    /// The emotes last sent in the channel, latest first.
    Recent,
    /// The third-party emotes of the channel.
    Channel,
    /// Those of the channels that the user is subscribed to.
    Mine,
    /// Those that work in every channel.
    Global,
    /// The codes that change the emote next to them.
    Effects,
    Emoji,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct EmoteGroup {
    pub tab: EmoteTab,
    /// Where they are from: a service, a channel, or a category of emoji. Empty
    /// for the recent ones.
    pub title: String,
    pub emotes: Vec<PanelEmote>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct PanelEmote {
    /// To be written.
    pub text: String,
    /// What a search looks in, in lowercase.
    pub search: String,
    /// `None` for emoji. See `Client.image`.
    pub image: Option<String>,
}

/// Whose panel it is.
pub struct PanelFor {
    pub login: String,
    pub broadcaster_id: Option<String>,
    pub user_id: Option<String>,
    pub account: Option<Arc<AccountEmotes>>,
    pub registry: Arc<EmoteRegistry>,
}

/// All groups with something in them. Reads files.
pub fn emote_groups(of: &PanelFor) -> Vec<EmoteGroup> {
    let mut groups = Vec::new();
    let mut add = |tab, title: &str, emotes: Vec<PanelEmote>| {
        if !emotes.is_empty() {
            let title = title.to_string();
            groups.push(EmoteGroup { tab, title, emotes });
        }
    };

    // Only those that the channel still has.
    let names = recent::get(&of.login);
    let known = names.iter().filter_map(|name| {
        let url = of.registry.get(name)?.url().into_owned();
        Some(panel_emote(name, url))
    });
    add(EmoteTab::Recent, "", known.collect());

    if let Some(id) = &of.broadcaster_id {
        let (ffz, bttv, seven) = channel_emote_sets(id);
        for (title, set) in [("7TV", seven), ("FrankerFaceZ", ffz), ("BetterTTV", bttv)] {
            add(EmoteTab::Channel, title, sorted(set.iter().map(third)));
        }
    }

    if let Some(account) = &of.account {
        let mut mine = my_sub_emote_groups(&account.mine, &account.mine_logins);
        // The channel itself first; the others are in order.
        mine.sort_by_key(|(login, _)| !login.eq_ignore_ascii_case(&of.login));
        for (login, emotes) in mine {
            add(EmoteTab::Mine, &login, sorted(emotes.iter().map(own)));
        }
        let global = sorted(account.global.iter().map(own));
        add(EmoteTab::Global, "Twitch", global);
    }

    let subscriber = of
        .user_id
        .as_ref()
        .and_then(|id| id.parse().ok())
        .is_some_and(|id| ffz::subscribers().contains(&id));
    let mut effects = Vec::new();
    for (title, file) in [
        ("7TV", "7tv_global.json"),
        ("FrankerFaceZ", "ffz_global.json"),
        ("BetterTTV", "bttv_global.json"),
    ] {
        let set = cached_set(file);
        let (codes, emotes): (Vec<_>, Vec<_>) = set.iter().partition(|e| e.effect.is_some());
        add(
            EmoteTab::Global,
            title,
            sorted(emotes.into_iter().map(third)),
        );
        let usable = codes
            .into_iter()
            .filter(|e| subscriber || e.effect.is_some_and(|effect| !effect.paid));
        effects.push((title, sorted(usable.map(third))));
    }
    for (title, codes) in effects {
        add(EmoteTab::Effects, title, codes);
    }

    let tone = options::get().emoji_tone;
    // Those of a category follow each other.
    for group in emoji::all().chunk_by(|a, b| a.category == b.category) {
        let emoji = group.iter().map(|emoji| PanelEmote {
            text: emoji::resolve_glyph(emoji, tone),
            search: emoji::search_text(emoji),
            image: None,
        });
        add(EmoteTab::Emoji, group[0].category, emoji.collect());
    }
    groups
}

fn third(emote: &Emote) -> (&str, String) {
    (&emote.name, emote.url.clone())
}

fn own(emote: &Arc<twitch::Emote>) -> (&str, String) {
    let url = animated_url(&emote.images.url_2x).into_owned();
    (&emote.name, url)
}

fn panel_emote(name: &str, url: String) -> PanelEmote {
    PanelEmote {
        text: name.to_string(),
        search: name.to_lowercase(),
        image: Some(url),
    }
}

/// By name, each once. Names that differ only in case are different emotes.
fn sorted<'a>(emotes: impl Iterator<Item = (&'a str, String)>) -> Vec<PanelEmote> {
    let mut seen = HashSet::new();
    let mut emotes: Vec<_> = emotes
        .filter(|(name, _)| seen.insert(*name))
        .map(|(name, url)| panel_emote(name, url))
        .collect();
    emotes.sort_by(|a, b| (&a.search, &a.text).cmp(&(&b.search, &b.text)));
    emotes
}
