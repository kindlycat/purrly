//! Emote and badge lookup tables used by the chat renderer.

use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use serde::Deserialize;

use super::irc::ChatMessage;
use crate::emotes::EmoteSource;
use crate::emotes::effects::EffectCode;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Emote {
    pub id: String,
    pub name: String,
    pub images: EmoteImages,
    /// Twitch's emote type (`subscriptions`, `follower`, `globals`, `smilies`,
    /// `rewards`, ...); empty for third-party emotes.
    #[serde(default)]
    pub emote_type: String,
    /// The ID of the broadcaster who owns the emote; empty when unknown.
    #[serde(default)]
    pub owner_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct EmoteImages {
    pub url_2x: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize, serde::Serialize)]
pub struct BadgeSet {
    pub set_id: String,
    pub versions: Vec<BadgeVersion>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, serde::Serialize)]
pub struct BadgeVersion {
    pub id: String,
    pub image_url_4x: String,
}

/// Which Twitch emote set a Twitch emote belongs to: Twitch's global set, or
/// a channel's own set (sub/follower emotes; the live channel or the signed-in
/// user's own channel). Shown in the emote tooltip ("Twitch Global" /
/// "Twitch <channel>").
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TwitchEmoteScope {
    Global,
    /// The channel whose emote set this is, by login (empty when unknown).
    Channel(String),
}

/// An emote that can be used in a channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownEmote {
    pub emote: Arc<Emote>,
    pub source: EmoteSource,
    /// The set a Twitch emote belongs to; `None` for third-party emotes.
    pub scope: Option<TwitchEmoteScope>,
    /// A third-party emote that is drawn over the preceding one.
    pub zero_width: bool,
    /// Set when this is no emote but a code that changes the one next to it.
    pub effect: Option<EffectCode>,
    /// The size of the source image, when the set tells it: Twitch's do not.
    dims: Option<(u32, u32)>,
}

impl KnownEmote {
    /// The image to show, the animated one if there is one.
    pub fn url(&self) -> Cow<'_, str> {
        crate::images::cache::animated_url(&self.emote.images.url_2x)
    }

    /// The pixel size of the source image, for its aspect ratio. When the set
    /// does not tell it, it is read (once) from the cached image file; `None`
    /// until then.
    pub fn dims(&self) -> Option<(u32, u32)> {
        self.dims
            .or_else(|| crate::images::cache::image_dims(&self.url()))
    }
}

/// The emotes and badges known in a channel.
#[derive(Debug, Default, Clone)]
pub struct EmoteRegistry {
    /// The Twitch emotes and the third-party ones, by name. Apart, because the
    /// Twitch ones come and go with the account: until then one hides a
    /// third-party emote with the same name.
    twitch: HashMap<String, Arc<KnownEmote>>,
    third_party: HashMap<String, Arc<KnownEmote>>,
    /// The Twitch emotes by the id that messages refer to them with.
    twitch_by_id: HashMap<String, Arc<KnownEmote>>,
    pub badges: HashMap<String, String>, // "set_id/version" -> image URL (4x source)
    /// Who can use the paid effects (see [`crate::emotes::ffz::subscribers`]).
    subscribers: Arc<BTreeSet<u64>>,
}

impl EmoteRegistry {
    /// The emote that the word `name` stands for.
    pub fn get(&self, name: &str) -> Option<&KnownEmote> {
        let known = self.twitch.get(name).or_else(|| self.third_party.get(name));
        known.map(Arc::as_ref)
    }

    /// The emote that the word `name` stands for when the Twitch user `user_id`
    /// writes it: paid effects only work for subscribers.
    pub fn get_for(&self, name: &str, user_id: Option<&str>) -> Option<&KnownEmote> {
        self.get(name).filter(|known| self.usable(known, user_id))
    }

    fn usable(&self, known: &KnownEmote, user_id: Option<&str>) -> bool {
        !known.effect.is_some_and(|effect| effect.paid) || self.is_subscriber(user_id)
    }

    fn is_subscriber(&self, user_id: Option<&str>) -> bool {
        user_id
            .and_then(|id| id.parse().ok())
            .is_some_and(|id: u64| self.subscribers.contains(&id))
    }

    pub fn set_subscribers(&mut self, ids: BTreeSet<u64>) {
        if *self.subscribers != ids {
            self.subscribers = Arc::new(ids);
        }
    }

