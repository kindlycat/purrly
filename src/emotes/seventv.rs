//! 7TV emotes: fetch global and per-channel emote sets (cached on disk by
//! `emotes::load_set`).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use anyhow::Result;
use gpui_kit::http_client::HttpClient;
use serde::Deserialize;

use crate::emotes::{self, Emote};
use crate::net::retry::{NotThere, missing_is_empty};
use crate::net::ws;

const API_GLOBAL: &str = "https://7tv.io/v3/emote-sets/global";
const API_SET: &str = "https://7tv.io/v3/emote-sets/";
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

#[derive(Debug, Default, Deserialize)]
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
    emotes::load_set("7tv_global.json", move || {
        let http = http.clone();
        async move {
            let set: SevenTvEmoteSet = emotes::get_json(&http, API_GLOBAL).await?;
            Ok(parse_emotes(set))
        }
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
    emotes::load_set(&file, move || {
        let (http, url) = (http.clone(), url.clone());
        async move {
            let user: SevenTvUser = missing_is_empty(emotes::get_json(&http, &url).await)?;
            Ok(user.emote_set.map(parse_emotes).unwrap_or_default())
        }
    })
    .await
}

/// The 7TV emote set id of the global emote set (for live updates).
pub async fn global_set_id(http: &Arc<dyn HttpClient>) -> Result<String> {
    // The same for every tab.
    static ID: OnceLock<String> = OnceLock::new();
    if let Some(id) = ID.get() {
        return Ok(id.clone());
    }
    let set: SevenTvEmoteSet = emotes::get_json(http, API_GLOBAL).await?;
    if set.id.is_empty() {
        return Err(NotThere("global 7TV emote set has no id".into()).into());
    }
    Ok(ID.get_or_init(|| set.id).clone())
}

/// The 7TV emote set id of a Twitch channel (for live updates).
pub async fn channel_set_id(http: &Arc<dyn HttpClient>, twitch_user_id: &str) -> Result<String> {
    let url = format!("{API_USER}{twitch_user_id}");
    let user: SevenTvUser = emotes::get_json(http, &url).await?;
    user.emote_set
        .and_then(|s| (!s.id.is_empty()).then_some(s.id))
        .ok_or_else(|| NotThere(format!("no 7TV emote set for {twitch_user_id}")).into())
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

impl SetUpdate {
    /// Makes the changes in the set's list of emotes.
    fn apply_to(&self, emotes: &mut Vec<Emote>) {
        for change in &self.changes {
            match change {
                SetChange::Added(emote) | SetChange::Updated { emote, .. } => {
                    match emotes.iter_mut().find(|e| e.id == emote.id) {
                        Some(slot) => *slot = emote.clone(),
                        None => emotes.push(emote.clone()),
                    }
                }
                SetChange::Removed { id, .. } => emotes.retain(|e| e.id != *id),
            }
        }
    }
}

/// The 7TV EventAPI opcodes (<https://7tv.app/api/docs>). Resuming a session is
/// documented too, but the server refuses it.
const OP_DISPATCH: u64 = 0;
const OP_HELLO: u64 = 1;
const OP_RECONNECT: u64 = 4;
const OP_END_OF_STREAM: u64 = 7;
const OP_SUBSCRIBE: u64 = 35;
const OP_UNSUBSCRIBE: u64 = 36;

const EVENTS_URL: &str = "wss://events.7tv.io/v3";

/// Changes made while there was no connection for longer than this are looked
/// up. The server ends every connection after about an hour, which leaves only
/// a short gap.
const MAX_GAP: Duration = Duration::from_secs(30);

/// How long looking them up may take.
const REFRESH_TIMEOUT: Duration = Duration::from_secs(20);

/// A tab's interest in emote sets; dropping it ends it.
pub struct SetWatch {
    id: u64,
    commands: async_channel::Sender<Command>,
    pub updates: async_channel::Receiver<Arc<SetUpdate>>,
}

impl Drop for SetWatch {
    fn drop(&mut self) {
        let _ = self.commands.try_send(Command::Leave(self.id));
    }
}

enum Command {
    Watch(Watcher),
    /// Ends the interest with this id.
    Leave(u64),
}

struct Watcher {
    id: u64,
    /// 7TV emote set ids, each with the file the set is saved in.
    sets: Vec<(String, String)>,
    updates: async_channel::Sender<Arc<SetUpdate>>,
}

/// Follows live changes of `sets` (7TV emote set ids, each with the file the
/// set is saved in) over one connection shared by all tabs. The changes are
/// saved to the files too.
pub fn watch_sets(http: &Arc<dyn HttpClient>, sets: Vec<(String, String)>) -> SetWatch {
    static COMMANDS: OnceLock<async_channel::Sender<Command>> = OnceLock::new();
    static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let commands = COMMANDS.get_or_init(|| {
        let (tx, rx) = async_channel::unbounded();
        smol::spawn(events_loop(http.clone(), rx)).detach();
        tx
    });
    let id = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let (tx, updates) = async_channel::unbounded();
    let _ = commands.try_send(Command::Watch(Watcher {
        id,
        sets,
        updates: tx,
    }));
    SetWatch {
        id,
        commands: commands.clone(),
        updates,
    }
}

/// 7TV emote set ids, each with the files the set is saved in: one for every
/// channel that uses it.
type FollowedSets = BTreeMap<String, BTreeSet<String>>;

/// Everyone following emote sets.
#[derive(Default)]
struct Watchers(Vec<Watcher>);

impl Watchers {
    fn apply(&mut self, command: Command) {
        match command {
            Command::Watch(watcher) => self.0.push(watcher),
            Command::Leave(id) => self.0.retain(|w| w.id != id),
        }
    }

    fn sets(&self) -> FollowedSets {
        let mut sets = FollowedSets::new();
        for (id, file) in self.0.iter().flat_map(|w| &w.sets) {
            sets.entry(id.clone()).or_default().insert(file.clone());
        }
        sets
    }

    /// Passes an update on to those following its set.
    fn dispatch(&self, update: SetUpdate) {
        let update = Arc::new(update);
        for watcher in &self.0 {
            if watcher.sets.iter().any(|(id, _)| *id == update.set_id) {
                // Fails only for a tab that is just closing.
                let _ = watcher.updates.try_send(update.clone());
            }
        }
    }
}

/// Keeps a connection open while there is someone to follow sets for.
async fn events_loop(http: Arc<dyn HttpClient>, commands: async_channel::Receiver<Command>) {
    let mut watchers = Watchers::default();
    let mut backoff = ws::Backoff::new();
    // When the last connection was lost.
    let mut lost = None;
    loop {
        while watchers.0.is_empty() {
            let Ok(command) = commands.recv().await else {
                return;
            };
            watchers.apply(command);
            lost = None;
        }
        let started = Instant::now();
        if events_session(&http, &mut watchers, &commands, lost).await {
            lost = Some(std::time::SystemTime::now());
        }
        if !watchers.0.is_empty() {
            backoff.wait(started).await;
        }
    }
}

/// Follows the sets of `watchers` until the connection is lost or nobody is
/// left. Returns whether there was a connection.
async fn events_session(
    http: &Arc<dyn HttpClient>,
    watchers: &mut Watchers,
    commands: &async_channel::Receiver<Command>,
    lost: Option<std::time::SystemTime>,
) -> bool {
    let url = crate::net::proxy::ws_rewrite(EVENTS_URL).unwrap_or_else(|| EVENTS_URL.to_string());
    let Some(mut ws) = ws::connect(&url).await else {
        return false;
    };
    // The first message must be HELLO: `{op: 1, d: {heartbeat_interval, ..}}`.
    let heartbeat_ms = match ws.read_json().await {
        Some(v) if v["op"].as_u64() == Some(OP_HELLO) => v["d"]["heartbeat_interval"]
            .as_u64()
            .unwrap_or(45_000)
            .max(1000),
        _ => return false,
    };
    // The server sends heartbeats; a connection silent for three intervals is
    // dead.
    ws.set_silence_limit(Duration::from_millis(heartbeat_ms * 3));

    // Measured with the clock, which goes on while the computer sleeps.
    let mut refresh = lost.is_some_and(|at| at.elapsed().is_ok_and(|gap| gap > MAX_GAP));
    let mut subscribed = FollowedSets::new();
    loop {
        while let Ok(command) = commands.try_recv() {
            watchers.apply(command);
        }
        if watchers.0.is_empty() {
            return true;
        }
        let wanted = watchers.sets();
        for (op, set_id) in subscription_changes(&subscribed, &wanted) {
            let message = serde_json::json!({
                "op": op,
                "d": { "type": "emote_set.update", "condition": { "object_id": set_id } },
            });
            if !ws.send_json(&message).await {
                return true;
            }
        }
        subscribed = wanted;
        // Once subscribed, so that no change falls in between.
        if std::mem::take(&mut refresh) {
            smol::future::or(refresh_sets(http, &subscribed), async {
                smol::Timer::after(REFRESH_TIMEOUT).await;
            })
            .await;
        }

        let message = smol::future::or(async { Ok(ws.read_json().await) }, async {
            Err(commands.recv().await)
        })
        .await;
        match message {
            Ok(None) => return true,
            Ok(Some(v)) => match v["op"].as_u64() {
                Some(OP_DISPATCH) => {
                    if let Some(update) = parse_emote_set_update(&v) {
                        save_update(&update, &subscribed).await;
                        watchers.dispatch(update);
                    }
                }
                Some(OP_RECONNECT) | Some(OP_END_OF_STREAM) => return true,
                _ => {}
            },
            Err(Ok(command)) => watchers.apply(command),
            Err(Err(_)) => return true,
        }
    }
}

/// What to send to follow the sets `wanted` instead of `subscribed`, as an
/// operation and a set id. The server closes the connection on a repeated
/// subscription, and on the end of one it does not have: a set stays followed
/// while any channel uses it, whichever that is.
fn subscription_changes<'a>(
    subscribed: &'a FollowedSets,
    wanted: &'a FollowedSets,
) -> Vec<(u64, &'a str)> {
    let missing_in = |of: &'a FollowedSets, other: &'a FollowedSets| {
        of.keys().filter(|id| !other.contains_key(*id))
    };
    let new = missing_in(wanted, subscribed).map(|id| (OP_SUBSCRIBE, id.as_str()));
    let gone = missing_in(subscribed, wanted).map(|id| (OP_UNSUBSCRIBE, id.as_str()));
    new.chain(gone).collect()
}

/// Saves an update to its set's files. Done before the tabs hear about it, so
/// that a tab reading a file afterwards has the change too.
async fn save_update(update: &SetUpdate, sets: &FollowedSets) {
    let files = sets.get(&update.set_id).cloned().unwrap_or_default();
    let update = update.clone();
    smol::unblock(move || {
        for file in files {
            emotes::update_cached_set(&file, |emotes| update.apply_to(emotes));
        }
    })
    .await;
}

/// Loads the sets again; the tabs hear about those that changed.
async fn refresh_sets(http: &Arc<dyn HttpClient>, sets: &FollowedSets) {
    futures::future::join_all(sets.iter().map(|(id, files)| async move {
        let url = format!("{API_SET}{id}");
        if let Ok(set) = emotes::get_json::<SevenTvEmoteSet>(http, &url).await {
            let files = files.clone();
            smol::unblock(move || {
                let emotes = parse_emotes(set);
                for file in files {
                    emotes::replace_cached_set(&file, emotes.clone());
                }
            })
            .await;
        }
    }))
    .await;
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
    fn emote(id: &str, name: &str) -> Emote {
        Emote {
            id: id.into(),
            name: name.into(),
            url: String::new(),
            width: 0,
            height: 0,
            zero_width: false,
            source: None,
        }
    }

    #[test]
    fn updates_are_made_in_the_saved_set() {
        let mut emotes = vec![emote("1", "a"), emote("2", "b")];
        let update = SetUpdate {
            set_id: "set".into(),
            changes: vec![
                SetChange::Added(emote("3", "c")),
                SetChange::Added(emote("3", "c")),
                SetChange::Removed {
                    id: "1".into(),
                    name: "a".into(),
                },
                SetChange::Updated {
                    id: "2".into(),
                    old_name: "b".into(),
                    emote: emote("2", "renamed"),
                },
            ],
        };
        update.apply_to(&mut emotes);
        assert_eq!(emotes, [emote("2", "renamed"), emote("3", "c")]);
    }

    #[test]
    fn tabs_share_sets_and_get_only_their_updates() {
        let mut watchers = Watchers::default();
        let set = |id: &str| (id.to_string(), format!("{id}.json"));
        let mut watch = |id, sets| {
            let (updates, rx) = async_channel::unbounded();
            watchers.apply(Command::Watch(Watcher { id, sets, updates }));
            rx
        };
        let one = watch(1, vec![set("global"), set("a")]);
        let two = watch(2, vec![set("global"), set("b")]);
        let ids = |watchers: &Watchers| watchers.sets().into_keys().collect::<Vec<_>>();
        assert_eq!(ids(&watchers), ["a", "b", "global"]);
        let update = |id: &str| SetUpdate {
            set_id: id.into(),
            changes: Vec::new(),
        };
        watchers.dispatch(update("global"));
        watchers.dispatch(update("b"));
        assert_eq!((one.len(), two.len()), (1, 2));
        watchers.apply(Command::Leave(2));
        assert_eq!(ids(&watchers), ["a", "global"]);
    }

    #[test]
    fn a_set_of_two_channels_is_followed_once() {
        let watcher = |id, file: &str| {
            let sets = vec![("shared".to_string(), file.to_string())];
            let updates = async_channel::unbounded().0;
            Command::Watch(Watcher { id, sets, updates })
        };
        let mut watchers = Watchers::default();
        let nothing = watchers.sets();
        watchers.apply(watcher(1, "one.json"));
        let one = watchers.sets();
        assert_eq!(
            subscription_changes(&nothing, &one),
            [(OP_SUBSCRIBE, "shared")]
        );
        watchers.apply(watcher(2, "two.json"));
        let both = watchers.sets();
        assert_eq!(subscription_changes(&one, &both), []);
        // A change is saved for both channels.
        let files: Vec<_> = both["shared"].iter().collect();
        assert_eq!(files, ["one.json", "two.json"]);

        watchers.apply(Command::Leave(1));
        let other = watchers.sets();
        assert_eq!(subscription_changes(&both, &other), []);
        watchers.apply(Command::Leave(2));
        assert_eq!(
            subscription_changes(&other, &watchers.sets()),
            [(OP_UNSUBSCRIBE, "shared")]
        );
    }
}
