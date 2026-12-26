//! The emotes available in a channel: the account's Twitch emotes and the
//! cached third-party sets.

use std::sync::Arc;

use crate::net::retry::or_nothing;
use crate::twitch::{Emote, EmoteRegistry, Helix};

/// The Twitch emotes available to the signed-in account, loaded once per
/// login and shared by every tab (Helix `/chat/emotes/global` +
/// `/chat/emotes/user`).
#[derive(Debug, Clone, Default)]
pub struct AccountEmotes {
    /// Twitch's global emotes (includes the legacy smiley emotes that
    /// `/chat/emotes/user` does not return).
    pub global: Vec<Arc<Emote>>,
    /// Every emote available to the account across all channels
    /// (`/chat/emotes/user`): globals, own channel, and the sub emotes of
    /// every channel they are subscribed to, filtered by tier.
    pub mine: Vec<Arc<Emote>>,
    /// Owner id -> channel login, for the emotes in `mine` (tooltips and
    /// per-channel grouping in the emote panel).
    pub mine_logins: std::collections::HashMap<String, String>,
}

impl AccountEmotes {
    /// The channel login for an emote owner id, when known.
    pub fn owner_login(&self, owner_id: &str) -> Option<&str> {
        self.mine_logins.get(owner_id).map(String::as_str)
    }

    /// Inserts the account's Twitch emotes into `registry`: globals scoped
    /// `Global`, then the account-wide emotes scoped by their owner's channel
    /// login (empty scope when the owner is unknown).
    pub fn apply_to(&self, registry: &mut crate::twitch::EmoteRegistry) {
        use crate::twitch::TwitchEmoteScope;
        registry.insert_emotes_scoped(self.global.clone(), TwitchEmoteScope::Global);
        for e in &self.mine {
            if e.emote_type == "globals"
                || matches!(
                    registry.twitch_scope_of(&e.name),
                    Some(TwitchEmoteScope::Global)
                )
            {
                continue;
            }
            let scope = match self.owner_login(&e.owner_id) {
                Some(login) => TwitchEmoteScope::Channel(login.to_string()),
                None => TwitchEmoteScope::Channel(String::new()),
            };
            registry.insert_emotes_scoped([e.clone()], scope);
        }
    }
}

/// Shared handle to the signed-in account's Twitch emotes. Owned by `App`;
/// tabs clone the handle so their async loaders can read the latest store
/// when they finish (the account's emotes may arrive before or after the
/// channel's own emotes).
pub type AccountEmotesHandle = std::rc::Rc<std::cell::RefCell<Option<Arc<AccountEmotes>>>>;

/// The active channel's own Twitch emotes (its sub emotes and follower set),
/// fetched per tab; the account-wide emotes live in [`AccountEmotes`].
#[derive(Debug, Clone, Default)]
pub struct TwitchEmoteSets {
    /// The channel's own emotes (its sub emotes and follower set).
    pub channel: Vec<Arc<Emote>>,
}

/// Lets the tabs' registries use the same copy of the emotes.
pub(super) fn share(emotes: Vec<Emote>) -> Vec<Arc<Emote>> {
    emotes.into_iter().map(Arc::new).collect()
}

/// Groups the account's usable subscription emotes (the `subscriptions`
/// entries of `mine`, from Helix `/chat/emotes/user`) by the login of the
/// channel that owns them (`owner_id` resolved through `logins`). Each group
/// is `(login, emotes)`; emotes whose owner unknown get a group keyed by the
/// owner id (or `""`). Used by the emote panel's "My emotes" tab.
pub fn my_sub_emote_groups(
    mine: &[Arc<Emote>],
    logins: &std::collections::HashMap<String, String>,
) -> Vec<(String, Vec<Arc<Emote>>)> {
    let mut groups: Vec<(String, Vec<Arc<Emote>>)> = Vec::new();
    let mut index: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for e in mine.iter().filter(|e| e.emote_type == "subscriptions") {
        let login = logins
            .get(&e.owner_id)
            .cloned()
            .unwrap_or_else(|| e.owner_id.clone());
        match index.get(&login) {
            Some(&ix) => groups[ix].1.push(e.clone()),
            None => {
                index.insert(login.clone(), groups.len());
                groups.push((login, vec![e.clone()]));
            }
        }
    }
    // A stable order (the caller may reorder, e.g. putting the active
    // channel first).
    groups.sort_by_key(|(login, _)| login.to_lowercase());
    groups
}