    /// The emotes, without the effects.
    pub fn emotes(&self) -> impl Iterator<Item = &KnownEmote> {
        let emotes = self.names().filter_map(|name| self.get(name));
        emotes.filter(|known| known.effect.is_none())
    }

    /// The Twitch emote with the id that a message gives.
    pub fn twitch_by_id(&self, id: &str) -> Option<&KnownEmote> {
        self.twitch_by_id.get(id).map(Arc::as_ref)
    }

    /// The names of all emotes and effects that `user_id` can use, each once.
    pub fn names_for(&self, user_id: Option<&str>) -> impl Iterator<Item = &String> {
        let subscriber = self.is_subscriber(user_id);
        self.names().filter(move |name| {
            let paid = |known: &KnownEmote| known.effect.is_some_and(|effect| effect.paid);
            subscriber || !self.get(name).is_some_and(paid)
        })
    }

    /// Every emote name, each once.
    pub fn names(&self) -> impl Iterator<Item = &String> {
        let third_party = self.third_party.keys();
        let shown = third_party.filter(|name| !self.twitch.contains_key(*name));
        self.twitch.keys().chain(shown)
    }

    /// Inserts Twitch emotes that all belong to `scope` (Twitch's global set,
    /// or one channel's own set).
    pub fn insert_emotes_scoped(
        &mut self,
        emotes: impl IntoIterator<Item = Arc<Emote>>,
        scope: TwitchEmoteScope,
    ) {
        for emote in emotes {
            let known = Arc::new(KnownEmote {
                source: EmoteSource::Twitch,
                scope: Some(scope.clone()),
                zero_width: false,
                effect: None,
                dims: None,
                emote,
            });
            let emote = &known.emote;
            self.twitch_by_id.insert(emote.id.clone(), known.clone());
            self.twitch.insert(emote.name.clone(), known);
        }
    }

    /// Inserts third-party (7TV / BTTV / FFZ) emotes; a later one replaces an
    /// earlier one with the same name.
    pub fn insert_third_party(&mut self, emotes: Vec<crate::emotes::Emote>) {
        for e in emotes {
            self.put_third_party(e);
        }
    }

    /// Inserts or replaces a single third-party (live-updated 7TV) emote.
    /// A previous emote with the same id under another name is renamed.
    pub fn upsert_third_party(&mut self, e: crate::emotes::Emote) {
        let source = e.source();
        self.third_party
            .retain(|name, old| *name == e.name || old.source != source || old.emote.id != e.id);
        self.put_third_party(e);
    }

    fn put_third_party(&mut self, e: crate::emotes::Emote) {
        let known = KnownEmote {
            source: e.source(),
            scope: None,
            zero_width: e.zero_width,
            effect: e.effect,
            dims: (e.width > 0 && e.height > 0).then_some((e.width, e.height)),
            emote: Arc::new(Emote {
                id: e.id,
                name: e.name.clone(),
                images: EmoteImages { url_2x: e.url },
                emote_type: String::new(),
                owner_id: String::new(),
            }),
        };
        self.third_party.insert(e.name, Arc::new(known));
    }

    /// Which Twitch emote set `name` belongs to (global / a channel), when it
    /// is a known Twitch emote.
    pub fn twitch_scope_of(&self, name: &str) -> Option<&TwitchEmoteScope> {
        self.twitch.get(name)?.scope.as_ref()
    }

    /// Removes every Twitch emote (global, account-wide and channel sets),
    /// keeping third-party emotes and badges. Used to rebuild the Twitch part
    /// of the registry from the account store and the channel's own set when
    /// the account's emotes change (login / logout / F5).
    pub fn remove_twitch_emotes(&mut self) {
        self.twitch.clear();
        self.twitch_by_id.clear();
    }

    /// Removes every third-party emote.
    pub fn remove_third_party_emotes(&mut self) {
        self.third_party.clear();
    }

    /// Removes a third-party emote (e.g. pulled from a 7TV emote set) when
    /// `id` still belongs to it (a same-named emote from another source is
    /// left alone).
    pub fn remove_third_party_emote(&mut self, id: &str, name: &str) {
        if self.third_party.get(name).is_some_and(|e| e.emote.id == id) {
            self.third_party.remove(name);
        }
    }

