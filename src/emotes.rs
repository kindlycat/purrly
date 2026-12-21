//! Third-party emotes (7TV, BTTV, FFZ): shared emote type, on-disk caches
//! (emote indexes and emote images) and the CDN image cache.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result, anyhow};
use gpui_kit::http_client::{
    AsyncBody, HttpClient, HttpRequestExt as _, RedirectPolicy, Request, http,
};
use serde::{Deserialize, Serialize};

/// How long a cached emote/badge set is considered fresh before re-fetching.
const CACHE_TTL_SECS: u64 = 6 * 60 * 60;

/// How long a cached emote/badge image file is considered fresh before it is
/// refreshed in the background (still served from disk meanwhile).
const IMAGE_CACHE_TTL_SECS: u64 = 7 * 24 * 60 * 60;

/// Whether a cached file's modification time is older than `ttl_secs`.
fn file_is_stale(path: &std::path::Path, ttl_secs: u64) -> bool {
    let Ok(modified) = std::fs::metadata(path).and_then(|m| m.modified()) else {
        return true;
    };
    match modified.duration_since(SystemTime::UNIX_EPOCH) {
        Ok(d) => now_secs().saturating_sub(d.as_secs()) >= ttl_secs,
        Err(_) => true,
    }
}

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
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Library/Application Support/Purrly/emotes")
}

fn image_cache_dir() -> PathBuf {
    cache_dir().join("img")
}

