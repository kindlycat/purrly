//! Inline previews for links in chat messages: direct image links
//! (by extension), Imgur pages, 7TV emote pages, and any other link whose
//! response is an image (`Content-Type: image/*`, discovered in the
//! background) are shown as an image below the message, like FrankerFaceZ
//! does; Twitch clip links get a card with the thumbnail, streamer, game,
//! clipper and view count.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};

use gpui_kit::http_client::{
    AsyncBody, HttpClient, HttpRequestExt as _, RedirectPolicy, Request, http,
};

/// Maximum size of a preview, in logical pixels (aspect ratio is kept).
const MAX_WIDTH: f32 = 300.0;
const MAX_HEIGHT: f32 = 250.0;

const IMAGE_EXTENSIONS: [&str; 8] = [
    ".jpg", ".jpeg", ".png", ".gif", ".webp", ".bmp", ".jfif", ".avif",
];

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
        let id = path.split(['/', '?', '#']).next().unwrap_or("").trim();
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
type ClipCache = Mutex<HashMap<String, (Option<ClipInfo>, std::time::Instant)>>;

fn clips() -> &'static ClipCache {
    static CLIPS: OnceLock<ClipCache> = OnceLock::new();
    CLIPS.get_or_init(|| Mutex::new(HashMap::new()))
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

/// The display size of a clip thumbnail (half the 300×170 preview width).
pub const CLIP_THUMBNAIL_SIZE: (f32, f32) = (150.0, 85.0);

/// A clip's creation time (`2026-12-18T11:52:59Z`) as a local date like
/// "Dec 18" (with the year appended when it is not the current one).
pub fn format_date(rfc3339: &str) -> String {
    let field =
        |range: std::ops::Range<usize>| rfc3339.get(range).and_then(|s| s.parse::<i32>().ok());
    let (Some(year), Some(month), Some(day), Some(hour), Some(minute), Some(second)) = (
        field(0..4),
        field(5..7),
        field(8..10),
        field(11..13),
        field(14..16),
        field(17..19),
    ) else {
        return rfc3339.to_string();
    };
    // SAFETY: timegm/localtime_r only read the `tm` they are given or fill
    // the one passed to them; they do not touch globals through us.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    tm.tm_year = year - 1900;
    tm.tm_mon = month - 1;
    tm.tm_mday = day;
    tm.tm_hour = hour;
    tm.tm_min = minute;
    tm.tm_sec = second;
    let secs = unsafe { libc::timegm(&mut tm) };
    let mut local: libc::tm = unsafe { std::mem::zeroed() };
    let mut now: libc::tm = unsafe { std::mem::zeroed() };
    unsafe {
        libc::localtime_r(&secs, &mut local);
        let t = libc::time(std::ptr::null_mut());
        libc::localtime_r(&t, &mut now);
    }
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let month = MONTHS.get(local.tm_mon as usize).copied().unwrap_or("");
    if local.tm_year == now.tm_year {
        format!("{month} {}", local.tm_mday)
    } else {
        format!("{month} {}, {}", local.tm_mday, local.tm_year + 1900)
    }
}

/// The clip card data for a link, fetched in the background on first use
/// (a redraw is triggered when it arrives). `None` for non-clip links and
/// while the lookup is pending or failed.
pub fn resolve_clip(url: &str, cx: &mut gpui_kit::App) -> Option<ClipInfo> {
    let slug = clip_slug(url)?;
    if let Ok(clips) = clips().lock()
        && let Some((known, at)) = clips.get(&slug)
        && (known.is_some() || at.elapsed() < CLIP_RETRY)
    {
        return known.clone();
    }
    let key = format!("clip:{slug}");
    if claim(&key) {
        let Some((client_id, token)) = helix_auth().lock().ok().and_then(|a| a.clone()) else {
            release(&key);
            return None;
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
            cx.update(|cx| cx.refresh_windows());
        })
        .detach();
    }
    None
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

/// `url -> Some((width, height))` once known; `None` when the fetch failed.
type SizeCache = Mutex<HashMap<String, Option<(u32, u32)>>>;

fn sizes() -> &'static SizeCache {
    static SIZES: OnceLock<SizeCache> = OnceLock::new();
    SIZES.get_or_init(|| Mutex::new(HashMap::new()))
}