    /// What is drawn differently than it was with `old`.
    pub fn changes_since(&self, old: &Self) -> RegistryChanges {
        fn changed<'a, V: PartialEq + 'a>(
            old: &'a HashMap<String, V>,
            new: &'a HashMap<String, V>,
        ) -> impl Iterator<Item = String> + 'a {
            let keys = new.keys().chain(old.keys());
            keys.filter(|key| new.get(*key) != old.get(*key)).cloned()
        }
        RegistryChanges {
            emotes: changed(&old.twitch, &self.twitch)
                .chain(changed(&old.twitch_by_id, &self.twitch_by_id))
                .chain(changed(&old.third_party, &self.third_party))
                .collect(),
            badges: changed(&old.badges, &self.badges).collect(),
            subscribers: self
                .subscribers
                .symmetric_difference(&old.subscribers)
                .map(u64::to_string)
                .collect(),
        }
    }

    pub fn insert_badges(&mut self, sets: Vec<BadgeSet>) {
        for set in sets {
            for v in set.versions {
                self.badges
                    // 4x source: drawn at 18 logical px it stays crisp on
                    // high-density displays (72px downscaled to the physical
                    // pixel box).
                    .insert(format!("{}/{}", set.set_id, v.id), v.image_url_4x.clone());
            }
        }
    }

    pub fn badge_url(&self, set: &str, version: &str) -> Option<&str> {
        self.badges
            .get(&format!("{set}/{version}"))
            .map(|s| s.as_str())
    }
}

/// The difference between two registries.
pub struct RegistryChanges {
    /// Emote names, and the ids of Twitch emotes.
    emotes: HashSet<String>,
    /// Badges, as "set_id/version".
    badges: HashSet<String>,
    /// The ids of users who can use the paid effects now, or could before.
    subscribers: HashSet<String>,
}

