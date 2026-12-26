//! Inline previews for links in chat messages: direct image links
//! (by extension), Imgur pages, 7TV emote pages, and any other link whose
//! response is an image (`Content-Type: image/*`, discovered in the
//! background) are shown as an image below the message; Twitch clip links
//! get a card with the thumbnail, streamer, game, clipper and view count.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use gpui_kit::http_client::{
    AsyncBody, HttpClient, HttpRequestExt as _, RedirectPolicy, Request, http,
};

use crate::bounded::BoundedMap;
use crate::images::fetch::{FetchError, image_dimensions};

/// Counts the finished lookups that can change what a message previews.
static GENERATION: AtomicU64 = AtomicU64::new(0);

/// What the heights of rows with links depend on: the finished lookups and the
/// preview settings.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LayoutState {
    generation: u64,
    images: bool,
    clips: bool,
    on_click: bool,
    max_bytes: usize,
}

/// How many links the outcome of a lookup is remembered for.
const MAX_REMEMBERED: usize = 2000;

pub fn layout_state() -> LayoutState {
    let settings = crate::config::settings();
    LayoutState {
        generation: GENERATION.load(Ordering::Relaxed),
        images: settings.preview_images,
        clips: settings.preview_clips,
        on_click: settings.preview_on_click,
        max_bytes: settings.preview_max_bytes(),
    }
}

/// Redraws the windows to show a finished lookup.
pub(super) fn finished(cx: &mut gpui_kit::App) {
    GENERATION.fetch_add(1, Ordering::Relaxed);
    cx.refresh_windows();
}

/// The links whose previews were asked for with a click.
fn clicked() -> &'static Mutex<BoundedMap<String, ()>> {
    static CLICKED: OnceLock<Mutex<BoundedMap<String, ()>>> = OnceLock::new();
    CLICKED.get_or_init(|| Mutex::new(BoundedMap::new(MAX_REMEMBERED)))
}

/// Whether the preview of `url` still waits for a click.
pub fn waits_for_click(url: &str) -> bool {
    crate::config::settings().preview_on_click
        && clicked().lock().is_ok_and(|urls| !urls.contains_key(url))
}

/// Shows the previews of `urls`, which waited for a click.
pub fn show(urls: &[String], cx: &mut gpui_kit::App) {
    if let Ok(mut clicked) = clicked().lock() {
        for url in urls {
            clicked.insert(url.clone(), ());
        }
    }
    finished(cx);
}

/// What is known about something to preview.
pub enum Found<T> {
    Ready(T),
    /// It is being looked up; a redraw follows.
    Loading,
    /// There is none, or not now.
    Nothing,
}

/// Maximum size of a preview, in logical pixels (aspect ratio is kept).
const MAX_WIDTH: f32 = 300.0;
const MAX_HEIGHT: f32 = 250.0;

const IMAGE_EXTENSIONS: [&str; 7] = [".jpg", ".jpeg", ".png", ".gif", ".webp", ".bmp", ".jfif"];

/// A URL that is known (from the link itself) to point at an image: by
/// extension, or one of the supported page hosts. Returns the image URL.
pub fn preview_image_url(url: &str) -> Option<String> {
    let without_fragment = url.split('#').next().unwrap_or(url);
    let lower = without_fragment.to_ascii_lowercase();
    let path = lower.split('?').next().unwrap_or(&lower);
    if IMAGE_EXTENSIONS.iter().any(|ext| path.ends_with(ext)) {
        return Some(without_fragment.to_string());
    }

    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url);
    let (host, path) = rest.split_once('/')?;
    let host = host.trim_start_matches("www.").to_ascii_lowercase();
    if host == "imgur.com" {
        // Longer paths (`a/…`, `gallery/…`, `t/…`) are pages of several images,
        // whose links do not tell the address of any.
        let id = path.split(['?', '#']).next().unwrap_or("");
        let id = id.trim_end_matches('/');
        if !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric()) {
            return Some(format!("https://i.imgur.com/{id}.jpg"));
        }
    } else if host == "7tv.app"
        && let Some(id) = path.strip_prefix("emotes/")
    {
        let id = id.split(['/', '?', '#']).next().unwrap_or("");
        if !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric()) {
            return Some(format!("https://cdn.7tv.app/emote/{id}/4x.webp"));
        }
    }
    None
}