/// The channel-scoped third-party emote sets (FFZ, BTTV, 7TV) cached on
/// disk for `broadcaster_id`: the channel's own emotes as used by chat.
pub fn channel_emote_sets(
    broadcaster_id: &str,
) -> (
    Vec<crate::emotes::Emote>,
    Vec<crate::emotes::Emote>,
    Vec<crate::emotes::Emote>,
) {
    cached_channel_third_party(broadcaster_id)
}

fn cached_channel_third_party(broadcaster_id: &str) -> ThirdPartySets {
    (
        crate::emotes::cached_set(&format!("ffz_room_{broadcaster_id}.json")),
        crate::emotes::cached_set(&format!("bttv_user_{broadcaster_id}.json")),
        crate::emotes::cached_set(&format!("7tv_user_{broadcaster_id}.json")),
    )
}

/// (FFZ, BTTV, 7TV) emote lists, lowest priority first.
pub(super) type ThirdPartySets = (
    Vec<crate::emotes::Emote>,
    Vec<crate::emotes::Emote>,
    Vec<crate::emotes::Emote>,
);

/// Replaces the third-party emotes with `sets` in the priority order (FFZ, BTTV,
/// 7TV), each set list being its global list followed by its channel list. The
/// Twitch emotes and the badges stay.
pub(super) fn replace_third_party(registry: &mut EmoteRegistry, sets: ThirdPartySets) {
    registry.remove_third_party_emotes();
    registry.insert_third_party(sets.0);
    registry.insert_third_party(sets.1);
    registry.insert_third_party(sets.2);
}

/// What is saved on disk for a channel.
pub(super) struct CachedSets {
    pub(super) emotes: ThirdPartySets,
    /// See [`crate::emotes::ffz::subscribers`].
    pub(super) subscribers: std::collections::BTreeSet<u64>,
    pub(super) badges: Vec<crate::twitch::BadgeSet>,
}

/// Reads the sets of the channel, only the global ones if its id is not known.
pub(super) fn cached_sets(broadcaster_id: Option<&str>) -> CachedSets {
    CachedSets {
        emotes: cached_third_party(broadcaster_id),
        subscribers: crate::emotes::ffz::subscribers(),
        badges: cached_badges(broadcaster_id),
    }
}

/// The third-party emotes that work everywhere, as far as they are saved on
/// disk. Slow: it reads large files.
pub fn global_registry() -> EmoteRegistry {
    let mut registry = EmoteRegistry::default();
    replace_third_party(&mut registry, cached_third_party(None));
    registry.set_subscribers(crate::emotes::ffz::subscribers());
    registry
}

/// The cached Twitch badge sets (global, then the channel's when known), so
/// that badges render before the badge API call finishes.
fn cached_badges(broadcaster_id: Option<&str>) -> Vec<crate::twitch::BadgeSet> {
    let mut sets = crate::emotes::cached_badges("global");
    if let Some(id) = broadcaster_id {
        sets.extend(crate::emotes::cached_badges(id));
    }
    sets
}

/// The third-party (7TV / BTTV / FFZ) emote sets for `channel` as far as they
/// are cached on disk: the global sets always, and the channel-scoped sets when
/// `broadcaster_id` is known. Order: lowest priority first (FFZ, BTTV, 7TV),
/// matching the fresh load.
fn cached_third_party(broadcaster_id: Option<&str>) -> ThirdPartySets {
    let mut sets: ThirdPartySets = (
        crate::emotes::cached_set("ffz_global.json"),
        crate::emotes::cached_set("bttv_global.json"),
        crate::emotes::cached_set("7tv_global.json"),
    );
    if let Some(id) = broadcaster_id {
        let ch = cached_channel_third_party(id);
        sets.0.extend(ch.0);
        sets.1.extend(ch.1);
        sets.2.extend(ch.2);
    }
    sets
}

