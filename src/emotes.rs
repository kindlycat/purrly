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

/// How long a cached emote set is considered fresh before re-fetching.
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

/// Returns the emote set from cache when fresh, otherwise fetches it and
/// refreshes the cache; a stale cache is the fallback when fetching fails.
pub async fn load_set(
    file_name: &str,
    fetch: impl std::future::Future<Output = Result<Vec<Emote>>>,
) -> Result<Vec<Emote>> {
    let cache_path = cache_dir().join(file_name);
    // Read the index only once: a fresh cache returns it, a stale one is the
    // fallback if the fetch fails.
    let cached = read_cache(&cache_path);
    if let Some(cache) = &cached
        && is_fresh(cache)
    {
        return Ok(cache.emotes.clone());
    }
    match fetch.await {
        Ok(emotes) => {
            write_cache(&cache_path, &emotes);
            Ok(emotes)
        }
        Err(e) => match cached {
            Some(cache) => Ok(cache.emotes),
            None => Err(e),
        },
    }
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

/// The disk cache path for an emote image URL, if the URL is from one of the
/// known emote CDNs (7TV, BTTV, FFZ).
pub fn cached_image_path(url: &str) -> Option<PathBuf> {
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

/// URL -> cached file path for emote images already on disk. Avoids a
/// `PathBuf` allocation and a `stat` syscall per emote per frame.
fn resolved_images() -> &'static std::sync::Mutex<std::collections::HashMap<String, PathBuf>> {
    static RESOLVED: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, PathBuf>>,
    > = std::sync::OnceLock::new();
    RESOLVED.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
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
    if path.exists() {
        if let Ok(mut map) = resolved_images().lock() {
            map.insert(url.to_string(), path.clone());
        }
        return path.into();
    }
    // Only start one download per URL per session.
    if claim_download(url).is_some() {
        let http = cx.http_client();
        let url_owned = url.to_string();
        let path_clone = path.clone();
        cx.background_executor()
            .spawn(async move {
                if download_to(&http, &url_owned, &path_clone).await.is_ok()
                    && let Ok(mut map) = resolved_images().lock()
                {
                    map.insert(url_owned, path_clone);
                }
            })
            .detach();
    }
    url.to_string().into()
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
    std::fs::write(path, bytes)?;
    Ok(())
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