/// A Twitch clip's card data.
#[derive(Debug, Clone)]
pub struct ClipInfo {
    pub title: String,
    pub broadcaster: String,
    pub game: String,
    pub creator: String,
    pub view_count: u64,
    /// When the clip was created, as an RFC 3339 timestamp.
    pub created_at: String,
    pub thumbnail_url: String,
}

/// Helix credentials used to look clips up (`(client_id, access_token)`).
/// The clips endpoint takes any user token or an app token.
fn helix_auth() -> &'static Mutex<Option<(String, String)>> {
    static AUTH: OnceLock<Mutex<Option<(String, String)>>> = OnceLock::new();
    AUTH.get_or_init(|| Mutex::new(None))
}

/// Sets (or clears) the Helix credentials clip lookups use.
pub fn set_helix_auth(client_id: &str, token: Option<&str>) {
    if let Ok(mut auth) = helix_auth().lock() {
        *auth = token.map(|t| (client_id.to_string(), t.to_string()));
    }
}

/// `slug -> (clip, when it was looked up)`; `None` when the lookup failed.
/// A clip that was just created can take a while to be indexed, so a failed
/// lookup is retried after [`CLIP_RETRY`].
type ClipCache = Mutex<BoundedMap<String, (Option<ClipInfo>, std::time::Instant)>>;

fn clips() -> &'static ClipCache {
    static CLIPS: OnceLock<ClipCache> = OnceLock::new();
    CLIPS.get_or_init(|| Mutex::new(BoundedMap::new(MAX_REMEMBERED)))
}

const CLIP_RETRY: std::time::Duration = std::time::Duration::from_secs(30);

/// The slug of a Twitch clip link: `clips.twitch.tv/<slug>`,
/// `twitch.tv/<channel>/clip/<slug>`, or the embed form
/// `clips.twitch.tv/embed?clip=<slug>`.
pub fn clip_slug(url: &str) -> Option<String> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let (host, rest) = rest.split_once('/')?;
    let host = host.trim_start_matches("www.").to_ascii_lowercase();
    let path = rest
        .split(['?', '#'])
        .next()
        .unwrap_or(rest)
        .trim_end_matches('/');
    let slug = if host == "clips.twitch.tv" {
        if path == "embed" {
            rest.split(['?', '&'])
                .find_map(|kv| kv.strip_prefix("clip="))?
        } else {
            path
        }
    } else if host == "twitch.tv" {
        let mut parts = path.split('/');
        let channel = parts.next().unwrap_or("");
        (parts.next() == Some("clip") && !channel.is_empty())
            .then(|| parts.next())?
            .unwrap_or("")
    } else {
        return None;
    };
    let valid = !slug.is_empty()
        && slug
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    valid.then(|| slug.to_string())
}

/// The display size of a clip thumbnail
pub const CLIP_THUMBNAIL_SIZE: (f32, f32) = (130.0, 65.0);

/// A clip's creation time (`2026-12-18T11:52:59Z`) as a local date like
/// "Dec 18" (with the year appended when it is not the current one).
pub fn format_date(rfc3339: &str) -> String {
    // Parse the UTC timestamp, then show it in the local time zone.
    let Ok(parsed) = rfc3339.parse::<jiff::Timestamp>() else {
        return rfc3339.to_string();
    };
    let tz = jiff::tz::TimeZone::system();
    let local = parsed.to_zoned_datetime(tz.clone());
    let now = jiff::Timestamp::now().to_zoned_datetime(tz);
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let month = MONTHS
        .get((local.month() - 1) as usize)
        .copied()
        .unwrap_or("");
    if local.year() == now.year() {
        format!("{month} {}", local.day())
    } else {
        format!("{month} {}, {}", local.day(), local.year())
    }
}

