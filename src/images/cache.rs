//! Disk-cached CDN images (emotes, badges, and anything else rendered from
//! a remote URL): maps image URLs to cached files, downloads them in the
//! background and decodes their pixel dimensions.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::SystemTime;

use gpui_kit::http_client::{AsyncBody, HttpClient, Request, http};

use super::decoded::{drop_changed, note_visible};
use super::fetch::{FetchError, no_response, status_error};
use crate::bounded::BoundedMap;

/// How long a cached image file is considered fresh before it is refreshed
/// in the background (still served from disk meanwhile).
const IMAGE_CACHE_TTL_SECS: u64 = 7 * 24 * 60 * 60;

/// Whether a cached file's modification time is older than `ttl_secs`.
pub(super) fn file_is_stale(path: &std::path::Path, ttl_secs: u64) -> bool {
    modified_secs(path)
        .is_none_or(|modified| crate::time::now_secs().saturating_sub(modified) >= ttl_secs)
}

/// When the file was written, in unix seconds.
fn modified_secs(path: &std::path::Path) -> Option<u64> {
    let modified = std::fs::metadata(path).and_then(|m| m.modified()).ok()?;
    let since_epoch = modified.duration_since(SystemTime::UNIX_EPOCH).ok()?;
    Some(since_epoch.as_secs())
}

pub(super) fn image_cache_dir() -> PathBuf {
    crate::emotes::cache_dir().join("img")
}

/// Images written before this time (unix seconds) are due for a new download.
static RENEW_BEFORE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Downloads every image again when it is next drawn. Until the new one is
/// there the old one is shown, so nothing is lost without a network.
pub fn renew_images() {
    let now = crate::time::now_secs();
    RENEW_BEFORE.store(now, std::sync::atomic::Ordering::Relaxed);
    // The age of a file is only looked at while its URL is not in here.
    if let Ok(mut map) = resolved_images().lock() {
        map.clear();
    }
    // What failed is asked for again.
    if let Ok(mut claimed) = claimed_downloads().lock() {
        claimed.retain(|_, claim| *claim == Claim::Active);
    }
    crate::images::preview::forget_failed();
}

/// Whether the image file at `path` is due for a new download.
fn image_is_stale(path: &std::path::Path) -> bool {
    let renew_before = RENEW_BEFORE.load(std::sync::atomic::Ordering::Relaxed);
    file_is_stale(path, IMAGE_CACHE_TTL_SECS)
        || modified_secs(path).is_none_or(|modified| modified < renew_before)
}

// ── image cache ───────────────────────────────────────────────────────────

/// The disk cache path for an emote/badge image URL, if the URL is from one
/// of the known image CDNs (7TV, BTTV, FFZ or Twitch's own CDN).
pub fn cached_image_path(url: &str) -> Option<PathBuf> {
    // The picture of a live stream changes all the time.
    if url.contains("/previews-ttv/") {
        return None;
    }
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
pub(super) fn fnv1a(text: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.bytes() {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// The URL to fetch for an emote image. Twitch's animated emotes serve the
/// animated (GIF/WebP) file only under the `default` format; `static` is the
/// still-frame variant. Everything else is returned unchanged.
pub fn animated_url(url: &str) -> std::borrow::Cow<'_, str> {
    // Twitch: `.../emoticons/v2/<id>/<format>/<theme>/<scale>` (e.g.
    // `25/default/dark/2.0`). `default` returns the original upload, which is
    // the animated GIF/WebP for animated emotes; `static` forces a still PNG.
    const PREFIX: &str = "https://static-cdn.jtvnw.net/emoticons/v2/";
    if let Some(rest) = url.strip_prefix(PREFIX)
        && let Some((head, theme, scale)) = split3(rest)
        && let Some((id, format)) = head.rsplit_once('/')
        && format != "default"
    {
        return format!("{PREFIX}{id}/default/{theme}/{scale}").into();
    }
    url.into()
}

/// Splits `<a>/<b>/<c>`, where `<a>` may itself contain `/`.
fn split3(rest: &str) -> Option<(&str, &str, &str)> {
    let (head, c) = rest.rsplit_once('/')?;
    let (a, b) = head.rsplit_once('/')?;
    Some((a, b, c))
}

/// URL -> cached file path for emote images already on disk. Avoids a
/// `PathBuf` allocation and a `stat` syscall per emote per frame.
pub(super) fn resolved_images()
-> &'static std::sync::Mutex<std::collections::HashMap<String, PathBuf>> {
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
        prune_images();
    });
}

