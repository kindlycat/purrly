//! BetterTTV (BTTV) emotes: fetch global and per-channel emote sets (cached
//! on disk by `emotes::load_set`).

use std::sync::Arc;

use anyhow::Result;
use gpui_kit::http_client::HttpClient;
use serde::Deserialize;

use crate::emotes::{self, Emote};
use crate::net::retry::missing_is_empty;

const API_GLOBAL: &str = "https://api.betterttv.net/3/cached/emotes/global";
const API_USER: &str = "https://api.betterttv.net/3/cached/users/twitch/";

/// BTTV's zero-width emotes (the API does not flag them).
const ZERO_WIDTH: [&str; 8] = [
    "SoSnowy",
    "IceCold",
    "SantaHat",
    "TopHat",
    "ReinDeer",
    "CandyCane",
    "cvMask",
    "cvHazmat",
];

#[derive(Debug, Deserialize)]
struct BttvRawEmote {
    id: String,
    code: String,
    /// Whether it is no emote but a code that changes the one after it.
    #[serde(default)]
    modifier: bool,
}

#[derive(Debug, Default, Deserialize)]
struct BttvUser {
    #[serde(default, rename = "channelEmotes")]
    channel_emotes: Vec<BttvRawEmote>,
    #[serde(default, rename = "sharedEmotes")]
    shared_emotes: Vec<BttvRawEmote>,
}

fn parse_emotes(raw: Vec<BttvRawEmote>) -> Vec<Emote> {
    raw.into_iter()
        .map(|e| Emote {
            url: format!("https://cdn.betterttv.net/emote/{}/2x.webp", e.id),
            zero_width: ZERO_WIDTH.contains(&e.code.as_str()),
            effect: e.modifier.then(|| emotes::effects::bttv(&e.code)).flatten(),
            id: e.id,
            name: e.code,
            // BTTV does not report the image size; displayed square.
            width: 0,
            height: 0,
            source: Some(crate::emotes::EmoteSource::Bttv),
        })
        .collect()
}

pub async fn global_emotes(http: &Arc<dyn HttpClient>) -> Result<Vec<Emote>> {
    let http = http.clone();
    emotes::load_set("bttv_global.json", move || {
        let http = http.clone();
        async move {
            let raw: Vec<BttvRawEmote> = emotes::get_json(&http, API_GLOBAL).await?;
            Ok(parse_emotes(raw))
        }
    })
    .await
}

pub async fn channel_emotes(
    http: &Arc<dyn HttpClient>,
    twitch_user_id: &str,
) -> Result<Vec<Emote>> {
    let file = format!("bttv_user_{twitch_user_id}.json");
    let url = format!("{API_USER}{twitch_user_id}");
    let http = http.clone();
    emotes::load_set(&file, move || {
        let (http, url) = (http.clone(), url.clone());
        async move {
            let user: BttvUser = missing_is_empty(emotes::get_json(&http, &url).await)?;
            let mut raw = user.channel_emotes;
            raw.extend(user.shared_emotes);
            Ok(parse_emotes(raw))
        }
    })
    .await
}
