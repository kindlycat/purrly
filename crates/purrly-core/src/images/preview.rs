//! What links in chat messages can be previewed as: an image, or a Twitch clip.

use std::sync::Arc;

use http_client::{AsyncBody, HttpClient, HttpRequestExt as _, RedirectPolicy, Request, http};

use super::fetch::{FetchError, no_response, status_error};
use crate::twitch::Helix;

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

/// Looks up the clip `slug`. `None` when there is none, or not yet: a new one
/// takes a while to be known.
pub async fn fetch_clip(helix: &Helix, slug: &str) -> anyhow::Result<Option<ClipInfo>> {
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

/// Whether `url` answers with an `image/*` content type (following
/// redirects). Only the headers are read.
pub async fn probe_image(http: &Arc<dyn HttpClient>, url: &str) -> Result<bool, FetchError> {
    let req = Request::builder()
        .method(http::Method::GET)
        .uri(url)
        .follow_redirects(RedirectPolicy::FollowAll)
        .extension(crate::net::http::HeadersOnly)
        .extension(crate::net::http::PublicOnly)
        .body(AsyncBody::empty())
        .map_err(|_| FetchError::Permanent)?;
    let resp = http.send(req).await.map_err(no_response)?;
    if !resp.status().is_success() {
        return Err(status_error(resp.status()));
    }
    let is_image = resp
        .headers()
        .get(http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.trim().to_ascii_lowercase().starts_with("image/"));
    Ok(is_image)
}

#[cfg(test)]
mod tests {
    use super::{clip_slug, format_date, preview_image_url};

    #[test]
    fn only_imgur_links_to_one_image_have_a_preview() {
        let image = |url| preview_image_url(url);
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
        let formatted = format_date("2026-12-18T11:52:59Z");
        assert!(formatted.starts_with("Dec 18"), "{formatted}");
        assert_eq!(format_date("not a date"), "not a date");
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
