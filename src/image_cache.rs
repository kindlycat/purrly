//! Disk-cached CDN images (emotes, badges, and anything else rendered from
//! a remote URL): maps image URLs to cached files, downloads them in the
//! background and decodes their pixel dimensions.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Result, anyhow};
use gpui_kit::http_client::{
    AsyncBody, HttpClient, HttpRequestExt as _, RedirectPolicy, Request, http,
};

/// How long a cached image file is considered fresh before it is refreshed
/// in the background (still served from disk meanwhile).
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

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn image_cache_dir() -> PathBuf {
    crate::emotes::cache_dir().join("img")
}

// ── decoded-image visibility tracking ─────────────────────────────────────
//
// GPUI's asset system caches every decoded `RenderImage` in `App.loading_assets`
// until `remove_asset` is called, and purrly never called it, so every emote
// ever shown (all animation frames, at full CDN resolution) stayed in memory
// for the whole session. These helpers let us evict the decoded images that
// are no longer on screen while keeping the visible ones:
//
//  * `note_visible` records each image referenced during a render (called from
//    `image_source` and from the line prepaint), stamping it with the current
//    time,
//  * `evict_unseen_images` runs after the frame and drops resources that have
//    not been referenced for a while, freeing the pixels and (via GPUI's
//    `Weak` liveness check) the GPU atlas tile.
//
// No per-frame "clear then refill": the chat body is a cached view whose
// prepaint/paint are reused on animation ticks, so its images are not
// re-`note_visible`d every frame. A time stamp with a few seconds of keep-alive
// keeps them alive without that, and keeps recently-scrolled-off images warm
// so scrolling back does not immediately reload them.

thread_local! {
    /// Time (ms since an arbitrary epoch) of the last `note_visible` per image.
    static SEEN: std::cell::RefCell<std::collections::HashMap<gpui_kit::Resource, u64>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
}

/// How long an image that has not been referenced stays decoded before being
/// evicted. Long enough that scrolling a little and back is instant; short
/// enough that a long session does not accumulate every emote ever shown.
const IMAGE_KEEP_ALIVE: std::time::Duration = std::time::Duration::from_secs(5);

fn now_ms() -> u64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START
        .get_or_init(std::time::Instant::now)
        .elapsed()
        .as_millis() as u64
}

/// Records that an image resource is referenced now.
pub fn note_visible(resource: &gpui_kit::Resource) {
    let now = now_ms();
    SEEN.with(|seen| {
        seen.borrow_mut().insert(resource.clone(), now);
    });
}

/// Evicts every loaded image resource that has not been referenced for
/// [`IMAGE_KEEP_ALIVE`]: its decoded `RenderImage` is dropped and its GPU tile
/// becomes reclaimable.
pub fn evict_unseen_images(cx: &mut gpui_kit::App) {
    let now = now_ms();
    let keep_ms = IMAGE_KEEP_ALIVE.as_millis() as u64;
    let mut evicted = Vec::new();
    SEEN.with(|seen| {
        let mut seen = seen.borrow_mut();
        seen.retain(|resource, last_seen| {
            if now.saturating_sub(*last_seen) <= keep_ms {
                return true;
            }
            evicted.push(resource.clone());
            false
        });
    });
    for resource in evicted {
        gpui_kit::ImageSource::Resource(resource).remove_asset(cx);
    }
}

/// Drops the cached images (in memory and on disk).
pub fn clear_cache() {
    if let Ok(mut map) = resolved_images().lock() {
        map.clear();
    }
    SEEN.with(|seen| seen.borrow_mut().clear());
    if let Ok(mut names) = cached_image_names().lock() {
        *names = Some(std::collections::HashSet::new());
    }
    let Ok(entries) = std::fs::read_dir(image_cache_dir()) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() {
            let _ = std::fs::remove_file(path);
        }
    }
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
    if let Some(rest) = url.strip_prefix("https://cdn2.frankerfacez.com/static/emoji/images/") {
        // Emoji set images (`<style>/<code>.png`): keep the style in the name.
        let flat = rest.replace('/', "_");
        if flat.is_empty() || flat.contains("..") || flat.contains('\\') {
            return None;
        }
        return Some(image_cache_dir().join(format!("emoji_{flat}")));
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
    // FFZ animated URLs have two path segments: `<id>/animated/<scale>`.
    // Flatten them into one file name (`ffz_<id>_animated_<scale>`); the
    // image format is guessed from the bytes, so no extension is needed.
    let flat = file.replace('/', "_");
    if id.is_empty()
        || flat.is_empty()
        || id.contains("..")
        || file.contains("..")
        || flat.contains('\\')
    {
        return None;
    }
    Some(image_cache_dir().join(format!("{prefix}{id}_{flat}")))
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
/// Every returned source is recorded as visible so the asset eviction pass
/// keeps images that are on screen and drops the rest.
pub fn image_source(url: &str, cx: &mut gpui_kit::App) -> gpui_kit::ImageSource {
    let source: gpui_kit::ImageSource = {
        if let Some(path) = resolved_images()
            .lock()
            .ok()
            .and_then(|m| m.get(url).cloned())
        {
            path.into()
        } else if let Some(path) = cached_image_path(url) {
            // Use the background-scanned directory listing when it is ready (a
            // single directory read at startup); fall back to a stat per URL before
            // the scan finishes. Look up by name under the lock (no big clone).
            let file_name = path.file_name().and_then(|n| n.to_str());
            let on_disk = match cached_image_names().lock().ok() {
                Some(guard) if guard.is_some() => {
                    guard.as_ref().unwrap().contains(file_name.unwrap_or(""))
                }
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
                path.into()
            } else {
                spawn_download(url, cx);
                url.to_string().into()
            }
        } else {
            url.to_string().into()
        }
    };
    if let gpui_kit::ImageSource::Resource(resource) = &source {
        note_visible(resource);
    }
    source
}

/// How many image downloads may run at once. Rendering a long emote list
/// requests every image in one frame; without a cap they would all hit the
/// CDN at the same time. The rest queue behind the permits.
const MAX_CONCURRENT_DOWNLOADS: usize = 6;

fn download_permits() -> &'static tokio::sync::Semaphore {
    static PERMITS: std::sync::OnceLock<tokio::sync::Semaphore> = std::sync::OnceLock::new();
    PERMITS.get_or_init(|| tokio::sync::Semaphore::new(MAX_CONCURRENT_DOWNLOADS))
}