/// The clip card data for a link, fetched in the background on first use
/// (a redraw is triggered when it arrives).
pub fn resolve_clip(url: &str, cx: &mut gpui_kit::App) -> Found<ClipInfo> {
    let Some(slug) = clip_slug(url) else {
        return Found::Nothing;
    };
    if let Ok(clips) = clips().lock()
        && let Some((known, at)) = clips.get(&slug)
        && (known.is_some() || at.elapsed() < CLIP_RETRY)
    {
        return known.clone().map_or(Found::Nothing, Found::Ready);
    }
    let key = format!("clip:{slug}");
    if claim(&key) {
        let Some((client_id, token)) = helix_auth().lock().ok().and_then(|a| a.clone()) else {
            release(&key);
            return Found::Nothing;
        };
        let http = cx.http_client();
        cx.spawn(async move |cx| {
            let slug_for_fetch = slug.clone();
            let fetch = cx.background_executor().spawn(async move {
                let helix = crate::twitch::Helix::new(client_id, token, http);
                fetch_clip(&helix, &slug_for_fetch).await
            });
            let clip = fetch.await.ok().flatten();
            if let Ok(mut clips) = clips().lock() {
                clips.insert(slug.clone(), (clip, std::time::Instant::now()));
            }
            release(&key);
            cx.update(finished);
        })
        .detach();
    }
    Found::Loading
}

async fn fetch_clip(helix: &crate::twitch::Helix, slug: &str) -> anyhow::Result<Option<ClipInfo>> {
    let Some(clip) = helix.clip(slug).await? else {
        return Ok(None);
    };
    let game = if clip.game_id.is_empty() {
        String::new()
    } else {
        helix
            .game_name(&clip.game_id)
            .await
            .unwrap_or_default()
            .unwrap_or_default()
    };
    Ok(Some(ClipInfo {
        title: clip.title,
        broadcaster: clip.broadcaster_name,
        game,
        creator: clip.creator_name,
        view_count: clip.view_count,
        created_at: clip.created_at,
        // A sharper variant of the 480×272 thumbnail Helix returns, for the
        // preview's 300×170 logical (600×340 device) box.
        thumbnail_url: clip.thumbnail_url.replace("480x272", "1280x720"),
    }))
}

/// How long a lookup that failed for a passing reason waits before the next try.
const RETRY: Duration = Duration::from_secs(30);

/// A looked-up answer, or when to ask again.
#[derive(Debug, Clone)]
enum Lookup<T> {
    Known(T),
    RetryAfter(Instant),
}

impl<T: Clone> Lookup<T> {
    fn new(result: Result<T, FetchError>, permanent: T) -> Self {
        match result {
            Ok(value) => Self::Known(value),
            Err(FetchError::Transient) => Self::RetryAfter(Instant::now() + RETRY),
            Err(_) => Self::Known(permanent),
        }
    }

    /// `Some(Some(_))` when the answer is known, `Some(None)` while waiting to
    /// retry, `None` when it is time to ask (again).
    fn current(&self, now: Instant) -> Option<Option<T>> {
        match self {
            Self::Known(value) => Some(Some(value.clone())),
            Self::RetryAfter(at) => (now < *at).then_some(None),
        }
    }
}

/// A downloaded preview: its file and pixel size.
#[derive(Debug, Clone)]
struct ImageFile {
    path: PathBuf,
    width: u32,
    height: u32,
    /// Whether it is small enough to decode.
    fits: bool,
}

/// What became of a preview download.
#[derive(Debug, Clone)]
enum Download {
    Ready(ImageFile),
    /// Over the size limit; holds the size when it is known.
    TooLarge(Option<u64>),
    Failed,
}

/// [`file_key`] -> outcome of the download.
type FileCache = Mutex<BoundedMap<String, Lookup<Download>>>;

/// The size limit is part of the key, so changing it asks again.
fn file_key(max_bytes: usize, url: &str) -> String {
    format!("{max_bytes}:{url}")
}

