//! 7TV emotes: fetch global and per-channel emote sets (cached on disk by
//! `emotes::load_set`).

use std::sync::Arc;

use anyhow::{Result, anyhow};
use gpui_kit::http_client::HttpClient;
use serde::Deserialize;

use crate::emotes::{self, Emote};

const API_GLOBAL: &str = "https://7tv.io/v3/emote-sets/global";
const API_USER: &str = "https://7tv.io/v3/users/twitch/";

#[derive(Debug, Deserialize)]
struct SevenTvFile {
    name: String,
    #[serde(default)]
    width: u32,
    #[serde(default)]
    height: u32,
}

#[derive(Debug, Deserialize)]
struct SevenTvHost {
    #[serde(default)]
    url: String,
    #[serde(default)]
    files: Vec<SevenTvFile>,
}

#[derive(Debug, Deserialize)]
struct SevenTvEmoteData {
    #[serde(default)]
    host: Option<SevenTvHost>,
}

/// 7TV's ZERO_WIDTH flag bit on an active emote.
const FLAG_ZERO_WIDTH: u32 = 1 << 0;

#[derive(Debug, Deserialize)]
struct SevenTvRawEmote {
    id: String,
    name: String,
    /// Active emote flags; bit 0 = ZERO_WIDTH.
    #[serde(default)]
    flags: u32,
    #[serde(default)]
    data: Option<SevenTvEmoteData>,
}

#[derive(Debug, Deserialize)]
struct SevenTvEmoteSet {
    #[serde(default)]
    id: String,
    #[serde(default)]
    emotes: Vec<SevenTvRawEmote>,
}

#[derive(Debug, Deserialize)]
struct SevenTvUser {
    #[serde(default)]
    emote_set: Option<SevenTvEmoteSet>,
}

/// Picks the best image URL from a 7TV emote's host files. The host url is
/// protocol-relative (`//cdn.7tv.app/emote/<id>`).
fn image_url(host_url: &str, files: &[SevenTvFile]) -> Option<(String, u32, u32)> {
    let base = if host_url.starts_with("//") {
        format!("https:{host_url}")
    } else {
        host_url.to_string()
    };
    let file = files
        .iter()
        .find(|f| f.name.starts_with("2x.") && f.name.ends_with(".webp"))
        .or_else(|| files.iter().find(|f| f.name.ends_with(".webp")))
        .or_else(|| files.first())?;
    Some((format!("{base}/{}", file.name), file.width, file.height))
}

fn raw_to_emote(e: SevenTvRawEmote) -> Option<Emote> {
    let host = e.data?.host?;
    let (url, width, height) = image_url(&host.url, &host.files)?;
    let zero_width = e.flags & FLAG_ZERO_WIDTH != 0;
    Some(Emote {
        id: e.id,
        name: e.name,
        url,
        width,
        height,
        zero_width,
        source: Some(crate::emotes::EmoteSource::SevenTv),
    })
}

fn parse_emotes(set: SevenTvEmoteSet) -> Vec<Emote> {
    set.emotes.into_iter().filter_map(raw_to_emote).collect()
}

pub async fn global_emotes(http: &Arc<dyn HttpClient>) -> Result<Vec<Emote>> {
    let http = http.clone();
    emotes::load_set("7tv_global.json", move || async move {
        let set: SevenTvEmoteSet = emotes::get_json(&http, API_GLOBAL).await?;
        Ok(parse_emotes(set))
    })
    .await
}

pub async fn channel_emotes(
    http: &Arc<dyn HttpClient>,
    twitch_user_id: &str,
) -> Result<Vec<Emote>> {
    let file = format!("7tv_user_{twitch_user_id}.json");
    let url = format!("{API_USER}{twitch_user_id}");
    let http = http.clone();
    let twitch_user_id = twitch_user_id.to_string();
    emotes::load_set(&file, move || async move {
        let user: SevenTvUser = emotes::get_json(&http, &url).await?;
        let set = user
            .emote_set
            .ok_or_else(|| anyhow!("no 7TV emote set for {twitch_user_id}"))?;
        Ok(parse_emotes(set))
    })
    .await
}