impl RegistryChanges {
    /// Whether `msg` may look different now.
    pub fn affect(&self, msg: &ChatMessage) -> bool {
        let emote = |name: &str| self.emotes.contains(name);
        let badge =
            |(set, version): &(String, String)| self.badges.contains(&format!("{set}/{version}"));
        (!self.emotes.is_empty()
            && (msg.text.split_whitespace().any(emote)
                || msg.emotes.iter().any(|(id, _)| emote(id))))
            || (!self.badges.is_empty() && msg.badges.iter().any(badge))
            || self.subscribers.contains(&msg.user_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn third_party(id: &str, name: &str, source: EmoteSource) -> crate::emotes::Emote {
        crate::emotes::Emote {
            id: id.into(),
            name: name.into(),
            url: format!("https://example.com/{id}"),
            width: 96,
            height: 32,
            zero_width: true,
            source: Some(source),
            effect: None,
        }
    }

    fn twitch(id: &str, name: &str) -> Arc<Emote> {
        Arc::new(Emote {
            id: id.into(),
            name: name.into(),
            images: EmoteImages {
                url_2x: format!("https://example.com/twitch/{id}"),
            },
            emote_type: String::new(),
            owner_id: String::new(),
        })
    }

    #[test]
    fn a_third_party_emote_is_back_once_the_twitch_one_is_gone() {
        let source = |registry: &EmoteRegistry| registry.get("same").map(|e| e.source);
        let seven = || third_party("1", "same", EmoteSource::SevenTv);
        let mut registry = EmoteRegistry::default();
        registry.insert_third_party(vec![seven()]);
        registry.insert_emotes_scoped([twitch("2", "same")], TwitchEmoteScope::Global);
        assert_eq!(source(&registry), Some(EmoteSource::Twitch));
        assert_eq!(registry.names().collect::<Vec<_>>(), ["same"]);
        // A live update does not change which one wins.
        registry.upsert_third_party(seven());
        assert_eq!(source(&registry), Some(EmoteSource::Twitch));

        registry.remove_twitch_emotes();
        assert_eq!(source(&registry), Some(EmoteSource::SevenTv));
        assert_eq!(registry.twitch_by_id("2"), None);

        // One removed while it was hidden does not come back.
        registry.insert_emotes_scoped([twitch("2", "same")], TwitchEmoteScope::Global);
        registry.remove_third_party_emote("1", "same");
        assert_eq!(source(&registry), Some(EmoteSource::Twitch));
        registry.remove_twitch_emotes();
        assert_eq!(source(&registry), None);
    }

    #[test]
    fn ids_of_other_services_are_not_twitch_ids() {
        let mut registry = EmoteRegistry::default();
        registry.insert_emotes_scoped([twitch("25", "Kappa")], TwitchEmoteScope::Global);
        registry.insert_third_party(vec![third_party("25", "ffzEmote", EmoteSource::Ffz)]);
        assert_eq!(registry.twitch_by_id("25").unwrap().emote.name, "Kappa");
        // A renamed 7TV emote does not take others with its id along.
        registry.upsert_third_party(third_party("25", "a", EmoteSource::SevenTv));
        registry.upsert_third_party(third_party("25", "b", EmoteSource::SevenTv));
        let mut names: Vec<_> = registry.names().collect();
        names.sort();
        assert_eq!(names, ["Kappa", "b", "ffzEmote"]);
    }

    #[test]
    fn only_messages_with_a_changed_emote_or_badge_are_affected() {
        let msg = |text: &str, id: Option<&str>| ChatMessage {
            id: String::new(),
            ts: 0,
            login: String::new(),
            user_id: String::new(),
            display_name: String::new(),
            color: None,
            text: text.into(),
            badges: vec![("vip".into(), "1".into())],
            emotes: id.iter().map(|id| (id.to_string(), Vec::new())).collect(),
            reply: None,
            first_msg: false,
            action: false,
        };
        let mut registry = EmoteRegistry::default();
        registry.insert_third_party(vec![
            third_party("1", "kept", EmoteSource::SevenTv),
            third_party("2", "gone", EmoteSource::SevenTv),
        ]);
        let old = registry.clone();
        registry.remove_third_party_emote("2", "gone");
        registry.insert_emotes_scoped([twitch("25", ":)")], TwitchEmoteScope::Global);
        let changes = registry.changes_since(&old);
        assert!(changes.affect(&msg("it is gone now", None)));
        assert!(changes.affect(&msg(":-)", Some("25"))));
        assert!(!changes.affect(&msg("kept goner", Some("26"))));

        let mut with_subscriber = registry.clone();
        with_subscriber.set_subscribers(BTreeSet::from([7]));
        let mut by_subscriber = msg("", None);
        assert!(!changes.affect(&by_subscriber));
        by_subscriber.user_id = "7".into();
        let changes = with_subscriber.changes_since(&registry);
        assert!(changes.affect(&by_subscriber) && !changes.affect(&msg("", None)));

        let mut with_badge = registry.clone();
        with_badge.badges.insert("vip/1".into(), "url".into());
        assert!(with_badge.changes_since(&registry).affect(&msg("", None)));
        with_badge.badges.insert("sub/1".into(), "url".into());
        let same = with_badge.changes_since(&with_badge.clone());
        assert!(!same.affect(&msg("kept gone", Some("25"))));
    }

    #[test]
    fn only_subscribers_can_use_paid_effects() {
        let code = |name: &str, paid| crate::emotes::Emote {
            effect: Some(EffectCode {
                effects: crate::emotes::effects::Effects::SPIN,
                before: false,
                paid,
            }),
            ..third_party(name, name, EmoteSource::Ffz)
        };
        let mut registry = EmoteRegistry::default();
        registry.insert_third_party(vec![code("free", false), code("paid", true)]);
        registry.set_subscribers(BTreeSet::from([7]));
        let names = |user_id| {
            let mut names: Vec<_> = registry.names_for(user_id).cloned().collect();
            names.sort();
            names
        };
        assert_eq!(names(Some("7")), ["free", "paid"]);
        for user_id in [None, Some(""), Some("8")] {
            assert_eq!(names(user_id), ["free"]);
            assert!(registry.get_for("free", user_id).is_some());
            assert!(registry.get_for("paid", user_id).is_none());
        }
        assert_eq!(registry.emotes().count(), 0);
    }

    #[test]
    fn an_emote_does_not_keep_the_shape_of_one_it_replaces() {
        let mut registry = EmoteRegistry::default();
        let emote = third_party("1", "same", EmoteSource::SevenTv);
        registry.insert_third_party(vec![emote.clone()]);
        assert_eq!(registry.get("same").unwrap().dims(), Some((96, 32)));
        // One whose size is not known.
        registry.insert_third_party(vec![crate::emotes::Emote { width: 0, ..emote }]);
        assert_eq!(registry.get("same").unwrap().dims(), None);

        registry.insert_third_party(vec![third_party("1", "same", EmoteSource::SevenTv)]);
        registry.insert_emotes_scoped([twitch("2", "same")], TwitchEmoteScope::Global);
        let known = registry.get("same").unwrap();
        assert_eq!((known.dims(), known.zero_width), (None, false));
    }
}