fn files() -> &'static FileCache {
    static FILES: OnceLock<FileCache> = OnceLock::new();
    FILES.get_or_init(|| Mutex::new(BoundedMap::new(MAX_REMEMBERED)))
}

/// Forgets the previews whose files were deleted, so they download again.
pub fn forget(removed: &[PathBuf]) {
    if let Ok(mut files) = files().lock() {
        files.retain(|_, lookup| {
            !matches!(lookup, Lookup::Known(Download::Ready(file)) if removed.contains(&file.path))
        });
    }
}

/// Forgets the lookups that found nothing, so that they are made again.
pub fn forget_failed() {
    if let Ok(mut files) = files().lock() {
        files.retain(|_, lookup| {
            !matches!(
                lookup,
                Lookup::Known(Download::Failed) | Lookup::RetryAfter(_)
            )
        });
    }
    if let Ok(mut probed) = probed().lock() {
        probed.retain(|_, lookup| matches!(lookup, Lookup::Known(Some(_))));
    }
    if let Ok(mut clips) = clips().lock() {
        clips.retain(|_, (clip, _)| clip.is_some());
    }
}

/// `url -> Some(image_url)` when a link that does not look like an image by
/// its URL turned out to serve an image; `None` when it did not.
type ProbeCache = Mutex<BoundedMap<String, Lookup<Option<String>>>>;

fn probed() -> &'static ProbeCache {
    static PROBED: OnceLock<ProbeCache> = OnceLock::new();
    PROBED.get_or_init(|| Mutex::new(BoundedMap::new(MAX_REMEMBERED)))
}

fn in_flight() -> &'static Mutex<HashSet<String>> {
    static IN_FLIGHT: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    IN_FLIGHT.get_or_init(|| Mutex::new(HashSet::new()))
}

/// Claims `key` so only one background fetch runs per URL at a time.
fn claim(key: &str) -> bool {
    in_flight()
        .lock()
        .map(|mut set| set.insert(key.to_string()))
        .unwrap_or(false)
}

fn release(key: &str) {
    if let Ok(mut in_flight) = in_flight().lock() {
        in_flight.remove(key);
    }
}

/// The image URL to preview for `url`: direct image links, Imgur and 7TV
/// pages immediately; any other link once its response has been checked to
/// be an image (`Content-Type: image/*`), probed in the background.
pub fn resolve_preview_url(url: &str, cx: &mut gpui_kit::App) -> Found<String> {
    if let Some(image_url) = preview_image_url(url) {
        return Found::Ready(image_url);
    }
    if let Ok(probed) = probed().lock()
        && let Some(known) = probed.get(url).and_then(|l| l.current(Instant::now()))
    {
        return known.flatten().map_or(Found::Nothing, Found::Ready);
    }
    // Not known to be an image by its URL: check its content type once.
    let key = format!("probe:{url}");
    if claim(&key) {
        let http = cx.http_client();
        let url = url.to_string();
        cx.spawn(async move |cx| {
            let url_for_fetch = url.clone();
            let result = cx
                .background_executor()
                .spawn(async move { probe_image(&http, &url_for_fetch).await })
                .await;
            let image_url = result.map(|is_image| is_image.then(|| url.clone()));
            if let Ok(mut probed) = probed().lock() {
                probed.insert(url.clone(), Lookup::new(image_url, None));
            }
            release(&key);
            cx.update(finished);
        })
        .detach();
    }
    Found::Loading
}

/// Whether `url` answers with an `image/*` content type (following
/// redirects). Only the headers are read.
async fn probe_image(http: &Arc<dyn HttpClient>, url: &str) -> Result<bool, FetchError> {
    let req = Request::builder()
        .method(http::Method::GET)
        .uri(url)
        .follow_redirects(RedirectPolicy::FollowAll)
        .extension(crate::net::http::HeadersOnly)
        .extension(crate::net::http::PublicOnly)
        .body(AsyncBody::empty())
        .map_err(|_| FetchError::Permanent)?;
    let resp = http
        .send(req)
        .await
        .map_err(crate::images::fetch::no_response)?;
    if !resp.status().is_success() {
        return Err(crate::images::fetch::status_error(resp.status()));
    }
    let is_image = resp
        .headers()
        .get(http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.trim().to_ascii_lowercase().starts_with("image/"));
    Ok(is_image)
}

