//! Third-party emotes (7TV, BTTV, FFZ): shared emote type and on-disk caches
//! for emote and badge indexes.

pub mod bttv;
pub mod effects;
pub mod emoji;
pub mod ffz;
pub mod seventv;

use std::collections::BTreeSet;
use std::future::Future;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use anyhow::{Context as _, Result};
use gpui_kit::http_client::{AsyncBody, HttpClient, Request, http};
use serde::{Deserialize, Serialize};

/// How long a cached emote/badge set is considered fresh before re-fetching.
const CACHE_TTL_SECS: u64 = 6 * 60 * 60;

/// Where an emote comes from (what the chat tooltip shows).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EmoteSource {
    #[serde(rename = "7tv")]
    SevenTv,
    #[serde(rename = "bttv")]
    Bttv,
    #[serde(rename = "ffz")]
    Ffz,
    /// A Twitch emote (global, channel, sub, ...).
    #[serde(rename = "twitch")]
    Twitch,
}

impl EmoteSource {
    /// The name shown in tooltips.
    pub fn label(self) -> &'static str {
        match self {
            EmoteSource::SevenTv => "7TV",
            EmoteSource::Bttv => "BetterTTV",
            EmoteSource::Ffz => "FrankerFaceZ",
            EmoteSource::Twitch => "Twitch",
        }
    }

    /// The tooltip's source line, given the Twitch emote's set (`None` for
    /// non-Twitch emotes and when the set is unknown): a Twitch emote shows
    /// as `Twitch Global` or `Twitch <channel>`.
    pub fn label_with_scope(self, scope: Option<&crate::twitch::TwitchEmoteScope>) -> String {
        match (self, scope) {
            (EmoteSource::Twitch, Some(crate::twitch::TwitchEmoteScope::Global)) => {
                "Twitch Global".to_string()
            }
            (EmoteSource::Twitch, Some(crate::twitch::TwitchEmoteScope::Channel(channel)))
                if !channel.is_empty() =>
            {
                format!("Twitch {channel}")
            }
            (source, _) => source.label().to_string(),
        }
    }
}

/// A third-party (7TV / BTTV / FFZ) emote as used by the chat renderer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Emote {
    pub id: String,
    pub name: String,
    /// Best image URL.
    pub url: String,
    /// Pixel size of the source image (used for its display aspect ratio);
    /// 0 when unknown — displayed square.
    #[serde(default)]
    pub width: u32,
    #[serde(default)]
    pub height: u32,
    /// Zero-width emote: drawn over the preceding emote.
    #[serde(default)]
    pub zero_width: bool,
    /// Which service the emote comes from. Caches written before this field
    /// existed deserialize as `None`; the registry falls back to the URL.
    #[serde(default)]
    pub source: Option<EmoteSource>,
    /// Set when this is no emote but a code that changes the one next to it.
    #[serde(default)]
    pub effect: Option<effects::EffectCode>,
}

impl Emote {
    /// The emote's source: the recorded one, or the one implied by its image
    /// URL for old caches.
    pub fn source(&self) -> EmoteSource {
        self.source.unwrap_or_else(|| source_from_url(&self.url))
    }
}

/// Guesses the emote source from its image host (for caches written before
/// the source was recorded).
pub fn source_from_url(url: &str) -> EmoteSource {
    if url.contains("7tv.app") {
        EmoteSource::SevenTv
    } else if url.contains("betterttv") {
        EmoteSource::Bttv
    } else if url.contains("frankerfacez") {
        EmoteSource::Ffz
    } else {
        EmoteSource::Twitch
    }
}

#[derive(Serialize, Deserialize)]
struct CacheFile {
    fetched_at: u64,
    emotes: Vec<Emote>,
}

/// Directory holding the cached emote sets (`*.json`) and images (`img/`).
pub fn cache_dir() -> PathBuf {
    crate::config::data_dir().join("Purrly").join("emotes")
}

/// Makes the next load of every emote set, badge set and image fetch it again.
/// What is on disk is shown until something newer is there.
pub fn renew_all() {
    crate::images::cache::renew_images();
    if let Ok(mut loaded) = LOADED_THIS_RUN.lock() {
        loaded.clear();
    }
}