/// Drops the cached emote sets and images, so the next load refetches them.
pub fn clear_cache() {
    if let Ok(mut map) = resolved_images().lock() {
        map.clear();
    }
    if let Ok(mut names) = cached_image_names().lock() {
        *names = Some(std::collections::HashSet::new());
    }
    for dir in [cache_dir(), image_cache_dir()] {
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

// ── image cache ───────────────────────────────────────────────────────────

/// The disk cache path for an emote/badge image URL, if the URL is from one
/// of the known image CDNs (7TV, BTTV, FFZ or Twitch's own CDN).
pub fn cached_image_path(url: &str) -> Option<PathBuf> {
    if url.starts_with("https://static-cdn.jtvnw.net/") {
        // Twitch emotes/badges: hash the URL into a flat, safe file name.
        let hash = fnv1a(url);
        return Some(image_cache_dir().join(format!("twitch_{hash:016x}.img")));
    }
    let (prefix, rest) = if let Some(rest) = url.strip_prefix("https://cdn.7tv.app/emote/") {
        ("", rest)
    } else if let Some(rest) = url.strip_prefix("https://cdn.betterttv.net/emote/") {
        ("bttv_", rest)
    } else {
        let rest = url.strip_prefix("https://cdn.frankerfacez.com/emote/")?;
        ("ffz_", rest)
    };
    let (id, file) = rest.split_once('/')?;
    if id.is_empty()
        || file.is_empty()
        || id.contains('/')
        || file.contains('/')
        || id.contains("..")
        || file.contains("..")
    {
        return None;
    }
    Some(image_cache_dir().join(format!("{prefix}{id}_{file}")))
}

/// FNV-1a 64-bit hash, used for cache file names derived from URLs.
fn fnv1a(text: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.bytes() {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// URL -> cached file path for emote images already on disk. Avoids a
/// `PathBuf` allocation and a `stat` syscall per emote per frame.
fn resolved_images() -> &'static std::sync::Mutex<std::collections::HashMap<String, PathBuf>> {
    static RESOLVED: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, PathBuf>>,
    > = std::sync::OnceLock::new();
    RESOLVED.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// File names (with their `bttv_`/`ffz_` prefix, as `cached_image_path`
/// builds them) of every emote image already in the on-disk image cache.
/// Scanned once in the background: a single directory read instead of one
/// `stat` per emote on the UI thread at first paint.
fn cached_image_names() -> &'static std::sync::Mutex<Option<std::collections::HashSet<String>>> {
    static NAMES: std::sync::OnceLock<std::sync::Mutex<Option<std::collections::HashSet<String>>>> =
        std::sync::OnceLock::new();
    NAMES.get_or_init(|| std::sync::Mutex::new(None))
}

/// Scans the emote image cache directory in the background so the first
/// rendered frame does not touch the filesystem per emote.
pub fn warm_image_cache() {
    if cached_image_names()
        .lock()
        .map(|g| g.is_some())
        .unwrap_or(true)
    {
        return;
    }
    std::thread::spawn(|| {
        let dir = image_cache_dir();
        let mut names = std::collections::HashSet::new();
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries.flatten() {
                if let Some(name) = entry.file_name().to_str() {
                    names.insert(name.to_string());
                }
            }
        }
        if let Ok(mut slot) = cached_image_names().lock() {
            *slot = Some(names);
        }
    });
}

/// Returns an image source for `url`: the cached file when present, else the
/// URL (and starts a background download that fills the cache for next time).
pub fn image_source(url: &str, cx: &mut gpui_kit::App) -> gpui_kit::ImageSource {
    if let Some(path) = resolved_images()
        .lock()
        .ok()
        .and_then(|m| m.get(url).cloned())
    {
        return path.into();
    }
    let Some(path) = cached_image_path(url) else {
        return url.to_string().into();
    };
    // Use the background-scanned directory listing when it is ready (a
    // single directory read at startup); fall back to a stat per URL before
    // the scan finishes. Look up by name under the lock (no big clone).
    let file_name = path.file_name().and_then(|n| n.to_str());
    let on_disk = match cached_image_names().lock().ok() {
        Some(guard) if guard.is_some() => guard.as_ref().unwrap().contains(file_name.unwrap_or("")),
        _ => path.exists(),
    };
    if on_disk {
        if let Ok(mut map) = resolved_images().lock() {
            map.insert(url.to_string(), path.clone());
        }
        // The image cache has a TTL: an expired file is still shown from
        // disk, but refreshed in the background so updated CDN images are
        // picked up. Checked once per URL (the resolved path is cached
        // above), not on every frame.
        if file_is_stale(&path, IMAGE_CACHE_TTL_SECS) {
            spawn_download(url, cx);
        }
        return path.into();
    }
    spawn_download(url, cx);
    url.to_string().into()
}

/// Starts one background download for `url` (at most one per URL per
/// session), caching the file on disk and repainting when it lands.
fn spawn_download(url: &str, cx: &mut gpui_kit::App) {
    if claim_download(url).is_none() {
        return;
    }
    let Some(path) = cached_image_path(url) else {
        return;
    };
    let http = cx.http_client();
    let url_owned = url.to_string();
    cx.spawn(async move |cx| {
        if download_to(&http, &url_owned, &path).await.is_ok() {
            if let Ok(mut map) = resolved_images().lock() {
                map.insert(url_owned, path);
            }
            // Repaint so the refreshed file is picked up by the image loader.
            cx.update(|cx| cx.refresh_windows());
        }
    })
    .detach();
}

fn claim_download(url: &str) -> Option<()> {
    use std::collections::HashSet;
    use std::sync::Mutex;
    static IN_FLIGHT: std::sync::OnceLock<Mutex<HashSet<String>>> = std::sync::OnceLock::new();
    let in_flight = IN_FLIGHT.get_or_init(|| Mutex::new(HashSet::new()));
    let inserted = in_flight
        .lock()
        .map(|mut set| set.insert(url.to_string()))
        .unwrap_or(true);
    inserted.then_some(())
}

async fn download_to(http: &Arc<dyn HttpClient>, url: &str, path: &PathBuf) -> Result<()> {
    let req = Request::builder()
        .method(http::Method::GET)
        .uri(url)
        .body(AsyncBody::empty())?;
    let resp = http.send(req).await?;
    if !resp.status().is_success() {
        return Err(anyhow!("image HTTP {}", resp.status()));
    }
    let mut body = resp.into_body();
    use futures_lite::io::AsyncReadExt as _;
    let mut bytes = Vec::new();
    body.read_to_end(&mut bytes).await?;
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    remember_image_dims(url, &bytes);
    std::fs::write(path, bytes)?;
    Ok(())
}

/// Pixel size of an emote image, keyed by its URL. Filled when an image is
/// downloaded and, for images already on disk, decoded on first lookup.
/// Twitch's API does not send emote dimensions (third-party sets do), so
/// this is how they get an aspect ratio for display.
fn image_dims_cache() -> &'static std::sync::Mutex<std::collections::HashMap<String, (u32, u32)>> {
    static DIMS: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, (u32, u32)>>,
    > = std::sync::OnceLock::new();
    DIMS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// Reads the dimensions out of encoded image bytes (PNG, GIF, WebP, JPEG).
fn remember_image_dims(url: &str, bytes: &[u8]) {
    if let Some((w, h)) = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()
        .and_then(|r| r.into_dimensions().ok())
        && w > 0
        && h > 0
        && let Ok(mut map) = image_dims_cache().lock()
    {
        map.insert(url.to_string(), (w, h));
    }
}

/// The pixel size of the emote image at `url`: from the in-memory cache, or
/// decoded from the on-disk image cache when it is there (which also caches
/// the result). `None` while the image has not been downloaded yet.
pub fn image_dims(url: &str) -> Option<(u32, u32)> {
    if let Ok(map) = image_dims_cache().lock()
        && let Some(dims) = map.get(url)
    {
        return Some(*dims);
    }
    let path = cached_image_path(url)?;
    let bytes = std::fs::read(&path).ok()?;
    remember_image_dims(url, &bytes);
    image_dims_cache().lock().ok()?.get(url).copied()
}

/// Fetches the image at `url` and calls `loaded` with its raw bytes on the
/// foreground thread (not called when the download fails). Emote CDN images
/// come from the disk cache; other URLs are downloaded once per session and
/// kept in memory. Concurrent requests for the same URL share one download.
pub fn fetch_image_bytes(
    url: &str,
    cx: &mut gpui_kit::App,
    loaded: impl FnOnce(Vec<u8>, &mut gpui_kit::App) + 'static,
) {
    use std::collections::HashMap;
    use std::sync::Mutex;
    type LoadedFn = Box<dyn FnOnce(Vec<u8>, &mut gpui_kit::App)>;
    // Waiters hold `App`-bound closures, so they are only touched on the
    // foreground thread; a `Mutex` is used for the static's Sync.
    struct NotSend(LoadedFn);
    unsafe impl Send for NotSend {}
    static BYTES: std::sync::OnceLock<Mutex<HashMap<String, Vec<u8>>>> = std::sync::OnceLock::new();
    static WAITERS: std::sync::OnceLock<Mutex<HashMap<String, Vec<NotSend>>>> =
        std::sync::OnceLock::new();
    let bytes_map = BYTES.get_or_init(|| Mutex::new(HashMap::new()));
    let waiters = WAITERS.get_or_init(|| Mutex::new(HashMap::new()));

    let cached = bytes_map.lock().ok().and_then(|m| m.get(url).cloned());
    if let Some(bytes) = cached {
        loaded(bytes, cx);
        return;
    }
    if let Some(path) = resolved_images()
        .lock()
        .ok()
        .and_then(|m| m.get(url).cloned())
        && let Ok(bytes) = std::fs::read(&path)
    {
        bytes_map
            .lock()
            .ok()
            .map(|mut m| m.insert(url.to_string(), bytes.clone()));
        loaded(bytes, cx);
        return;
    }
    let url_owned = url.to_string();
    let should_download = {
        let mut map = waiters.lock().unwrap();
        if let Some(list) = map.get_mut(url) {
            list.push(NotSend(Box::new(loaded)));
            false
        } else {
            map.insert(url_owned.clone(), vec![NotSend(Box::new(loaded))]);
            true
        }
    };
    if !should_download {
        return;
    }

    let http = cx.http_client();
    cx.spawn(async move |cx| {
        let url_for_fetch = url_owned.clone();
        let fetch = cx.background_executor().spawn(async move {
            let req = Request::builder()
                .method(http::Method::GET)
                .uri(url_for_fetch.as_str())
                .follow_redirects(RedirectPolicy::FollowAll)
                .body(AsyncBody::empty())?;
            let resp = http.send(req).await?;
            if !resp.status().is_success() {
                return Err(anyhow!("image HTTP {}", resp.status()));
            }
            let mut body = resp.into_body();
            use futures_lite::io::AsyncReadExt as _;
            let mut bytes = Vec::new();
            body.read_to_end(&mut bytes).await?;
            Ok::<Vec<u8>, anyhow::Error>(bytes)
        });
        let result = fetch.await;
        let queued = waiters.lock().ok().and_then(|mut w| w.remove(&url_owned));
        if let Ok(bytes) = result {
            bytes_map
                .lock()
                .ok()
                .map(|mut m| m.insert(url_owned.clone(), bytes.clone()));
            let all = queued.unwrap_or_default();
            cx.update(|cx| {
                for NotSend(f) in all {
                    f(bytes.clone(), cx);
                }
            });
        }
    })
    .detach();
}