/// `url -> Some(image_url)` when a link that does not look like an image by
/// its URL turned out to serve an image; `None` when it did not.
fn probed() -> &'static Mutex<HashMap<String, Option<String>>> {
    static PROBED: OnceLock<Mutex<HashMap<String, Option<String>>>> = OnceLock::new();
    PROBED.get_or_init(|| Mutex::new(HashMap::new()))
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
/// be an image (`Content-Type: image/*`), probed in the background. Returns
/// `None` until the probe finishes, or when the link is not an image.
pub fn resolve_preview_url(url: &str, cx: &mut gpui_kit::App) -> Option<String> {
    if let Some(image_url) = preview_image_url(url) {
        return Some(image_url);
    }
    if let Ok(probed) = probed().lock()
        && let Some(known) = probed.get(url)
    {
        return known.clone();
    }
    // Not known to be an image by its URL: check its content type once.
    if claim(url) {
        let http = cx.http_client();
        let url = url.to_string();
        cx.spawn(async move |cx| {
            let url_for_fetch = url.clone();
            let result = cx
                .background_executor()
                .spawn(async move { probe_image(&http, &url_for_fetch).await })
                .await;
            let image_url = match result {
                Ok(is_image) => is_image.then(|| url.clone()),
                Err(_) => None,
            };
            if let Ok(mut probed) = probed().lock() {
                probed.insert(url.clone(), image_url);
            }
            release(&url);
            cx.update(|cx| cx.refresh_windows());
        })
        .detach();
    }
    None
}

/// Whether `url` answers with an `image/*` content type (following
/// redirects).
async fn probe_image(http: &Arc<dyn HttpClient>, url: &str) -> anyhow::Result<bool> {
    let req = Request::builder()
        .method(http::Method::GET)
        .uri(url)
        .follow_redirects(RedirectPolicy::FollowAll)
        .body(AsyncBody::empty())?;
    let resp = http.send(req).await?;
    if !resp.status().is_success() {
        return Ok(false);
    }
    let is_image = resp
        .headers()
        .get(http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.trim().to_ascii_lowercase().starts_with("image/"));
    Ok(is_image)
}

/// The display size for a preview image (scaled down to fit within
/// [`MAX_WIDTH`] × [`MAX_HEIGHT`], never upscaled). Returns `None` while the
/// image's dimensions are being fetched (a redraw is triggered when they
/// arrive) and when the image could not be loaded.
pub fn preview_size(url: &str, cx: &mut gpui_kit::App) -> Option<(f32, f32)> {
    if let Ok(sizes) = sizes().lock()
        && let Some(known) = sizes.get(url)
    {
        return known.map(fit);
    }
    // Start one fetch per URL.
    if claim(url) {
        let http = cx.http_client();
        let url = url.to_string();
        cx.spawn(async move |cx| {
            let url_for_fetch = url.clone();
            let fetch = cx
                .background_executor()
                .spawn(async move { fetch_dimensions(&http, &url_for_fetch).await });
            let dims = fetch.await.ok();
            if let Ok(mut sizes) = sizes().lock() {
                sizes.insert(url.clone(), dims);
            }
            release(&url);
            cx.update(|cx| cx.refresh_windows());
        })
        .detach();
    }
    None
}

fn fit((width, height): (u32, u32)) -> (f32, f32) {
    let (w, h) = (width as f32, height as f32);
    if w <= 0.0 || h <= 0.0 {
        return (0.0, 0.0);
    }
    let scale = (MAX_WIDTH / w).min(MAX_HEIGHT / h).min(1.0);
    (w * scale, h * scale)
}

async fn fetch_dimensions(http: &Arc<dyn HttpClient>, url: &str) -> anyhow::Result<(u32, u32)> {
    let req = Request::builder()
        .method(http::Method::GET)
        .uri(url)
        .follow_redirects(RedirectPolicy::FollowAll)
        .body(AsyncBody::empty())?;
    let resp = http.send(req).await?;
    if !resp.status().is_success() {
        return Err(anyhow::anyhow!("HTTP {}", resp.status()));
    }
    let mut body = resp.into_body();
    use futures_lite::io::AsyncReadExt as _;
    let mut bytes = Vec::new();
    body.read_to_end(&mut bytes).await?;
    let reader = image::ImageReader::new(std::io::Cursor::new(&bytes)).with_guessed_format()?;
    Ok(reader.into_dimensions()?)
}

#[cfg(test)]
mod tests {
    use super::clip_slug;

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