/// The 7TV emote set id of the global emote set (for live updates).
pub async fn global_set_id(http: &Arc<dyn HttpClient>) -> Result<String> {
    let set: SevenTvEmoteSet = emotes::get_json(http, API_GLOBAL).await?;
    (!set.id.is_empty())
        .then_some(set.id)
        .ok_or_else(|| anyhow!("global 7TV emote set has no id"))
}

/// The 7TV emote set id of a Twitch channel (for live updates).
pub async fn channel_set_id(http: &Arc<dyn HttpClient>, twitch_user_id: &str) -> Result<String> {
    let url = format!("{API_USER}{twitch_user_id}");
    let user: SevenTvUser = emotes::get_json(http, &url).await?;
    user.emote_set
        .and_then(|s| (!s.id.is_empty()).then_some(s.id))
        .ok_or_else(|| anyhow!("no 7TV emote set for {twitch_user_id}"))
}

// ── 7TV EventAPI (WebSocket) — live emote set updates ────────────────────

/// One change to an emote set from an `emote_set.update` dispatch.
#[derive(Debug, Clone)]
pub enum SetChange {
    /// An emote was added to the set.
    Added(Emote),
    /// An emote was removed from the set (id and the name it had there).
    Removed { id: String, name: String },
    /// An emote changed (usually renamed): the emote with its new name/flags.
    Updated {
        id: String,
        old_name: String,
        emote: Emote,
    },
}

/// An update to one of the subscribed emote sets.
#[derive(Debug, Clone)]
pub struct SetUpdate {
    /// The 7TV emote set id the change belongs to.
    pub set_id: String,
    pub changes: Vec<SetChange>,
}

/// The 7TV EventAPI opcodes.
const OP_DISPATCH: u64 = 0;
const OP_HELLO: u64 = 1;
const OP_HEARTBEAT: u64 = 2;
const OP_RECONNECT: u64 = 4;
const OP_ACK: u64 = 5;
const OP_END_OF_STREAM: u64 = 7;
const OP_RESUME: u64 = 34;
const OP_SUBSCRIBE: u64 = 35;

const EVENTS_URL: &str = "wss://events.7tv.io/v3";

/// Subscribes to live `emote_set.update` events for `set_ids` in a background
/// thread and returns the receiver of the parsed updates. Reconnects (with
/// the previous session resumed when possible) until the receiver is dropped.
pub fn connect_events(set_ids: Vec<String>) -> async_channel::Receiver<SetUpdate> {
    let (tx, rx) = async_channel::unbounded();
    std::thread::spawn(move || {
        let mut backoff_ms = 1000u64;
        let mut resume_session: Option<String> = None;
        loop {
            let started = std::time::Instant::now();
            match events_session(&set_ids, &mut resume_session, &tx) {
                SessionOutcome::Closed => return,
                SessionOutcome::Lost => {
                    if tx.is_closed() {
                        return;
                    }
                    if started.elapsed() >= crate::twitch::eventsub::STABLE_SESSION {
                        backoff_ms = 1000;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(backoff_ms));
                    backoff_ms = (backoff_ms * 2).min(30_000);
                }
            }
            if tx.is_closed() {
                return;
            }
        }
    });
    rx
}

enum SessionOutcome {
    Closed,
    Lost,
}

