//! FrankerFaceZ (FFZ) emotes: fetch global and per-channel emote sets (cached
//! on disk by `emotes::load_set`).

use std::collections::HashMap;
use std::sync::Arc;

use anyhow::Result;
use gpui_kit::http_client::HttpClient;
use serde::Deserialize;

use crate::emotes::{self, Emote};
use crate::net::retry::missing_is_empty;

const API_GLOBAL: &str = "https://api.frankerfacez.com/v1/set/global";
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
}

#[derive(Debug, Default, Deserialize)]
struct FfzRoom {
    #[serde(default)]
    sets: HashMap<String, FfzSet>,
}

fn parse_emote(e: &FfzRawEmote) -> Option<Emote> {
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
    })
}

pub async fn global_emotes(http: &Arc<dyn HttpClient>) -> Result<Vec<Emote>> {
    let http = http.clone();
    emotes::load_set("ffz_global.json", move || {
        let http = http.clone();
        async move {
            let root: FfzGlobal = emotes::get_json(&http, API_GLOBAL).await?;
            let mut out = Vec::new();
            for id in &root.default_sets {
                if let Some(set) = root.sets.get(&id.to_string()) {
                    out.extend(set.emoticons.iter().filter_map(parse_emote));
                }
            }
            Ok(out)
        }
    })
    .await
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
                .flat_map(|set| set.emoticons.iter().filter_map(parse_emote))
                .collect())
        }
    })
    .await
}