/// How old an emote image gets before it is deleted. An image in use is
/// downloaded again every [`IMAGE_CACHE_TTL_SECS`], so one this old has not
/// been shown for weeks.
const IMAGE_MAX_AGE: std::time::Duration = std::time::Duration::from_secs(30 * 24 * 60 * 60);

/// Deletes the emote images not shown for weeks. Does nothing until the
/// directory was scanned by [`warm_image_cache`].
pub fn prune_images() {
    prune_partial(&crate::emotes::cache_dir());
    prune_partial(&image_cache_dir());
    for path in expired_files(&image_cache_dir(), IMAGE_MAX_AGE) {
        // Locked until the file is gone, so that nobody is told it is there.
        let Ok(mut names) = cached_image_names().lock() else {
            return;
        };
        let Some(names) = names.as_mut() else {
            return;
        };
        let Ok(shown) = resolved_images().lock() else {
            return;
        };
        delete_unless_shown(&path, names, &shown);
    }
}

/// Deletes an image and its entry in `names`, unless it was shown since the
/// start: its path was handed out then.
fn delete_unless_shown(
    path: &std::path::Path,
    names: &mut std::collections::HashSet<String>,
    shown: &std::collections::HashMap<String, PathBuf>,
) {
    if !shown.values().any(|p| p == path)
        && std::fs::remove_file(path).is_ok()
        && let Some(name) = path.file_name().and_then(|n| n.to_str())
    {
        names.remove(name);
    }
}

/// Returns an image source for `url`: the cached file when present. Otherwise
/// a download into the cache is started, and the source draws nothing until the
/// repaint that follows it. An image that is not kept on disk is loaded by GPUI
/// from its URL.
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
                if image_is_stale(&path) {
                    spawn_download(url, cx);
                }
                path.into()
            } else if is_unsaved(url) {
                url.to_string().into()
            } else {
                spawn_download(url, cx);
                (|_: &mut gpui_kit::Window, _: &mut gpui_kit::App| None).into()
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
const MAX_CONCURRENT_DOWNLOADS: usize = 15;

fn download_permits() -> &'static tokio::sync::Semaphore {
    static PERMITS: std::sync::OnceLock<tokio::sync::Semaphore> = std::sync::OnceLock::new();
    PERMITS.get_or_init(|| tokio::sync::Semaphore::new(MAX_CONCURRENT_DOWNLOADS))
}

/// Starts one background download for `url` (at most one at a time per
/// session), caching the file on disk and repainting when it lands. Requests
/// wait for one of [`MAX_CONCURRENT_DOWNLOADS`] permits before fetching.
/// A download that failed for a passing reason (e.g. while offline) is retried
/// after a delay.
fn spawn_download(url: &str, cx: &mut gpui_kit::App) {
    let Some(path) = cached_image_path(url) else {
        return;
    };
    if !claim_download(url) {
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
                    Err(FetchError::Transient)
                },
                download,
            )
            .await
        };
        match result {
            Ok(Saved::No) => {
                if let Ok(mut claimed) = claimed_downloads().lock() {
                    claimed.insert(url_owned, Claim::Unsaved);
                }
                cx.update(refresh_after_download);
            }
            Ok(saved) => {
                // Record the new file in BOTH lookup tables: the resolved map
                // (`image_source`) and the directory listing (`is_cached`,
                // `cached_image_path` checks). Without the second one a URL
                // that was not cached when it was first requested stays
                // "not cached" for the rest of the session — so a tooltip
                // choosing `choose_preview_url` would keep falling back to the
                // chat image even after the big image landed on disk.
                if let Ok(mut map) = resolved_images().lock() {
                    map.insert(url_owned.clone(), path.clone());
                }
                if let Some(name) = path.file_name().and_then(|n| n.to_str())
                    && let Ok(mut names) = cached_image_names().lock()
                    && let Some(names) = names.as_mut()
                {
                    names.insert(name.to_string());
                }
                release_download(&url_owned);
                // Repaint so the refreshed file is picked up by the image loader.
                cx.update(|cx| {
                    if saved == Saved::Changed {
                        drop_changed(gpui_kit::Resource::Path(path.into()), cx);
                    }
                    refresh_after_download(cx);
                });
            }
            Err(FetchError::Transient) => {
                // Keep the claim during the delay, or every repaint until then
                // would request the image again. The refresh re-runs
                // `image_source` on the visible cells.
                cx.background_executor().timer(DOWNLOAD_RETRY_DELAY).await;
                release_download(&url_owned);
                cx.update(refresh_after_download);
            }
            // Stays claimed: asking again would fail the same way.
            Err(_) => {
                if let Ok(mut claimed) = claimed_downloads().lock() {
                    claimed.insert(url_owned, Claim::Failed);
                }
            }
        }
    })
    .detach();
}

