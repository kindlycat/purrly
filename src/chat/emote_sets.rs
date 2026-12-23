//! The emotes available in a channel: the account's Twitch emotes and the
//! cached third-party sets.

use crate::twitch::{EmoteRegistry, Helix};

/// The Twitch emotes available to the signed-in account, loaded once per
/// login and shared by every tab (Helix `/chat/emotes/global` +
/// `/chat/emotes/user`).
#[derive(Debug, Clone, Default)]
pub struct AccountEmotes {
    /// Twitch's global emotes (includes the legacy smiley emotes that
    /// `/chat/emotes/user` does not return).
    pub global: Vec<crate::twitch::Emote>,
    /// Every emote available to the account across all channels
    /// (`/chat/emotes/user`): globals, own channel, and the sub emotes of
    /// every channel they are subscribed to, filtered by tier.
    pub mine: Vec<crate::twitch::Emote>,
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
            registry.insert_emotes_scoped(vec![e.clone()], scope);
        }
    }
}

/// Shared handle to the signed-in account's Twitch emotes. Owned by `App`;
/// tabs clone the handle so their async loaders can read the latest store
/// when they finish (the account's emotes may arrive before or after the
/// channel's own emotes).
pub type AccountEmotesHandle =
    std::rc::Rc<std::cell::RefCell<Option<std::sync::Arc<AccountEmotes>>>>;

/// The active channel's own Twitch emotes (its sub emotes and follower set),
/// fetched per tab; the account-wide emotes live in [`AccountEmotes`].
#[derive(Debug, Clone, Default)]
pub struct TwitchEmoteSets {
    /// The channel's own emotes (its sub emotes and follower set).
    pub channel: Vec<crate::twitch::Emote>,
}

/// Groups the account's usable subscription emotes (the `subscriptions`
/// entries of `mine`, from Helix `/chat/emotes/user`) by the login of the
/// channel that owns them (`owner_id` resolved through `logins`). Each group
/// is `(login, emotes)`; emotes whose owner unknown get a group keyed by the
/// owner id (or `""`). Used by the emote panel's "My emotes" tab.
pub fn my_sub_emote_groups(
    mine: &[crate::twitch::Emote],
    logins: &std::collections::HashMap<String, String>,
) -> Vec<(String, Vec<crate::twitch::Emote>)> {
    let mut groups: Vec<(String, Vec<crate::twitch::Emote>)> = Vec::new();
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

/// Inserts third-party sets into `registry` in the priority order (FFZ, BTTV,
/// 7TV), each set list being its global list followed by its channel list.
pub(super) fn insert_sets(registry: &mut EmoteRegistry, sets: &ThirdPartySets) {
    registry.insert_third_party(sets.0.clone());
    registry.insert_third_party(sets.1.clone());
    registry.insert_third_party(sets.2.clone());
}

pub(super) fn registry_from_third_party(sets: &ThirdPartySets) -> EmoteRegistry {
    let mut registry = EmoteRegistry::default();
    insert_sets(&mut registry, sets);
    registry
}

/// Inserts the cached Twitch badge sets (global and, when known, the
/// channel's) into `registry` so badges render before the badge API call
/// finishes.
pub(super) fn insert_cached_badges(registry: &mut EmoteRegistry, broadcaster_id: Option<&str>) {
    registry.insert_badges(crate::emotes::cached_badges("global"));
    if let Some(id) = broadcaster_id {
        registry.insert_badges(crate::emotes::cached_badges(id));
    }
}

/// The third-party (7TV / BTTV / FFZ) emote sets for `channel` as far as they
/// are cached on disk: the global sets always, and the channel-scoped sets when
/// `broadcaster_id` is known. Order: lowest priority first (FFZ, BTTV, 7TV),
/// matching the fresh load.
pub(super) fn cached_third_party(broadcaster_id: Option<&str>) -> ThirdPartySets {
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
    /// tooltips and grouping.
    pub async fn load(helix: &Helix, user_id: &str) -> anyhow::Result<Self> {
        let (global, mine) =
            futures::join!(helix.global_emotes(), helix.user_emotes(user_id, None),);
        let mine = mine.unwrap_or_default();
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
        let mine_logins = match helix.users_by_ids(&owner_ids).await {
            Ok(users) => users.into_iter().map(|(id, u)| (id, u.login)).collect(),
            Err(_) => std::collections::HashMap::new(),
        };
        Ok(Self {
            global: global.unwrap_or_default(),
            mine,
            mine_logins,
        })
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn my_sub_emote_groups_groups_by_owner_login() {
        fn emote(name: &str, kind: &str, owner: &str) -> crate::twitch::Emote {
            crate::twitch::Emote {
                id: name.into(),
                name: name.into(),
                images: crate::twitch::EmoteImages {
                    url_2x: String::new(),
                },
                emote_type: kind.into(),
                owner_id: owner.into(),
            }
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
            .map(|(login, es)| (login, es.into_iter().map(|e| e.name).collect()))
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
