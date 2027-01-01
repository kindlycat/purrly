//! Previews of the links in messages.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use http_client::HttpClient;
use purrly_core::images::fetch::{FetchError, download_image, image_dimensions};
use purrly_core::images::files::{
    expired_files, file_is_stale, fnv1a, prune_partial, prune_to_size, write_whole,
};
use purrly_core::images::preview::{
    clip_slug, fetch_clip, format_date, preview_image_url, probe_image,
};
use purrly_core::paths;

use crate::account::Account;

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum LinkPreview {
    /// The size is in pixels.
    Image {
        file: String,
        width: u32,
        height: u32,
    },
    /// The image is over the limit. Its size in bytes, if the server told it.
    TooLarge {
        bytes: Option<u64>,
    },
    Clip {
        clip: ClipCard,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ClipCard {
    pub title: String,
    pub channel: String,
    /// May be empty.
    pub game: String,
    /// Who made the clip.
    pub creator: String,
    pub views: u64,
    /// The day it was made, such as `Dec 18`.
    pub date: String,
    /// The file with its picture.
    pub picture: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error, uniffi::Error)]
pub enum PreviewError {
    #[error("this may work later")]
    TryLater,
}

/// How long the images are kept.
const TTL_SECS: u64 = 24 * 60 * 60;

/// Larger ones would take too much memory while they are made smaller.
const MAX_PIXELS: u64 = 50_000_000;

fn folder() -> PathBuf {
    paths::cache_dir().join("previews")
}

/// How much room the images may take.
const MAX_DISK_BYTES: u64 = 200 * 1024 * 1024;

static ROOM: Room = Room::new(MAX_DISK_BYTES);

/// The room in a folder. What is in it is added up as files come in, so that the
/// folder is not read for each of them.
pub(crate) struct Room {
    max_bytes: u64,
    /// At least as much as the files take. `None` until they were counted.
    used: Mutex<Option<u64>>,
}

impl Room {
    pub(crate) const fn new(max_bytes: u64) -> Self {
        Self {
            max_bytes,
            used: Mutex::new(None),
        }
    }

    /// A file with `bytes` was written into `folder`. Deletes the oldest ones if
    /// there is no room left, and a few more, so that the next ones have some.
    pub(crate) fn add(&self, folder: &Path, bytes: u64) {
        let mut used = self.used.lock().unwrap_or_else(|e| e.into_inner());
        let now = used.map(|used| used + bytes);
        *used = Some(match now {
            Some(now) if now <= self.max_bytes => now,
            _ => self.make(folder),
        });
    }

    /// Counts the files anew.
    fn count(&self, folder: &Path) {
        let mut used = self.used.lock().unwrap_or_else(|e| e.into_inner());
        *used = Some(self.make(folder));
    }

    /// Returns how much the files take then.
    fn make(&self, folder: &Path) -> u64 {
        let used = size(folder);
        if used <= self.max_bytes {
            return used;
        }
        prune_to_size(folder, self.max_bytes / 10 * 9, |_| true);
        size(folder)
    }
}

/// How much the files in `folder` take.
fn size(folder: &Path) -> u64 {
    let files = std::fs::read_dir(folder).into_iter().flatten().flatten();
    files
        .filter_map(|file| file.metadata().ok().filter(|m| m.is_file()))
        .map(|file| file.len())
        .sum()
}

/// Deletes the images that are too old, and the oldest ones over the limit.
pub fn prune() {
    prune_partial(&folder());
    for file in expired_files(&folder(), Duration::from_secs(TTL_SECS)) {
        let _ = std::fs::remove_file(file);
    }
    ROOM.count(&folder());
}

pub async fn preview(
    account: &Arc<Account>,
    http: &Arc<dyn HttpClient>,
    url: &str,
    max_megabytes: u32,
) -> Result<Option<LinkPreview>, PreviewError> {
    let max_bytes = max_megabytes.clamp(1, 100) as usize * 1024 * 1024;
    if let Some(slug) = clip_slug(url) {
        // Signed out, or a new clip that is not known yet.
        let helix = account.helix(http).ok_or(PreviewError::TryLater)?;
        let clip = fetch_clip(&helix, &slug).await.ok().flatten();
        let clip = clip.ok_or(PreviewError::TryLater)?;
        let picture = match image(http, &clip.thumbnail_url, max_bytes).await {
            Ok(Some(LinkPreview::Image { file, .. })) => Some(file),
            _ => None,
        };
        let clip = ClipCard {
            date: format_date(&clip.created_at),
            title: clip.title,
            channel: clip.broadcaster,
            game: clip.game,
            creator: clip.creator,
            views: clip.view_count,
            picture,
        };
        return Ok(Some(LinkPreview::Clip { clip }));
    }
    let address = match preview_image_url(url) {
        Some(address) => address,
        None => match probe_image(http, url).await {
            Ok(true) => url.to_string(),
            Err(FetchError::Transient) => return Err(PreviewError::TryLater),
            _ => return Ok(None),
        },
    };
    image(http, &address, max_bytes).await
}

async fn image(
    http: &Arc<dyn HttpClient>,
    url: &str,
    max_bytes: usize,
) -> Result<Option<LinkPreview>, PreviewError> {
    let path = folder().join(format!("{:016x}.img", fnv1a(url)));
    let saved = path.clone();
    let saved = smol::unblock(move || {
        let fresh = !file_is_stale(&saved, TTL_SECS);
        let bytes = fresh.then(|| std::fs::read(&saved).ok())??;
        Some(described(&saved, &bytes, max_bytes))
    });
    if let Some(found) = saved.await {
        return Ok(found);
    }
    let bytes = match download_image(http, url, max_bytes).await {
        Ok(bytes) => bytes,
        Err(FetchError::TooLarge(bytes)) => return Ok(Some(LinkPreview::TooLarge { bytes })),
        Err(FetchError::Permanent) => return Ok(None),
        Err(FetchError::Transient) => return Err(PreviewError::TryLater),
    };
    smol::unblock(move || {
        let found = described(&path, &bytes, max_bytes);
        if found.is_some() {
            write_whole(&path, &bytes).map_err(|_| PreviewError::TryLater)?;
            ROOM.add(&folder(), bytes.len() as u64);
        }
        Ok(found)
    })
    .await
}

/// The image `bytes` in the file `path`. `None` when it can't be shown.
fn described(path: &Path, bytes: &[u8], max_bytes: usize) -> Option<LinkPreview> {
    if bytes.len() > max_bytes {
        let bytes = Some(bytes.len() as u64);
        return Some(LinkPreview::TooLarge { bytes });
    }
    let (width, height) = image_dimensions(bytes)?;
    let pixels = u64::from(width) * u64::from(height);
    (pixels > 0 && pixels <= MAX_PIXELS).then(|| LinkPreview::Image {
        file: path.to_string_lossy().into_owned(),
        width,
        height,
    })
}

/// Whether a link leads to an image, as far as its address tells. Pages of emotes
/// have more to see than the image.
#[uniffi::export]
pub fn is_image_link(url: String) -> bool {
    preview_image_url(&url)
        .is_some_and(|image| image.starts_with(&url) || !image.starts_with("https://cdn.7tv.app/"))
}