/// Repaints after an image finishes downloading: the tooltip overlay and the
/// chat body need to see the new file. A whole-window refresh (`cx.refresh_
/// windows()`) would invalidate every view, rebuilding the cached chat body
/// and re-installing its hover listeners on top of the reused ones — while a
/// tooltip is open (e.g. hovering an emote whose big image was just
/// downloaded) that made it close and reopen. Notify the overlay (which draws
/// the tooltip) and, when a chat image lands, the body view.
fn refresh_after_download(cx: &mut gpui_kit::App) {
    crate::ui::emote_tip::notify_overlay_view(cx);
    crate::app::body::notify_body_view(cx);
    crate::app::emote_picker::notify_grid_view(cx);
}

/// Delay before a failed image download is retried (triggered by a window
/// refresh so the visible cells call `image_source` again).
const DOWNLOAD_RETRY_DELAY: std::time::Duration = std::time::Duration::from_secs(10);

/// The largest emote, badge or emoji file that is downloaded.
const MAX_FILE_BYTES: usize = 10 * 1024 * 1024;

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

/// The image at `url` when it can be drawn now; `None` while it is not
/// available locally (the download is started) or when there is none.
pub fn ready_source(url: &str, cx: &mut gpui_kit::App) -> Option<gpui_kit::ImageSource> {
    if url.is_empty() {
        return None;
    }
    let source = image_source(url, cx);
    let ready = match &source {
        gpui_kit::ImageSource::Resource(gpui_kit::Resource::Uri(_)) => is_cached(url),
        gpui_kit::ImageSource::Custom(_) => false,
        _ => true,
    };
    ready.then_some(source)
}

/// Why an image is not to be downloaded.
#[derive(Clone, Copy, PartialEq)]
enum Claim {
    /// It is being downloaded, or waits for a retry.
    Active,
    /// It failed for good.
    Failed,
    /// It could not be written to the disk, so it is not kept.
    Unsaved,
}

/// Whether the image at `url` could not be written to the disk.
fn is_unsaved(url: &str) -> bool {
    let claimed = claimed_downloads().lock();
    claimed.is_ok_and(|claimed| claimed.get(url) == Some(&Claim::Unsaved))
}

/// What became of a downloaded image.
#[derive(Clone, Copy, PartialEq)]
enum Saved {
    /// Its file is new, or the same as before.
    Yes,
    /// It took the place of a different one.
    Changed,
    /// The disk is full or read-only.
    No,
}

type ClaimedDownloads = std::sync::Mutex<std::collections::HashMap<String, Claim>>;

fn claimed_downloads() -> &'static ClaimedDownloads {
    static CLAIMED: std::sync::OnceLock<ClaimedDownloads> = std::sync::OnceLock::new();
    CLAIMED.get_or_init(Default::default)
}

/// Claims the download of `url`; false when it is already claimed.
fn claim_download(url: &str) -> bool {
    claimed_downloads().lock().is_ok_and(|mut claimed| {
        let free = !claimed.contains_key(url);
        if free {
            claimed.insert(url.to_string(), Claim::Active);
        }
        free
    })
}