fn events_session(
    set_ids: &[String],
    resume_session: &mut Option<String>,
    tx: &async_channel::Sender<SetUpdate>,
) -> SessionOutcome {
    use tungstenite::Message;
    let url = crate::net::proxy::ws_rewrite(EVENTS_URL).unwrap_or_else(|| EVENTS_URL.to_string());
    let (mut ws, _resp) = match tungstenite::connect(&url) {
        Ok(c) => c,
        Err(_) => return SessionOutcome::Lost,
    };
    // The first message must be HELLO: `{op: 1, d: {heartbeat_interval, session_id}}`.
    let (session_id, heartbeat_ms) = match read_json(&mut ws) {
        Some(v) if v["op"].as_u64() == Some(OP_HELLO) => {
            let hb = v["d"]["heartbeat_interval"]
                .as_u64()
                .unwrap_or(45_000)
                .max(1000);
            let sid = v["d"]["session_id"].as_str().unwrap_or("").to_string();
            (sid, hb)
        }
        _ => return SessionOutcome::Lost,
    };
    // The server sends HEARTBEAT frames; a connection silent for three
    // heartbeat intervals is dead.
    let timeout = std::time::Duration::from_millis(heartbeat_ms * 3);
    set_read_timeout(&mut ws, timeout);

    // Resume the previous session if possible (re-subscribes otherwise).
    let mut resumed = false;
    if let Some(prev) = resume_session.clone()
        && prev != session_id
    {
        let resume = serde_json::json!({ "op": OP_RESUME, "d": { "session_id": prev } });
        if ws.send(Message::text(resume.to_string())).is_err() {
            return SessionOutcome::Lost;
        }
        resumed = wait_resume_ack(&mut ws);
    }
    *resume_session = Some(session_id);
    if !resumed {
        for set_id in set_ids {
            let subscribe = serde_json::json!({
                "op": OP_SUBSCRIBE,
                "d": { "type": "emote_set.update", "condition": { "object_id": set_id } },
            });
            if ws.send(Message::text(subscribe.to_string())).is_err() {
                return SessionOutcome::Lost;
            }
        }
    }
    // Consume the (re)subscribe acks / resume result before the loop.
    // (ACKs are ignored in the loop too; this just keeps ordering simple.)
    loop {
        let Some(v) = read_json(&mut ws) else {
            return SessionOutcome::Lost;
        };
        match v["op"].as_u64() {
            Some(OP_HEARTBEAT) => {}
            Some(OP_ACK) | Some(OP_RESUME) => {}
            Some(OP_DISPATCH) => {
                if let Some(update) = parse_emote_set_update(&v)
                    && tx.send_blocking(update).is_err()
                {
                    return SessionOutcome::Closed;
                }
            }
            Some(OP_RECONNECT) | Some(OP_END_OF_STREAM) => {
                *resume_session = None;
                return SessionOutcome::Lost;
            }
            _ => {}
        }
        if tx.is_closed() {
            return SessionOutcome::Closed;
        }
    }
}

/// Reads one text message and parses it as JSON; `None` on error/timeout.
fn read_json(
    ws: &mut tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<std::net::TcpStream>>,
) -> Option<serde_json::Value> {
    use tungstenite::Message;
    loop {
        match ws.read() {
            Ok(Message::Text(text)) => return serde_json::from_str(&text).ok(),
            Ok(Message::Binary(bytes)) => return serde_json::from_slice(&bytes).ok(),
            Ok(Message::Ping(_)) | Ok(Message::Pong(_)) | Ok(Message::Frame(_)) => continue,
            Ok(Message::Close(_)) => return None,
            Err(_) => return None,
        }
    }
}

/// Waits for the RESUME ack (`op 5`, command `RESUME`, `data.success`),
/// ignoring anything else that arrives meanwhile. Returns whether it
/// succeeded.
fn wait_resume_ack(
    ws: &mut tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<std::net::TcpStream>>,
) -> bool {
    for _ in 0..4 {
        let Some(v) = read_json(ws) else {
            return false;
        };
        if v["op"].as_u64() == Some(OP_ACK) && v["d"]["command"].as_str() == Some("RESUME") {
            return v["d"]["data"]["success"].as_bool().unwrap_or(false);
        }
        if v["op"].as_u64() == Some(OP_RECONNECT) {
            return false;
        }
    }
    false
}

/// Sets the read timeout on the WebSocket's underlying TCP stream.
fn set_read_timeout(
    ws: &mut tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<std::net::TcpStream>>,
    timeout: std::time::Duration,
) {
    match ws.get_mut() {
        tungstenite::stream::MaybeTlsStream::Plain(stream) => {
            let _ = stream.set_read_timeout(Some(timeout));
        }
        tungstenite::stream::MaybeTlsStream::Rustls(stream) => {
            let _ = stream.sock.set_read_timeout(Some(timeout));
        }
        _ => {}
    }
}

