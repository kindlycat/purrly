//! Third-party emotes (7TV, BTTV, FFZ): shared emote type and on-disk caches
//! for emote and badge indexes.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result, anyhow};
use gpui_kit::http_client::{AsyncBody, HttpClient, Request, http};
use serde::{Deserialize, Serialize};

/// How long a cached emote/badge set is considered fresh before re-fetching.
const CACHE_TTL_SECS: u64 = 6 * 60 * 60;

/// A third-party (7TV / BTTV / FFZ) emote as used by the chat renderer.
#[derive(Debug, Clone, Serialize, Deserialize)]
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
}

#[derive(Serialize, Deserialize)]
struct CacheFile {
    fetched_at: u64,
    emotes: Vec<Emote>,
}

pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Directory holding the cached emote sets (`*.json`) and images (`img/`).
pub fn cache_dir() -> PathBuf {
    crate::config::data_dir().join("Purrly").join("emotes")
}

/// Drops the cached emote sets and images, so the next load refetches them.
pub fn clear_cache() {
    crate::image_cache::clear_cache();
    for dir in [cache_dir()] {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file() {
                let _ = std::fs::remove_file(path);
            }
        }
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

fn write_cache(path: &PathBuf, emotes: &[Emote]) {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let file = CacheFile {
        fetched_at: now_secs(),
        emotes: emotes.to_vec(),
    };
    if let Ok(bytes) = serde_json::to_vec(&file) {
        let _ = std::fs::write(path, bytes);
    }
}

/// Applies a live change to a cached emote set (`file_name`, e.g.
/// `7tv_global.json`): reads the cached set, lets `f` mutate its emote list
/// and writes it back. Does nothing when the set is not cached.
pub fn update_cached_set(file_name: &str, f: impl FnOnce(&mut Vec<Emote>)) {
    let path = cache_dir().join(file_name);
    let Some(mut cache) = read_cache(&path) else {
        return;
    };
    f(&mut cache.emotes);
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(bytes) = serde_json::to_vec(&cache) {
        let _ = std::fs::write(&path, bytes);
    }
}

fn is_fresh(cache: &CacheFile) -> bool {
    now_secs().saturating_sub(cache.fetched_at) < CACHE_TTL_SECS
}

/// Subscribers notified (by cache file name) when a background refresh has
/// updated an emote or badge set on disk, so open tabs can re-install their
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

/// First time `file_name` is read this run? Used to force a background
/// refresh on startup so newly added emotes/badges are picked up even when
/// the on-disk cache is still within its TTL.
fn first_read_this_run(file_name: &str) -> bool {
    use std::sync::Mutex;
    static SEEN: std::sync::OnceLock<Mutex<std::collections::HashSet<String>>> =
        std::sync::OnceLock::new();
    let seen = SEEN.get_or_init(|| Mutex::new(std::collections::HashSet::new()));
    seen.lock()
        .map(|mut set| set.insert(file_name.to_string()))
        .unwrap_or(false)
}

/// Cached Twitch badge sets (`*.badges.json`): the global set and one per
/// channel, so badges render before the badge API call finishes.
#[derive(Serialize, Deserialize)]
struct BadgeCacheFile {
    fetched_at: u64,
    sets: Vec<crate::twitch::BadgeSet>,
}

fn badge_cache_path(file_name: &str) -> PathBuf {
    cache_dir().join(format!("{file_name}.badges.json"))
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
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let file = BadgeCacheFile {
        fetched_at: now_secs(),
        sets: sets.to_vec(),
    };
    if let Ok(bytes) = serde_json::to_vec(&file) {
        let _ = std::fs::write(path, bytes);
    }
}

/// Returns the badge sets: the cached copy immediately when present,
/// refreshing in the background when stale (same scheme as emote sets).
pub async fn load_badges<F, Fut>(file_name: &str, fetch: F) -> Result<Vec<crate::twitch::BadgeSet>>
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: std::future::Future<Output = Result<Vec<crate::twitch::BadgeSet>>> + Send + 'static,
{
    let path = badge_cache_path(file_name);
    let cached = std::fs::read(&path)
        .ok()
        .and_then(|b| serde_json::from_slice::<BadgeCacheFile>(&b).ok());
    if let Some(cache) = &cached {
        let fresh = now_secs().saturating_sub(cache.fetched_at) < CACHE_TTL_SECS;
        // Refresh in the background when the TTL expired, and also the first
        // time a set is read this run (startup check for new emotes).
        if !fresh || first_read_this_run(file_name) {
            let name = file_name.to_string();
            smol::spawn(async move {
                if let Ok(sets) = fetch().await {
                    write_badges(&name, &sets);
                    notify_cache_refreshed(&name);
                }
            })
            .detach();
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
    F: FnOnce() -> Fut + Send + 'static,
    Fut: std::future::Future<Output = Result<Vec<Emote>>> + Send + 'static,
{
    let cache_path = cache_dir().join(file_name);
    let cached = read_cache(&cache_path);
    if let Some(cache) = &cached {
        // Serve the cached copy immediately; refresh in the background when
        // the TTL expired — and the first time a set is read this run
        // (startup check for new emotes) — so new emotes appear without
        // waiting on the network.
        if !is_fresh(cache) || first_read_this_run(file_name) {
            let path = cache_path.clone();
            let name = file_name.to_string();
            smol::spawn(async move {
                if let Ok(emotes) = fetch().await {
                    write_cache(&path, &emotes);
                    notify_cache_refreshed(&name);
                }
            })
            .detach();
        }
        return Ok(cache.emotes.clone());
    }
    let emotes = fetch().await?;
    write_cache(&cache_path, &emotes);
    Ok(emotes)
}

/// GETs `url` and parses the JSON response.
pub async fn get_json<T: serde::de::DeserializeOwned>(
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
        return Err(anyhow!(
            "HTTP {status} for {url}: {}",
            String::from_utf8_lossy(&bytes[..bytes.len().min(200)])
        ));
    }
    serde_json::from_slice(&bytes).with_context(|| format!("bad json from {url}"))
}