impl AccountEmotes {
    /// Fetches the account's Twitch emotes: `/chat/emotes/global` (which
    /// includes the legacy smiley emotes `/chat/emotes/user` omits) and
    /// `/chat/emotes/user` (every emote the account can use across all
    /// channels), then resolves the emote owners' ids to channel logins for
    /// tooltips and grouping. Fails when trying again may help; what the
    /// account has no access to is left empty.
    pub async fn load(helix: &Helix, user_id: &str) -> anyhow::Result<Self> {
        let (global, mine) =
            futures::join!(helix.global_emotes(), helix.user_emotes(user_id, None),);
        let global = or_nothing(global)?;
        let mine = share(or_nothing(mine)?);
        let owner_ids: Vec<String> = {
            let mut ids: Vec<String> = mine
                .iter()
                .filter(|e| e.emote_type != "globals")
                .map(|e| e.owner_id.clone())
                .filter(|id| !id.is_empty())
                .collect();
            ids.sort_unstable();
            ids.dedup();
            ids
        };
        let owners = or_nothing(helix.users_by_ids(&owner_ids).await)?;
        let mine_logins = owners.into_iter().map(|(id, u)| (id, u.login)).collect();
        Ok(Self {
            global: share(global),
            mine,
            mine_logins,
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::twitch::EmoteRegistry;

    #[test]
    fn emotes_missing_from_new_sets_are_gone() {
        let emote = |id: &str, name: &str, zero_width| crate::emotes::Emote {
            id: id.into(),
            name: name.into(),
            url: String::new(),
            width: 32,
            height: 32,
            zero_width,
            source: Some(crate::emotes::EmoteSource::SevenTv),
            effect: None,
        };
        let mut registry = EmoteRegistry::default();
        registry.badges.insert("vip/1".into(), "url".into());
        let old = vec![emote("1", "kept", true), emote("2", "gone", false)];
        super::replace_third_party(&mut registry, (vec![], vec![], old));
        let new = vec![emote("1", "kept", false), emote("3", "new", false)];
        super::replace_third_party(&mut registry, (vec![], vec![], new));
        let mut names: Vec<&String> = registry.names().collect();
        names.sort();
        assert_eq!(names, ["kept", "new"]);
        assert!(!registry.get("kept").unwrap().zero_width);
        assert_eq!(registry.badge_url("vip", "1"), Some("url"));
    }

    #[test]
    fn my_sub_emote_groups_groups_by_owner_login() {
        fn emote(name: &str, kind: &str, owner: &str) -> std::sync::Arc<crate::twitch::Emote> {
            std::sync::Arc::new(crate::twitch::Emote {
                id: name.into(),
                name: name.into(),
                images: crate::twitch::EmoteImages {
                    url_2x: String::new(),
                },
                emote_type: kind.into(),
                owner_id: owner.into(),
            })
        }
        let mine = vec![
            emote("subA", "subscriptions", "100"),
            emote("subB", "subscriptions", "200"),
            emote("subC", "subscriptions", "100"),
            emote("global", "globals", ""),
            emote("follower", "follower", "200"),
        ];
        let logins: std::collections::HashMap<String, String> = [
            ("100".to_string(), "alpha".to_string()),
            ("200".to_string(), "beta".to_string()),
        ]
        .into_iter()
        .collect();
        let groups = super::my_sub_emote_groups(&mine, &logins);
        let summary: Vec<(String, Vec<String>)> = groups
            .into_iter()
            .map(|(login, es)| (login, es.iter().map(|e| e.name.clone()).collect()))
            .collect();
        assert_eq!(
            summary,
            vec![
                (
                    "alpha".to_string(),
                    vec!["subA".to_string(), "subC".to_string()]
                ),
                ("beta".to_string(), vec!["subB".to_string()]),
            ]
        );
    }
}
