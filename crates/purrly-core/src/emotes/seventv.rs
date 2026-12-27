//! 7TV emotes: fetch global and per-channel emote sets (cached on disk by
//! `emotes::load_set`).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use anyhow::Result;
use http_client::HttpClient;
use serde::Deserialize;

use crate::emotes::{self, Emote};
use crate::net::retry::{NotThere, Retryable as _, missing_is_empty};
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

/// The Twitch connection of a 7TV user.
#[derive(Debug, Default, Deserialize)]
struct SevenTvUser {
    #[serde(default)]
    emote_set: Option<SevenTvEmoteSet>,
    #[serde(default)]
    user: Option<SevenTvAccount>,
}

#[derive(Debug, Default, Deserialize)]
struct SevenTvAccount {
    #[serde(default)]
    id: String,
    #[serde(default)]
    connections: Option<Vec<SevenTvConnection>>,
}

#[derive(Debug, Default, Deserialize)]
struct SevenTvConnection {
    #[serde(default)]
    id: String,
    #[serde(default)]
    platform: String,
}

impl SevenTvUser {
    /// What to follow for the Twitch channel `twitch_user_id`: its emote set,
    /// and which set that is.
    fn topics(&self, twitch_user_id: &str) -> Vec<Topic> {
        let set = self.emote_set.as_ref().filter(|set| !set.id.is_empty());
        let set = set.map(|set| Topic::Set(set.id.clone()));
        let user = self.user.as_ref().filter(|user| !user.id.is_empty());
        let user = user.and_then(|user| {
            let mut connections = user.connections.iter().flatten();
            Some(Topic::User {
                id: user.id.clone(),
                connection: connections
                    .position(|c| c.platform == "TWITCH" && c.id == twitch_user_id)?,
                twitch_id: twitch_user_id.to_string(),
            })
        });
        set.into_iter().chain(user).collect()
    }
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
        effect: None,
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

/// The file with the emotes of a Twitch channel.
pub fn channel_file(twitch_user_id: &str) -> String {
    format!("7tv_user_{twitch_user_id}.json")
}

pub async fn channel_emotes(
    http: &Arc<dyn HttpClient>,
    twitch_user_id: &str,
) -> Result<Vec<Emote>> {
    let file = channel_file(twitch_user_id);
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

/// What to follow for live updates of the global emote set.
pub async fn global_topics(http: &Arc<dyn HttpClient>) -> Result<Vec<Topic>> {
    Ok(vec![Topic::Set(global_set_id(http).await?)])
}

async fn global_set_id(http: &Arc<dyn HttpClient>) -> Result<String> {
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

/// What to follow for live updates of the emotes of a Twitch channel.
pub async fn channel_topics(
    http: &Arc<dyn HttpClient>,
    twitch_user_id: &str,
) -> Result<Vec<Topic>> {
    let url = format!("{API_USER}{twitch_user_id}");
    let user: SevenTvUser = emotes::get_json(http, &url).await?;
    Ok(user.topics(twitch_user_id))
}

// ── 7TV EventAPI (WebSocket) — live emote set updates ────────────────────

/// Something that 7TV tells the changes of.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Topic {
    /// The emotes of the set with this id.
    Set(String),
    /// Which emote set a channel uses: its owner may switch to another one.
    User {
        /// The id of the 7TV user.
        id: String,
        /// The position of the channel among the accounts the user connected.
        connection: usize,
        twitch_id: String,
    },
}

impl Topic {
    /// The event type, and the id of what it is about.
    fn subscription(&self) -> (&'static str, &str) {
        match self {
            Self::Set(id) => ("emote_set.update", id),
            Self::User { id, .. } => ("user.update", id),
        }
    }
}

/// A channel uses another emote set.
#[derive(Debug, PartialEq, Eq)]
struct SetSwitch {
    /// The file with the emotes of the channel.
    file: String,
    /// The new set; `None` when it has none now.
    set_id: Option<String>,
}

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
    /// Whether an emote is gone or has another name. It may have hidden another
    /// one with its name, so the saved sets are to be installed again.
    pub fn removes_any(&self) -> bool {
        let added = |change: &SetChange| matches!(change, SetChange::Added(_));
        !self.changes.iter().all(added)
    }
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
    /// What to follow, each with the file the emotes are saved in.
    topics: Vec<(Topic, String)>,
    updates: async_channel::Sender<Arc<SetUpdate>>,
}

/// Follows live changes of `topics` (each with the file the emotes are saved
/// in) over one connection shared by all tabs. The changes are saved to the
/// files too. A switch to another set is only saved, which tells the tabs.
pub fn watch(http: &Arc<dyn HttpClient>, topics: Vec<(Topic, String)>) -> SetWatch {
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
        topics,
        updates: tx,
    }));
    SetWatch {
        id,
        commands: commands.clone(),
        updates,
    }
}