fn read_cache(path: &PathBuf) -> Option<CacheFile> {
    let bytes = std::fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// The cached emote set (`file_name`) regardless of its age, if it is on disk.
/// Synchronous, so the UI can use cached emotes before any network call.
pub fn cached_set(file_name: &str) -> Vec<Emote> {
    read_cache(&cache_dir().join(file_name))
        .map(|c| c.emotes)
        .unwrap_or_default()
}

/// Held while a cached set is changed, so that no change is lost to another one
/// made at the same time.
fn cache_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

fn write_cache(path: &std::path::Path, emotes: &[Emote]) {
    let file = CacheFile {
        fetched_at: crate::time::now_secs(),
        emotes: emotes.to_vec(),
    };
    if let Ok(bytes) = serde_json::to_vec(&file) {
        let _ = crate::images::cache::write_whole(path, &bytes);
    }
}

/// Applies a live change to a cached emote set (`file_name`, e.g.
/// `7tv_global.json`): reads the cached set, lets `f` mutate its emote list
/// and writes it back. Does nothing when the set is not cached.
pub fn update_cached_set(file_name: &str, f: impl FnOnce(&mut Vec<Emote>)) {
    update_set_at(&cache_dir().join(file_name), f);
}

fn update_set_at(path: &PathBuf, f: impl FnOnce(&mut Vec<Emote>)) {
    let _guard = cache_lock();
    let Some(mut cache) = read_cache(path) else {
        return;
    };
    f(&mut cache.emotes);
    if let Ok(bytes) = serde_json::to_vec(&cache) {
        let _ = crate::images::cache::write_whole(path, &bytes);
    }
}

/// Saves a newly loaded emote set, telling the tabs if it changed.
pub fn replace_cached_set(file_name: &str, emotes: Vec<Emote>) {
    let path = cache_dir().join(file_name);
    let _guard = cache_lock();
    let changed = read_cache(&path).is_none_or(|old| old.emotes != emotes);
    write_cache(&path, &emotes);
    if changed {
        notify_cache_refreshed(file_name);
    }
}

/// The user ids saved in `file_name`; none if it is not on disk.
fn cached_users(file_name: &str) -> BTreeSet<u64> {
    std::fs::read(cache_dir().join(file_name))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// Saves newly loaded user ids, telling the tabs if they changed.
fn replace_cached_users(file_name: &str, users: &BTreeSet<u64>) {
    if cached_users(file_name) == *users {
        return;
    }
    if let Ok(bytes) = serde_json::to_vec(users) {
        let _ = crate::images::cache::write_whole(&cache_dir().join(file_name), &bytes);
        notify_cache_refreshed(file_name);
    }
}

fn is_fresh(cache: &CacheFile) -> bool {
    crate::time::now_secs().saturating_sub(cache.fetched_at) < CACHE_TTL_SECS
}

/// Subscribers notified (by cache file name) when a background refresh has
/// changed an emote or badge set on disk, so open tabs can re-install their
/// registry without a restart.
fn refresh_listeners() -> &'static std::sync::Mutex<Vec<async_channel::Sender<String>>> {
    static LISTENERS: std::sync::OnceLock<std::sync::Mutex<Vec<async_channel::Sender<String>>>> =
        std::sync::OnceLock::new();
    LISTENERS.get_or_init(|| std::sync::Mutex::new(Vec::new()))
}

/// Subscribes to cache-refresh notifications (the refreshed set's file name).
pub fn on_cache_refreshed() -> async_channel::Receiver<String> {
    let (tx, rx) = async_channel::unbounded();
    if let Ok(mut list) = refresh_listeners().lock() {
        list.push(tx);
    }
    rx
}

fn notify_cache_refreshed(file_name: &str) {
    if let Ok(mut list) = refresh_listeners().lock() {
        list.retain(|tx| tx.try_send(file_name.to_string()).is_ok());
    }
}

/// The cache files read since the start, or since [`renew_all`].
static LOADED_THIS_RUN: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

/// First time `file_name` is read this run? Used to force a background
/// refresh on startup so newly added emotes/badges are picked up even when
/// the on-disk cache is still within its TTL.
fn first_read_this_run(file_name: &str) -> bool {
    LOADED_THIS_RUN
        .lock()
        .map(|mut set| set.insert(file_name.to_string()))
        .unwrap_or(false)
}

/// Fetches the set `file_name` again in the background and hands it to `save`,
/// unless that is already under way. Repeated until there is an answer: the set
/// on disk may be old.
fn refresh<T, F, Fut>(file_name: &str, fetch: F, save: impl FnOnce(&str, T) + Send + 'static)
where
    T: Send + 'static,
    F: Fn() -> Fut + Send + 'static,
    Fut: Future<Output = Result<T>> + Send + 'static,
{
    static UNDER_WAY: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
    let under_way = || UNDER_WAY.lock().unwrap_or_else(|e| e.into_inner());
    if !under_way().insert(file_name.to_string()) {
        return;
    }
    let name = file_name.to_string();
    smol::spawn(async move {
        let fetched = crate::net::retry::retry(fetch, || true).await;
        under_way().remove(&name);
        if let Some(set) = fetched {
            save(&name, set);
        }
    })
    .detach();
}

/// Cached Twitch badge sets (`*.badges.json`): the global set and one per
/// channel, so badges render before the badge API call finishes.
#[derive(Serialize, Deserialize)]
struct BadgeCacheFile {
    fetched_at: u64,
    sets: Vec<crate::twitch::BadgeSet>,
}

/// The cache file of the badge sets `name` (`global` or a broadcaster id).
pub fn badge_cache_file(name: &str) -> String {
    format!("{name}.badges.json")
}

fn badge_cache_path(file_name: &str) -> PathBuf {
    cache_dir().join(badge_cache_file(file_name))
}

/// The cached badge sets (`file_name`: `global` or a broadcaster id),
/// regardless of age, if they are on disk.
pub fn cached_badges(file_name: &str) -> Vec<crate::twitch::BadgeSet> {
    std::fs::read(badge_cache_path(file_name))
        .ok()
        .and_then(|b| serde_json::from_slice::<BadgeCacheFile>(&b).ok())
        .map(|c| c.sets)
        .unwrap_or_default()
}

pub fn write_badges(file_name: &str, sets: &[crate::twitch::BadgeSet]) {
    let path = badge_cache_path(file_name);
    let file = BadgeCacheFile {
        fetched_at: crate::time::now_secs(),
        sets: sets.to_vec(),
    };
    if let Ok(bytes) = serde_json::to_vec(&file) {
        let _ = crate::images::cache::write_whole(&path, &bytes);
    }
}

/// Returns the badge sets: the cached copy immediately when present,
/// refreshing in the background when stale (same scheme as emote sets).
pub async fn load_badges<F, Fut>(file_name: &str, fetch: F) -> Result<Vec<crate::twitch::BadgeSet>>
where
    F: Fn() -> Fut + Send + 'static,
    Fut: Future<Output = Result<Vec<crate::twitch::BadgeSet>>> + Send + 'static,
{
    let path = badge_cache_path(file_name);
    let cached = std::fs::read(&path)
        .ok()
        .and_then(|b| serde_json::from_slice::<BadgeCacheFile>(&b).ok());
    if let Some(cache) = &cached {
        let fresh = crate::time::now_secs().saturating_sub(cache.fetched_at) < CACHE_TTL_SECS;
        // Refresh in the background when the TTL expired, and also the first
        // time a set is read this run (startup check for new emotes).
        if first_read_this_run(&badge_cache_file(file_name)) || !fresh {
            let name = file_name.to_string();
            let old = cache.sets.clone();
            refresh(&badge_cache_file(file_name), fetch, move |file, sets| {
                write_badges(&name, &sets);
                if sets != old {
                    notify_cache_refreshed(file);
                }
            });
        }
        return Ok(cache.sets.clone());
    }
    let sets = fetch().await?;
    write_badges(file_name, &sets);
    Ok(sets)
}

/// Returns the emote set: the cached copy immediately when present (so the
/// UI never waits on the network), refreshing in the background when it is
/// stale (and whenever the cache is present on startup, so newly added
/// emotes are picked up). With no cache at all the fetch is awaited.
pub async fn load_set<F, Fut>(file_name: &str, fetch: F) -> Result<Vec<Emote>>
where
    F: Fn() -> Fut + Send + 'static,
    Fut: Future<Output = Result<Vec<Emote>>> + Send + 'static,
{
    let cache_path = cache_dir().join(file_name);
    let cached = read_cache(&cache_path);
    if let Some(cache) = &cached {
        // Serve the cached copy immediately; refresh in the background when
        // the TTL expired — and the first time a set is read this run
        // (startup check for new emotes) — so new emotes appear without
        // waiting on the network.
        if first_read_this_run(file_name) || !is_fresh(cache) {
            refresh(file_name, fetch, replace_cached_set);
        }
        return Ok(cache.emotes.clone());
    }
    let emotes = fetch().await?;
    let _guard = cache_lock();
    write_cache(&cache_path, &emotes);
    Ok(emotes)
}

/// GETs `url` and parses the JSON response.
/// The answer is parsed on a background thread.
pub async fn get_json<T: serde::de::DeserializeOwned + Send + 'static>(
    http: &Arc<dyn HttpClient>,
    url: &str,
) -> Result<T> {
    let req = Request::builder()
        .method(http::Method::GET)
        .uri(url)
        .header("User-Agent", concat!("purrly/", env!("CARGO_PKG_VERSION")))
        .body(AsyncBody::empty())?;
    let resp = http.send(req).await?;
    let status = resp.status();
    let mut body = resp.into_body();
    use futures_lite::io::AsyncReadExt as _;
    let mut bytes = Vec::new();
    body.read_to_end(&mut bytes).await?;
    if !status.is_success() {
        let text = String::from_utf8_lossy(&bytes[..bytes.len().min(200)]);
        let body = format!("{text} ({url})");
        return Err(crate::net::retry::StatusError { status, body }.into());
    }
    smol::unblock(move || serde_json::from_slice(&bytes))
        .await
        .with_context(|| format!("bad json from {url}"))
}

#[cfg(test)]
mod tests {
    use super::{EmoteSource, refresh, source_from_url};
    use crate::twitch::TwitchEmoteScope;

    #[test]
    fn a_set_is_refreshed_once_at_a_time() {
        let (answer, answers) = async_channel::unbounded::<u8>();
        let (save, saved) = async_channel::unbounded();
        let start = || {
            let (answers, save) = (answers.clone(), save.clone());
            let fetch = move || {
                let answers = answers.clone();
                async move { Ok(answers.recv().await?) }
            };
            refresh("refresh-test.json", fetch, move |file, set| {
                save.try_send((file.to_string(), set)).unwrap();
            });
        };
        let next = || smol::block_on(saved.recv()).unwrap();
        start();
        start();
        answer.try_send(1).unwrap();
        assert_eq!(next(), ("refresh-test.json".to_string(), 1));
        // The second one did not start, and a new one does.
        start();
        answer.try_send(2).unwrap();
        assert_eq!(next().1, 2);
        assert!(saved.is_empty() && answer.is_empty());
    }

    #[test]
    fn twitch_label_names_its_emote_set() {
        assert_eq!(
            EmoteSource::Twitch.label_with_scope(Some(&TwitchEmoteScope::Global)),
            "Twitch Global"
        );
        assert_eq!(
            EmoteSource::Twitch.label_with_scope(Some(&TwitchEmoteScope::Channel("xqc".into()))),
            "Twitch xqc"
        );
        // Unknown set (or non-Twitch source): the plain source name.
        assert_eq!(EmoteSource::Twitch.label_with_scope(None), "Twitch");
        assert_eq!(
            EmoteSource::Twitch.label_with_scope(Some(&TwitchEmoteScope::Channel(String::new()))),
            "Twitch"
        );
        assert_eq!(
            EmoteSource::SevenTv.label_with_scope(Some(&TwitchEmoteScope::Global)),
            "7TV"
        );
        assert_eq!(EmoteSource::Bttv.label_with_scope(None), "BetterTTV");
        assert_eq!(EmoteSource::Ffz.label_with_scope(None), "FrankerFaceZ");
    }

    #[test]
    fn guesses_source_from_image_host() {
        assert_eq!(
            source_from_url("https://cdn.7tv.app/emote/1/2x.webp"),
            EmoteSource::SevenTv
        );
        assert_eq!(
            source_from_url("https://cdn.betterttv.net/emote/1/2x.webp"),
            EmoteSource::Bttv
        );
        assert_eq!(
            source_from_url("https://cdn.frankerfacez.com/emote/1/2"),
            EmoteSource::Ffz
        );
        assert_eq!(
            source_from_url("https://static-cdn.jtvnw.net/emoticons/v2/1/default/dark/2.0"),
            EmoteSource::Twitch
        );
    }
}