/// The state of an image preview.
pub enum Preview {
    Loading,
    /// The downloaded file, and the size to show it at: scaled down to fit
    /// within [`MAX_WIDTH`] × [`MAX_HEIGHT`], never upscaled.
    Ready {
        path: PathBuf,
        width: f32,
        height: f32,
    },
    /// The file is over the size limit set in the settings.
    TooLarge {
        size: Option<u64>,
        max_bytes: usize,
    },
    /// Decoding it would take too much memory.
    TooManyPixels {
        width: u32,
        height: u32,
    },
    Failed,
}

/// The preview of the image at `url`, downloading it on first use (a redraw is
/// triggered when it arrives).
pub fn preview(url: &str, cx: &mut gpui_kit::App) -> Preview {
    let max_bytes = crate::config::settings().preview_max_bytes();
    let file_key = file_key(max_bytes, url);
    if let Ok(files) = files().lock()
        && let Some(known) = files.get(&file_key).and_then(|l| l.current(Instant::now()))
    {
        return match known {
            Some(Download::Ready(file)) if !file.fits => Preview::TooManyPixels {
                width: file.width,
                height: file.height,
            },
            Some(Download::Ready(file)) => {
                let (width, height) = fit((file.width, file.height));
                Preview::Ready {
                    path: file.path,
                    width,
                    height,
                }
            }
            Some(Download::TooLarge(size)) => Preview::TooLarge { size, max_bytes },
            Some(Download::Failed) | None => Preview::Failed,
        };
    }
    // Start one fetch per URL and limit.
    let key = format!("file:{file_key}");
    if claim(&key) {
        let http = cx.http_client();
        let url = url.to_string();
        cx.spawn(async move |cx| {
            let result = cx
                .background_executor()
                .spawn(async move { load_file(&http, &url, max_bytes).await })
                .await;
            let download = match result {
                Ok(file) => Ok(Download::Ready(file)),
                Err(FetchError::TooLarge(size)) => Ok(Download::TooLarge(size)),
                Err(error) => Err(error),
            };
            if let Ok(mut files) = files().lock() {
                files.insert(file_key, Lookup::new(download, Download::Failed));
            }
            release(&key);
            cx.update(finished);
        })
        .detach();
    }
    Preview::Loading
}

fn fit((width, height): (u32, u32)) -> (f32, f32) {
    let (w, h) = (width as f32, height as f32);
    if w <= 0.0 || h <= 0.0 {
        return (0.0, 0.0);
    }
    let scale = (MAX_WIDTH / w).min(MAX_HEIGHT / h).min(1.0);
    (w * scale, h * scale)
}

/// How many previews are downloaded at once; the others wait.
static DOWNLOADS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);

/// The preview file for `url`: the one on disk while it is fresh, else a new
/// download (falling back to the old file when that fails).
async fn load_file(
    http: &Arc<dyn HttpClient>,
    url: &str,
    max_bytes: usize,
) -> Result<ImageFile, FetchError> {
    let path = crate::images::preview_files::preview_path(url);
    let read = |path: &PathBuf| {
        let bytes = std::fs::read(path).map_err(|_| FetchError::Transient)?;
        if bytes.len() > max_bytes {
            return Err(FetchError::TooLarge(Some(bytes.len() as u64)));
        }
        let (width, height) = image_dimensions(&bytes).ok_or(FetchError::Permanent)?;
        Ok(ImageFile {
            path: path.clone(),
            width,
            height,
            fits: crate::images::decoded::preview_fits(&bytes),
        })
    };
    let cached = read(&path);
    if !crate::images::preview_files::preview_is_stale(&path)
        && !matches!(cached, Err(FetchError::Transient | FetchError::Permanent))
    {
        return cached;
    }
    let downloaded = async {
        let bytes = {
            let _permit = DOWNLOADS
                .acquire()
                .await
                .map_err(|_| FetchError::Transient)?;
            crate::images::fetch::download_image(http, url, max_bytes).await?
        };
        let (width, height) = image_dimensions(&bytes).ok_or(FetchError::Permanent)?;
        let path = crate::images::preview_files::store_preview(url, &bytes)
            .map_err(|_| FetchError::Transient)?;
        Ok(ImageFile {
            path,
            width,
            height,
            fits: crate::images::decoded::preview_fits(&bytes),
        })
    }
    .await;
    downloaded.or_else(|error| cached.map_err(|_| error))
}