/// What is followed, each with the files the emotes are saved in: one for every
/// channel that uses the set.
type Followed = BTreeMap<Topic, BTreeSet<String>>;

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

    fn topics(&self) -> Followed {
        let mut topics = Followed::new();
        for (topic, file) in self.0.iter().flat_map(|w| &w.topics) {
            let files = topics.entry(topic.clone()).or_default();
            files.insert(file.clone());
        }
        topics
    }

    /// Follows the new set of a channel instead of the one before.
    fn switch(&mut self, switch: &SetSwitch) {
        for watcher in &mut self.0 {
            if !watcher.topics.iter().any(|(_, file)| *file == switch.file) {
                continue;
            }
            watcher
                .topics
                .retain(|(topic, file)| *file != switch.file || !matches!(topic, Topic::Set(_)));
            if let Some(id) = &switch.set_id {
                let topic = Topic::Set(id.clone());
                watcher.topics.push((topic, switch.file.clone()));
            }
        }
    }

    /// Passes an update on to those following its set.
    fn dispatch(&self, update: SetUpdate) {
        let topic = Topic::Set(update.set_id.clone());
        let update = Arc::new(update);
        for watcher in &self.0 {
            if watcher.topics.iter().any(|(t, _)| *t == topic) {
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
    let mut subscribed = Followed::new();
    let mut switches: Vec<SetSwitch> = Vec::new();
    loop {
        while let Ok(command) = commands.try_recv() {
            watchers.apply(command);
        }
        if watchers.0.is_empty() {
            return true;
        }
        for switch in &switches {
            watchers.switch(switch);
        }
        let wanted = watchers.topics();
        for (op, (event, id)) in subscription_changes(&subscribed, &wanted) {
            let message = serde_json::json!({
                "op": op,
                "d": { "type": event, "condition": { "object_id": id } },
            });
            if !ws.send_json(&message).await {
                return true;
            }
        }
        subscribed = wanted;
        // Once subscribed, so that no change falls in between.
        if !switches.is_empty() {
            let load = std::mem::take(&mut switches);
            smol::future::or(load_switched(http, load), async {
                smol::Timer::after(REFRESH_TIMEOUT).await;
            })
            .await;
        }
        if std::mem::take(&mut refresh) {
            switches = smol::future::or(refresh_followed(http, &subscribed), async {
                smol::Timer::after(REFRESH_TIMEOUT).await;
                Vec::new()
            })
            .await;
            if !switches.is_empty() {
                continue;
            }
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
                    switches = parse_user_update(&v, &subscribed);
                }
                Some(OP_RECONNECT) | Some(OP_END_OF_STREAM) => return true,
                _ => {}
            },
            Err(Ok(command)) => watchers.apply(command),
            Err(Err(_)) => return true,
        }
    }
}

/// What to send to follow `wanted` instead of `subscribed`: operations and
/// what they are about. The server closes the connection on a repeated
/// subscription, and on the end of one it does not have: a set stays followed
/// while any channel uses it, whichever that is.
fn subscription_changes<'a>(
    subscribed: &'a Followed,
    wanted: &'a Followed,
) -> Vec<(u64, (&'static str, &'a str))> {
    // Two channels of one 7TV user need a single subscription to the user.
    let subscriptions = |followed: &'a Followed| -> BTreeSet<_> {
        followed.keys().map(Topic::subscription).collect()
    };
    let (subscribed, wanted) = (subscriptions(subscribed), subscriptions(wanted));
    let new = wanted.difference(&subscribed).map(|s| (OP_SUBSCRIBE, *s));
    let gone = subscribed.difference(&wanted).map(|s| (OP_UNSUBSCRIBE, *s));
    new.chain(gone).collect()
}

