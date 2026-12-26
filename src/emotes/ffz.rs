//! FrankerFaceZ (FFZ) emotes: fetch global and per-channel emote sets (cached
//! on disk by `emotes::load_set`).

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use anyhow::Result;
use gpui_kit::http_client::HttpClient;
use serde::Deserialize;

use crate::emotes::{self, Emote};
use crate::net::retry::missing_is_empty;

const API_GLOBAL: &str = "https://api.frankerfacez.com/v1/set/global/ids";
/// The cache file of [`subscribers`].
pub const SUBSCRIBERS_FILE: &str = "ffz_subscribers.json";
const API_ROOM: &str = "https://api.frankerfacez.com/v1/room/id/";

#[derive(Debug, Deserialize)]
struct FfzRawEmote {
    id: u64,
    name: String,
    #[serde(default)]
    width: u32,
    #[serde(default)]
    height: u32,
    /// Scale ("1", "2", "4") -> image URL.
    #[serde(default)]
    urls: HashMap<String, String>,
    /// Animated variants, when the emote has any (same scale keys).
    #[serde(default)]
    animated: Option<HashMap<String, String>>,
    /// Whether it is no emote but a code that changes the one before it, and how.
    #[serde(default)]
    modifier: bool,
    #[serde(default)]
    modifier_flags: u32,
}

#[derive(Debug, Deserialize)]
struct FfzSet {
    #[serde(default)]
    emoticons: Vec<FfzRawEmote>,
}

#[derive(Debug, Deserialize)]
struct FfzGlobal {
    #[serde(default)]
    default_sets: Vec<u64>,
    #[serde(default)]
    sets: HashMap<String, FfzSet>,
    /// Who else has a set that is not a default one: their Twitch ids.
    #[serde(default)]
    user_ids: HashMap<String, Vec<u64>>,
}

impl FfzGlobal {
    /// The emotes that work for everyone, the effects that only work for
    /// subscribers, and who these are.
    fn into_parts(self) -> (Vec<Emote>, BTreeSet<u64>) {
        let default_sets = self.default_sets.iter().map(u64::to_string);
        let mut emotes: Vec<Emote> = default_sets
            .filter_map(|id| self.sets.get(&id))
            .flat_map(|set| set.emoticons.iter().filter_map(|e| parse_emote(e, false)))
            .collect();
        let mut subscribers = BTreeSet::new();
        for (id, users) in &self.user_ids {
            let Some(set) = self.sets.get(id) else {
                continue;
            };
            let paid = set.emoticons.iter().filter_map(|e| parse_emote(e, true));
            let before = emotes.len();
            emotes.extend(paid.filter(|e| e.effect.is_some()));
            if emotes.len() > before {
                subscribers.extend(users);
            }
        }
        (emotes, subscribers)
    }
}

#[derive(Debug, Default, Deserialize)]
struct FfzRoom {
    #[serde(default)]
    sets: HashMap<String, FfzSet>,
}

/// `paid`: whether it only works for subscribers.
fn parse_emote(e: &FfzRawEmote, paid: bool) -> Option<Emote> {
    // Prefer the animated image when there is one; 2x scale preferred.
    let urls = e.animated.as_ref().unwrap_or(&e.urls);
    let url = ["2", "1", "4"].iter().find_map(|s| urls.get(*s))?.clone();
    Some(Emote {
        id: e.id.to_string(),
        name: e.name.clone(),
        url,
        width: e.width,
        height: e.height,
        zero_width: false,
        source: Some(crate::emotes::EmoteSource::Ffz),
        effect: (e.modifier)
            .then(|| emotes::effects::ffz(e.modifier_flags, paid))
            .flatten(),
    })
}

pub async fn global_emotes(http: &Arc<dyn HttpClient>) -> Result<Vec<Emote>> {
    let http = http.clone();
    emotes::load_set("ffz_global.json", move || {
        let http = http.clone();
        async move {
            let root: FfzGlobal = emotes::get_json(&http, API_GLOBAL).await?;
            let (emotes, subscribers) = root.into_parts();
            // First, so that they are there when the emotes are shown.
            emotes::replace_cached_users(SUBSCRIBERS_FILE, &subscribers);
            Ok(emotes)
        }
    })
    .await
}

/// The Twitch ids of those who can use the paid effects, as saved on disk by
/// [`global_emotes`]. FrankerFaceZ publishes them for everyone.
pub fn subscribers() -> BTreeSet<u64> {
    emotes::cached_users(SUBSCRIBERS_FILE)
}

pub async fn channel_emotes(
    http: &Arc<dyn HttpClient>,
    twitch_user_id: &str,
) -> Result<Vec<Emote>> {
    let file = format!("ffz_room_{twitch_user_id}.json");
    let url = format!("{API_ROOM}{twitch_user_id}");
    let http = http.clone();
    emotes::load_set(&file, move || {
        let (http, url) = (http.clone(), url.clone());
        async move {
            let room: FfzRoom = missing_is_empty(emotes::get_json(&http, &url).await)?;
            let sets = room.sets.values();
            Ok(sets
                .flat_map(|set| set.emoticons.iter().filter_map(|e| parse_emote(e, false)))
                .collect())
        }
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paid_effects_come_with_those_who_have_them() {
        let code = |name: &str, flags: u32| {
            format!(
                r#"{{"id":1,"name":"{name}","urls":{{"2":"https://x.y/2"}},
                    "modifier":{},"modifier_flags":{flags}}}"#,
                flags != 0
            )
        };
        let set = |codes: &[String]| format!(r#"{{"emoticons":[{}]}}"#, codes.join(","));
        let json = format!(
            r#"{{"default_sets":[3],"sets":{{"3":{},"8":{},"9":{}}},
                "user_ids":{{"8":[7,5],"9":[6]}}}}"#,
            set(&[code("Emote", 0), code("ffzX", 3)]),
            set(&[code("ffzSpin", 129)]),
            // Of a set without effects nothing is used.
            set(&[code("Other", 0)]),
        );
        let root: FfzGlobal = serde_json::from_str(&json).unwrap();
        let (emotes, subscribers) = root.into_parts();
        let paid: Vec<_> = emotes
            .iter()
            .map(|e| (e.name.as_str(), e.effect.map(|effect| effect.paid)))
            .collect();
        assert_eq!(
            paid,
            [
                ("Emote", None),
                ("ffzX", Some(false)),
                ("ffzSpin", Some(true))
            ]
        );
        assert_eq!(subscribers.into_iter().collect::<Vec<_>>(), [5, 7]);
    }
}