/// Releases the claim on `url`, so a later `image_source` call may download it
/// again.
fn release_download(url: &str) {
    if let Ok(mut set) = claimed_downloads().lock() {
        set.remove(url);
    }
}

async fn download_to(
    http: &Arc<dyn HttpClient>,
    url: &str,
    path: &std::path::Path,
) -> std::result::Result<Saved, FetchError> {
    let req = Request::builder()
        .method(http::Method::GET)
        .uri(url)
        .extension(crate::net::http::MaxBodyBytes(MAX_FILE_BYTES))
        .body(AsyncBody::empty())
        .map_err(|_| FetchError::Permanent)?;
    let resp = http.send(req).await.map_err(no_response)?;
    if !resp.status().is_success() {
        return Err(status_error(resp.status()));
    }
    let mut body = resp.into_body();
    use futures_lite::io::AsyncReadExt as _;
    let mut bytes = Vec::new();
    body.read_to_end(&mut bytes)
        .await
        .map_err(|_| FetchError::Transient)?;
    // A proxy or the login page of a network may answer with a page of its own.
    if image::guess_format(&bytes).is_err() {
        return Err(FetchError::Transient);
    }
    let (url, path) = (url.to_string(), path.to_path_buf());
    Ok(smol::unblock(move || {
        remember_image_dims(&url, std::io::Cursor::new(&bytes));
        save_image(&path, &bytes)
    })
    .await)
}

fn save_image(path: &std::path::Path, bytes: &[u8]) -> Saved {
    let changed = std::fs::read(path).is_ok_and(|old| old != bytes);
    match write_whole(path, bytes) {
        Err(_) => Saved::No,
        Ok(()) if changed => Saved::Changed,
        Ok(()) => Saved::Yes,
    }
}

/// Writes a file by renaming it into place, so a reader never sees half of it.
pub fn write_whole(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    static WRITES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let n = WRITES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut partial = path.as_os_str().to_owned();
    partial.push(format!(".part{n}"));
    let written = std::fs::write(&partial, bytes).and_then(|()| std::fs::rename(&partial, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&partial);
    }
    written
}