/// Saves an update to its set's files. Done before the tabs hear about it, so
/// that a tab reading a file afterwards has the change too.
async fn save_update(update: &SetUpdate, followed: &Followed) {
    let topic = Topic::Set(update.set_id.clone());
    let files = followed.get(&topic).cloned().unwrap_or_default();
    let update = update.clone();
    smol::unblock(move || {
        for file in files {
            emotes::update_cached_set(&file, |emotes| update.apply_to(emotes));
        }
    })
    .await;
}

/// Loads the followed sets again; the tabs hear about those that changed.
/// Returns the channels that use another set now.
async fn refresh_followed(http: &Arc<dyn HttpClient>, followed: &Followed) -> Vec<SetSwitch> {
    let sets = futures::future::join_all(followed.iter().map(|(topic, files)| async move {
        if let Topic::Set(id) = topic
            && let Ok(emotes) = load_set(http, id).await
        {
            save_set(files.iter().cloned().collect(), emotes).await;
        }
    }));
    let users = futures::future::join_all(followed.iter().map(|(topic, files)| async move {
        let Topic::User { twitch_id, .. } = topic else {
            return None;
        };
        let url = format!("{API_USER}{twitch_id}");
        let user: SevenTvUser = emotes::get_json(http, &url).await.ok()?;
        let set_id = user.emote_set.map(|set| set.id).filter(|id| !id.is_empty());
        let file = files.first()?.clone();
        let current = followed.iter().find_map(|(topic, files)| match topic {
            Topic::Set(id) if files.contains(&file) => Some(id),
            _ => None,
        });
        (current != set_id.as_ref()).then_some(SetSwitch { file, set_id })
    }));
    let (_, switches) = futures::join!(sets, users);
    switches.into_iter().flatten().collect()
}

async fn load_set(http: &Arc<dyn HttpClient>, id: &str) -> Result<Vec<Emote>> {
    let url = format!("{API_SET}{id}");
    let set: SevenTvEmoteSet = emotes::get_json(http, &url).await?;
    Ok(parse_emotes(set))
}

/// Saves the emotes of a set to `files`, which tells the tabs.
async fn save_set(files: Vec<String>, emotes: Vec<Emote>) {
    smol::unblock(move || {
        for file in files {
            emotes::replace_cached_set(&file, emotes.clone());
        }
    })
    .await;
}

/// Loads and saves the new sets of the channels that switched to another one.
async fn load_switched(http: &Arc<dyn HttpClient>, switches: Vec<SetSwitch>) {
    futures::future::join_all(switches.into_iter().map(|switch| async move {
        let emotes = match &switch.set_id {
            None => Vec::new(),
            Some(id) => loop {
                match load_set(http, id).await {
                    Ok(emotes) => break emotes,
                    Err(e) if !e.may_pass() => return,
                    // The caller gives up at some point.
                    Err(_) => smol::Timer::after(Duration::from_secs(2)).await,
                };
            },
        };
        save_set(vec![switch.file], emotes).await;
    }))
    .await;
}