/// Starts one background download for `url` (at most one at a time per
/// session), caching the file on disk and repainting when it lands. Requests
/// wait for one of [`MAX_CONCURRENT_DOWNLOADS`] permits before fetching.
/// A failed download releases its claim and retries after a delay: a URL must
/// not stay stuck because one request happened to fail (e.g. while offline).
fn spawn_download(url: &str, cx: &mut gpui_kit::App) {
    let Some(path) = cached_image_path(url) else {
        return;
    };
    if claim_download(url).is_none() {
        return;
    }
    let http = cx.http_client();
    let url_owned = url.to_string();
    cx.spawn(async move |cx| {
        let result = {
            let Ok(_permit) = download_permits().acquire().await else {
                release_download(&url_owned);
                return;
            };
            // Bound the whole transfer: a stalled connection must not hold a
            // permit (and so block the download queue) forever.
            let download = download_to(&http, &url_owned, &path);
            let timeout = cx.background_executor().timer(DOWNLOAD_TIMEOUT);
            futures_lite::future::or(
                async {
                    timeout.await;
                    Err(anyhow!("image download timed out"))
                },
                download,
            )
            .await
        };
        match result {
            Ok(()) => {
                if let Ok(mut map) = resolved_images().lock() {
                    map.insert(url_owned.clone(), path);
                }
                release_download(&url_owned);
                // Repaint so the refreshed file is picked up by the image loader.
                cx.update(|cx| cx.refresh_windows());
            }
            Err(_) => {
                // Release the claim so a later attempt can retry (the next
                // window refresh re-runs `image_source` on the visible cells),
                // and schedule such a refresh so a failure does not stick
                // until the user interacts again.
                release_download(&url_owned);
                cx.background_executor().timer(DOWNLOAD_RETRY_DELAY).await;
                cx.update(|cx| cx.refresh_windows());
            }
        }
    })
    .detach();
}

/// Delay before a failed image download is retried (triggered by a window
/// refresh so the visible cells call `image_source` again).
const DOWNLOAD_RETRY_DELAY: std::time::Duration = std::time::Duration::from_secs(10);

/// Upper bound for one image download (connection + body).
const DOWNLOAD_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// Whether `url`'s image is already available locally (in memory or the
/// on-disk image cache), without starting a download. Returns false for URLs
/// that are not CDN-cached (e.g. arbitrary remote images), so callers only
/// use it to decide emote fallbacks.
pub fn is_cached(url: &str) -> bool {
    if resolved_images()
        .lock()
        .ok()
        .is_some_and(|m| m.contains_key(url))
    {
        return true;
    }
    let Some(path) = cached_image_path(url) else {
        return false;
    };
    let file_name = path.file_name().and_then(|n| n.to_str());
    match cached_image_names().lock().ok() {
        Some(guard) if guard.is_some() => guard.as_ref().unwrap().contains(file_name.unwrap_or("")),
        _ => path.exists(),
    }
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

/// Releases the in-flight claim on `url`, so a later `image_source` call may
/// download it again.
fn release_download(url: &str) {
    use std::collections::HashSet;
    use std::sync::Mutex;
    static IN_FLIGHT: std::sync::OnceLock<Mutex<HashSet<String>>> = std::sync::OnceLock::new();
    let in_flight = IN_FLIGHT.get_or_init(|| Mutex::new(HashSet::new()));
    if let Ok(mut set) = in_flight.lock() {
        set.remove(url);
    }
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
/// foreground thread (not called when the download fails). Concurrent requests
/// for the same URL share one download. Bytes are not retained after delivery
/// (they are moved into the viewer), so repeated opens re-read the URL rather
/// than pinning every viewed image in memory for the session.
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
    static WAITERS: std::sync::OnceLock<Mutex<HashMap<String, Vec<NotSend>>>> =
        std::sync::OnceLock::new();
    let waiters = WAITERS.get_or_init(|| Mutex::new(HashMap::new()));

    if let Some(path) = resolved_images()
        .lock()
        .ok()
        .and_then(|m| m.get(url).cloned())
        && let Ok(bytes) = std::fs::read(&path)
    {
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

#[cfg(test)]
mod tests {
    use super::cached_image_path;

    #[test]
    fn caches_ffz_animated_urls() {
        let path = cached_image_path("https://cdn.frankerfacez.com/emote/769460/animated/2")
            .expect("animated FFZ emote must be cacheable");
        assert_eq!(
            path.file_name().and_then(|n| n.to_str()),
            Some("ffz_769460_animated_2")
        );
        assert!(
            cached_image_path("https://cdn.frankerfacez.com/emote/769022/2")
                .is_some_and(|p| p.file_name().and_then(|n| n.to_str()) == Some("ffz_769022_2"))
        );
        assert!(cached_image_path("https://cdn.frankerfacez.com/emote/../2").is_none());
    }
}