/// Parses an `emote_set.update` dispatch into the set's changes.
fn parse_emote_set_update(v: &serde_json::Value) -> Option<SetUpdate> {
    if v["op"].as_u64() != Some(OP_DISPATCH) {
        return None;
    }
    let d = &v["d"];
    if d["type"].as_str() != Some("emote_set.update") {
        return None;
    }
    let body = &d["body"];
    let set_id = body["id"].as_str().unwrap_or("").to_string();
    if set_id.is_empty() {
        return None;
    }
    let mut changes = Vec::new();
    if let Some(pushed) = body["pushed"].as_array() {
        for change in pushed {
            if change["key"].as_str() != Some("emotes") {
                continue;
            }
            if let Some(emote) = parse_emote_value(&change["value"]) {
                changes.push(SetChange::Added(emote));
            }
        }
    }
    if let Some(pulled) = body["pulled"].as_array() {
        for change in pulled {
            if change["key"].as_str() != Some("emotes") {
                continue;
            }
            let old = &change["old_value"];
            let id = old["id"].as_str().unwrap_or("").to_string();
            let name = old["name"].as_str().unwrap_or("").to_string();
            if !id.is_empty() {
                changes.push(SetChange::Removed { id, name });
            }
        }
    }
    if let Some(updated) = body["updated"].as_array() {
        for change in updated {
            if change["key"].as_str() != Some("emotes") {
                continue;
            }
            let old = &change["old_value"];
            let old_name = old["name"].as_str().unwrap_or("").to_string();
            let id = change["value"]["id"]
                .as_str()
                .or_else(|| old["id"].as_str())
                .unwrap_or("")
                .to_string();
            if let Some(emote) = parse_emote_value(&change["value"]) {
                changes.push(SetChange::Updated {
                    id,
                    old_name,
                    emote,
                });
            }
        }
    }
    (!changes.is_empty()).then_some(SetUpdate { set_id, changes })
}

/// Parses an emote object from a dispatch (`value`/`old_value`) into an
/// [`Emote`].
fn parse_emote_value(v: &serde_json::Value) -> Option<Emote> {
    let raw: SevenTvRawEmote = serde_json::from_value(v.clone()).ok()?;
    raw_to_emote(raw)
}

/// The cache file name for a 7TV emote set (`7tv_global.json` or
/// `7tv_user_<twitch id>.json`, matching the names `emotes::load_set` uses),
/// given the set-id → file map built when subscribing.
pub fn cache_file_for_set<'a>(sets: &'a [(String, String)], set_id: &str) -> Option<&'a str> {
    sets.iter()
        .find(|(id, _)| id == set_id)
        .map(|(_, f)| f.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_emote_set_update_changes() {
        let env = serde_json::json!({
            "op": 0,
            "d": {
                "type": "emote_set.update",
                "body": {
                    "id": "01SET",
                    "pushed": [{"key": "emotes", "value": {
                        "id": "E1", "name": "NewEmote", "flags": 0,
                        "data": {"host": {"url": "//cdn.7tv.app/emote/E1",
                            "files": [{"name": "2x.webp", "width": 56, "height": 56}]}}
                    }}],
                    "pulled": [{"key": "emotes", "old_value": {"id": "E2", "name": "GoneEmote"}}],
                    "updated": [{"key": "emotes",
                        "old_value": {"id": "E3", "name": "OldName"},
                        "value": {"id": "E3", "name": "NewName", "flags": 1,
                            "data": {"host": {"url": "//cdn.7tv.app/emote/E3",
                                "files": [{"name": "2x.webp", "width": 32, "height": 32}]}}}}]
                }
            }
        });
        let upd = parse_emote_set_update(&env).expect("parsed");
        assert_eq!(upd.changes.len(), 3);
        match &upd.changes[0] {
            SetChange::Added(e) => {
                assert_eq!(e.name, "NewEmote");
                assert_eq!(e.url, "https://cdn.7tv.app/emote/E1/2x.webp");
                assert!(!e.zero_width);
            }
            other => panic!("unexpected {other:?}"),
        }
        assert!(matches!(
            &upd.changes[1],
            SetChange::Removed { id, name } if id == "E2" && name == "GoneEmote"
        ));
        match &upd.changes[2] {
            SetChange::Updated {
                id,
                old_name,
                emote,
            } => {
                assert_eq!(id, "E3");
                assert_eq!(old_name, "OldName");
                assert_eq!(emote.name, "NewName");
                assert!(emote.zero_width);
            }
            other => panic!("unexpected {other:?}"),
        }
    }
}