/// The followed channels that use another emote set since the `user.update`
/// dispatch `v`.
fn parse_user_update(v: &serde_json::Value, followed: &Followed) -> Vec<SetSwitch> {
    let body = &v["d"]["body"];
    if v["d"]["type"].as_str() != Some("user.update") {
        return Vec::new();
    }
    let mut switches = Vec::new();
    for updated in body["updated"].as_array().into_iter().flatten() {
        if updated["key"].as_str() != Some("connections") {
            continue;
        }
        let mut changes = updated["value"].as_array().into_iter().flatten();
        let Some(set) = changes.rfind(|change| change["key"].as_str() == Some("emote_set")) else {
            continue;
        };
        for (topic, files) in followed {
            let Topic::User { id, connection, .. } = topic else {
                continue;
            };
            if body["id"].as_str() == Some(id)
                && updated["index"].as_u64() == Some(*connection as u64)
            {
                let set_id = set["value"]["id"].as_str().filter(|id| !id.is_empty());
                switches.extend(files.iter().map(|file| SetSwitch {
                    file: file.clone(),
                    set_id: set_id.map(String::from),
                }));
            }
        }
    }
    switches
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
            effect: None,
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
        let set = |id: &str| (Topic::Set(id.to_string()), format!("{id}.json"));
        let mut watch = |id, topics| {
            let (updates, rx) = async_channel::unbounded();
            watchers.apply(Command::Watch(Watcher {
                id,
                topics,
                updates,
            }));
            rx
        };
        let one = watch(1, vec![set("global"), set("a")]);
        let two = watch(2, vec![set("global"), set("b")]);
        let ids = |watchers: &Watchers| {
            let topics = watchers.topics().into_keys();
            let ids = topics.map(|topic| topic.subscription().1.to_string());
            ids.collect::<Vec<_>>()
        };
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
    fn a_switch_to_another_set_is_followed() {
        let user: SevenTvUser = serde_json::from_value(serde_json::json!({
            "id": "99",
            "emote_set": {"id": "OLD"},
            "user": {"id": "U1", "connections": [
                {"id": "7", "platform": "KICK"},
                {"id": "99", "platform": "TWITCH"},
            ]},
        }))
        .unwrap();
        let file = channel_file("99");
        let topics = user.topics("99").into_iter().map(|t| (t, file.clone()));
        let mut watchers = Watchers::default();
        watchers.apply(Command::Watch(Watcher {
            id: 1,
            topics: topics.collect(),
            updates: async_channel::unbounded().0,
        }));
        let before = watchers.topics();
        assert_eq!(before.len(), 2);

        let update = |index: u64, set: serde_json::Value| {
            serde_json::json!({"op": 0, "d": {"type": "user.update", "body": {
                "id": "U1",
                "updated": [{"key": "connections", "index": index, "value": [
                    {"key": "emote_set", "old_value": {"id": "OLD"}, "value": set},
                    {"key": "emote_set_id", "value": "ignored"},
                ]}],
            }}})
        };
        let new = serde_json::json!({"id": "NEW", "name": "Other"});
        // The Kick channel of the same user.
        assert_eq!(parse_user_update(&update(0, new.clone()), &before), []);
        let switches = parse_user_update(&update(1, new), &before);
        let set_id = Some("NEW".to_string());
        assert_eq!(switches, [SetSwitch { file, set_id }]);
        watchers.switch(&switches[0]);
        let after = watchers.topics();
        assert_eq!(
            subscription_changes(&before, &after),
            [
                (OP_SUBSCRIBE, ("emote_set.update", "NEW")),
                (OP_UNSUBSCRIBE, ("emote_set.update", "OLD")),
            ]
        );

        // Another channel of the same 7TV user needs no subscription of its own.
        let mut two = after.clone();
        let other = Topic::User {
            id: "U1".into(),
            connection: 0,
            twitch_id: "7".into(),
        };
        two.insert(other, BTreeSet::from([channel_file("7")]));
        assert_eq!(subscription_changes(&after, &two), []);

        // No set at all: only the user stays followed.
        let none = parse_user_update(&update(1, serde_json::Value::Null), &after);
        assert_eq!(none[0].set_id, None);
        watchers.switch(&none[0]);
        assert_eq!(watchers.topics().len(), 1);
    }

    #[test]
    fn a_set_of_two_channels_is_followed_once() {
        let watcher = |id, file: &str| {
            let topics = vec![(Topic::Set("shared".into()), file.to_string())];
            let updates = async_channel::unbounded().0;
            Command::Watch(Watcher {
                id,
                topics,
                updates,
            })
        };
        let shared = Topic::Set("shared".into());
        let mut watchers = Watchers::default();
        let nothing = watchers.topics();
        watchers.apply(watcher(1, "one.json"));
        let one = watchers.topics();
        assert_eq!(
            subscription_changes(&nothing, &one),
            [(OP_SUBSCRIBE, shared.subscription())]
        );
        watchers.apply(watcher(2, "two.json"));
        let both = watchers.topics();
        assert_eq!(subscription_changes(&one, &both), []);
        // A change is saved for both channels.
        let files: Vec<_> = both[&shared].iter().collect();
        assert_eq!(files, ["one.json", "two.json"]);

        watchers.apply(Command::Leave(1));
        let other = watchers.topics();
        assert_eq!(subscription_changes(&both, &other), []);
        watchers.apply(Command::Leave(2));
        assert_eq!(
            subscription_changes(&other, &watchers.topics()),
            [(OP_UNSUBSCRIBE, shared.subscription())]
        );
    }
}