#[cfg(test)]
mod tests {
    use super::{FetchError, Instant, Lookup, RETRY, clip_slug};

    #[test]
    fn retries_passing_failures_after_a_delay() {
        let now = Instant::now();
        let permanent = Lookup::new(Err(FetchError::Permanent), None::<u8>);
        assert_eq!(permanent.current(now + RETRY * 2), Some(Some(None)));
        let transient = Lookup::new(Err(FetchError::Transient), None::<u8>);
        assert_eq!(transient.current(now), Some(None));
        assert_eq!(transient.current(now + RETRY * 2), None);
    }

    #[test]
    fn only_imgur_links_to_one_image_have_a_preview() {
        let image = |url| super::preview_image_url(url);
        let abc = Some("https://i.imgur.com/aBc1234.jpg".to_string());
        assert_eq!(image("https://imgur.com/aBc1234"), abc);
        assert_eq!(image("https://www.imgur.com/aBc1234/?x=1#y"), abc);
        for page in [
            "https://imgur.com/a/aBc1234",
            "https://imgur.com/gallery/aBc1234",
            "https://imgur.com/t/cats/aBc1234",
            "https://imgur.com/",
        ] {
            assert_eq!(image(page), None, "{page}");
        }
    }

    #[test]
    fn formats_clip_dates() {
        let formatted = super::format_date("2026-12-18T11:52:59Z");
        assert!(formatted.starts_with("Dec 18"), "{formatted}");
        assert_eq!(super::format_date("not a date"), "not a date");
    }

    #[test]
    fn parses_clip_links() {
        assert_eq!(
            clip_slug("https://clips.twitch.tv/DeliciousDelightfulPicklesWOOP").as_deref(),
            Some("DeliciousDelightfulPicklesWOOP")
        );
        assert_eq!(
            clip_slug("https://www.twitch.tv/xqc/clip/DeliciousDelightfulPicklesWOOP?t=1s")
                .as_deref(),
            Some("DeliciousDelightfulPicklesWOOP")
        );
        assert_eq!(
            clip_slug("https://clips.twitch.tv/AmusedWrongGullDoritosChip-Qto0Thw4IQ_fW4rG")
                .as_deref(),
            Some("AmusedWrongGullDoritosChip-Qto0Thw4IQ_fW4rG")
        );
        assert_eq!(
            clip_slug(
                "https://www.twitch.tv/c_a_k_e/clip/AmusedWrongGullDoritosChip-Qto0Thw4IQ_fW4rG?tt_content=url&tt_medium=clips_api"
            )
            .as_deref(),
            Some("AmusedWrongGullDoritosChip-Qto0Thw4IQ_fW4rG")
        );
        assert_eq!(
            clip_slug(
                "https://clips.twitch.tv/embed?clip=AmusedWrongGullDoritosChip-Qto0Thw4IQ_fW4rG"
            )
            .as_deref(),
            Some("AmusedWrongGullDoritosChip-Qto0Thw4IQ_fW4rG")
        );
        assert_eq!(clip_slug("https://www.twitch.tv/xqc"), None);
        assert_eq!(clip_slug("https://example.com/clip/abc"), None);
    }
}