/// Whether `path` is a file that [`write_whole`] had not renamed yet.
fn is_partial(path: &std::path::Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .and_then(|e| e.strip_prefix("part"))
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// Deletes what [`write_whole`] left in `dir` when the app was killed. Files
/// written just now may still be in use, also by another copy of the app.
pub fn prune_partial(dir: &std::path::Path) {
    for path in expired_files(dir, std::time::Duration::from_secs(60 * 60)) {
        if is_partial(&path) {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Pixel size of an emote image, keyed by its URL; `None` when the image is
/// damaged. Filled when an image is downloaded and, for images already on disk,
/// after the first lookup.
/// Twitch's API does not send emote dimensions (third-party sets do), so
/// this is how they get an aspect ratio for display.
fn image_dims_cache() -> &'static ImageDims {
    static DIMS: std::sync::OnceLock<ImageDims> = std::sync::OnceLock::new();
    DIMS.get_or_init(|| std::sync::Mutex::new(BoundedMap::new(20_000)))
}

type ImageDims = std::sync::Mutex<BoundedMap<String, Option<(u32, u32)>>>;

/// Reads the dimensions from the header of an encoded image (PNG, GIF, WebP,
/// JPEG).
fn remember_image_dims(url: &str, image: impl std::io::BufRead + std::io::Seek) {
    let dims = image::ImageReader::new(image)
        .with_guessed_format()
        .ok()
        .and_then(|r| r.into_dimensions().ok())
        .filter(|&(w, h)| w > 0 && h > 0);
    if let Ok(mut map) = image_dims_cache().lock() {
        map.insert(url.to_string(), dims);
    }
}

/// The pixel size of the emote image at `url`. `None` while the image has not
/// been downloaded yet, or its size is still being read from the on-disk image
/// cache: the views are repainted when it is known.
pub fn image_dims(url: &str) -> Option<(u32, u32)> {
    if let Ok(map) = image_dims_cache().lock()
        && let Some(dims) = map.get(url)
    {
        return *dims;
    }
    if is_cached(url)
        && let Ok(mut queued) = queued_dims().lock()
        && queued.insert(url.to_string())
    {
        let _ = dims_requests().0.try_send(url.to_string());
    }
    None
}

/// The images whose size is to be read, so that each is asked for once.
fn queued_dims() -> &'static std::sync::Mutex<std::collections::HashSet<String>> {
    static QUEUED: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> =
        std::sync::OnceLock::new();
    QUEUED.get_or_init(Default::default)
}

type DimsRequests = (
    async_channel::Sender<String>,
    async_channel::Receiver<String>,
);

fn dims_requests() -> &'static DimsRequests {
    static REQUESTS: std::sync::OnceLock<DimsRequests> = std::sync::OnceLock::new();
    REQUESTS.get_or_init(async_channel::unbounded)
}

/// Starts reading the sizes that [`image_dims`] does not know yet, away from
/// the UI thread. Those asked for by one frame are read together.
pub fn init_dims_reader(cx: &mut gpui_kit::App) {
    cx.spawn(async move |cx| {
        let requests = &dims_requests().1;
        while let Ok(first) = requests.recv().await {
            let read_any = smol::unblock(move || {
                let mut read_any = false;
                for url in
                    std::iter::once(first).chain(std::iter::from_fn(|| requests.try_recv().ok()))
                {
                    read_any |= read_cached_dims(&url);
                    if let Ok(mut queued) = queued_dims().lock() {
                        queued.remove(&url);
                    }
                }
                read_any
            })
            .await;
            if read_any {
                cx.update(refresh_after_download);
            }
        }
    })
    .detach();
}

/// Reads the size of an image in the on-disk cache; false when the file is not
/// there.
fn read_cached_dims(url: &str) -> bool {
    let file = cached_image_path(url).and_then(|path| std::fs::File::open(path).ok());
    let Some(file) = file else {
        return false;
    };
    remember_image_dims(url, std::io::BufReader::new(file));
    true
}

/// The files in `dir` last written at least `max_age` ago.
pub(super) fn expired_files(dir: &std::path::Path, max_age: std::time::Duration) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|e| {
            e.metadata().is_ok_and(|m| {
                m.is_file()
                    && m.modified()
                        .is_ok_and(|at| at.elapsed().is_ok_and(|age| age >= max_age))
            })
        })
        .map(|e| e.path())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::cached_image_path;

    /// Answers every request with this body.
    struct FakeServer(Vec<u8>);

    impl gpui_kit::http_client::HttpClient for FakeServer {
        fn user_agent(&self) -> Option<&super::http::HeaderValue> {
            None
        }

        fn proxy(&self) -> Option<&gpui_kit::http_client::Url> {
            None
        }

        fn send(
            &self,
            _: super::Request<super::AsyncBody>,
        ) -> futures::future::BoxFuture<
            'static,
            anyhow::Result<gpui_kit::http_client::Response<super::AsyncBody>>,
        > {
            let body = super::AsyncBody::from(self.0.clone());
            Box::pin(async move { Ok(gpui_kit::http_client::Response::new(body)) })
        }
    }

    #[test]
    fn only_images_are_saved() {
        use super::{FetchError, Saved, download_to};
        let dir = std::env::temp_dir().join(format!("purrly-not-image-{}", std::process::id()));
        let path = dir.join("emote.img");
        let get = |body: &[u8]| {
            let http: std::sync::Arc<dyn super::HttpClient> =
                std::sync::Arc::new(FakeServer(body.to_vec()));
            smol::block_on(download_to(&http, "https://example.com/not-image", &path))
        };

        let page = get(b"<html>Sign in to the network</html>");
        assert!(matches!(page, Err(FetchError::Transient)));
        assert!(!path.exists());

        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(2, 2)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        assert!(matches!(get(png.get_ref()), Ok(Saved::Yes)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn released_download_can_be_claimed_again() {
        let url = "https://example.com/claim-test";
        assert!(super::claim_download(url));
        assert!(!super::claim_download(url));
        super::release_download(url);
        assert!(super::claim_download(url));
        super::release_download(url);
    }

    #[test]
    fn a_renewed_image_is_stale_until_it_is_written_again() {
        use super::Saved;
        let dir = std::env::temp_dir().join(format!("purrly-renew-{}", std::process::id()));
        let path = dir.join("emote.img");
        assert!(super::save_image(&path, b"old") == Saved::Yes);
        let hour_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        let file = std::fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(hour_ago).unwrap();
        drop(file);

        assert!(!super::image_is_stale(&path));
        super::renew_images();
        assert!(super::image_is_stale(&path));
        // Still there to be shown.
        assert_eq!(std::fs::read(&path).unwrap(), b"old");
        assert!(super::save_image(&path, b"new") == Saved::Changed);
        assert!(!super::image_is_stale(&path));
        assert!(super::save_image(&path, b"new") == Saved::Yes);

        // A folder in the place of the file.
        assert!(super::save_image(&dir, b"new") == Saved::No);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_size_of_an_image_is_in_its_header() {
        let url = "https://example.com/dims-test";
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::new(30, 20)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let header = &png.into_inner()[..64];
        super::remember_image_dims(url, std::io::Cursor::new(header));
        assert_eq!(super::image_dims(url), Some((30, 20)));
        assert_eq!(super::image_dims("https://example.com/other"), None);
    }

    #[test]
    fn a_damaged_image_is_read_only_once() {
        let url = "https://example.com/damaged-test";
        super::remember_image_dims(url, std::io::Cursor::new(b"not an image"));
        let known = super::image_dims_cache().lock().unwrap().get(url).copied();
        assert_eq!(known, Some(None));
        assert_eq!(super::image_dims(url), None);
    }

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

    #[test]
    fn twitch_animated_url_uses_default_format() {
        assert_eq!(
            super::animated_url("https://static-cdn.jtvnw.net/emoticons/v2/25/static/dark/2.0"),
            "https://static-cdn.jtvnw.net/emoticons/v2/25/default/dark/2.0"
        );
        assert_eq!(
            super::animated_url("https://static-cdn.jtvnw.net/emoticons/v2/25/default/dark/2.0"),
            "https://static-cdn.jtvnw.net/emoticons/v2/25/default/dark/2.0"
        );
        let ffz = "https://cdn.frankerfacez.com/emote/1/2";
        assert_eq!(super::animated_url(ffz), ffz);
    }

    #[test]
    fn stream_pictures_are_not_kept() {
        let cached = |path: &str| {
            super::cached_image_path(&format!("https://static-cdn.jtvnw.net/{path}")).is_some()
        };
        assert!(!cached("previews-ttv/live_user_bob-440x248.jpg"));
        assert!(cached("badges/v1/abc/3"));
    }

    #[test]
    fn only_old_unfinished_files_are_left_over() {
        let dir = std::env::temp_dir().join(format!("purrly-partial-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (name, hours) in [
            ("a.part3", 2),
            ("b.part12", 0),
            ("c.json", 2),
            ("d.party", 2),
        ] {
            let file = std::fs::File::create(dir.join(name)).unwrap();
            let age = std::time::Duration::from_secs(hours * 3600);
            file.set_modified(std::time::SystemTime::now() - age)
                .unwrap();
        }
        super::prune_partial(&dir);
        let mut left: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(left, ["b.part12", "c.json", "d.party"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn deletes_old_images_unless_shown() {
        let dir = std::env::temp_dir().join(format!("purrly-old-images-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let day = std::time::Duration::from_secs(24 * 60 * 60);
        for (name, days) in [("new", 29), ("old", 31), ("shown", 31)] {
            let file = std::fs::File::create(dir.join(name)).unwrap();
            file.set_modified(std::time::SystemTime::now() - day * days)
                .unwrap();
        }
        let mut names = ["new", "old", "shown"].map(String::from).into();
        let shown = [("url".to_string(), dir.join("shown"))].into();
        for path in super::expired_files(&dir, super::IMAGE_MAX_AGE) {
            super::delete_unless_shown(&path, &mut names, &shown);
        }
        assert_eq!(names, ["new", "shown"].map(String::from).into());
        assert!(!dir.join("old").exists());
        assert!(dir.join("new").exists() && dir.join("shown").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
