//! The files of link previews, which are kept for a day.

use std::path::PathBuf;

use anyhow::Result;

use super::cache::{expired_files, file_is_stale, fnv1a, resolved_images, write_whole};
use super::fetch::{FetchError, download_image};

/// Where downloaded previews are kept, apart from the emote images.
fn preview_cache_dir() -> PathBuf {
    crate::config::data_dir().join("Purrly").join("cache")
}

/// How long a preview file is kept; after that it is deleted, and the image is
/// downloaded again when next shown.
const PREVIEW_TTL_SECS: u64 = 24 * 60 * 60;

/// The largest image file the viewer downloads. No lower than the highest limit
/// for previews, so that every previewed image opens.
const VIEWER_MAX_BYTES: usize = 100 * 1024 * 1024;

/// How long a download for the viewer may take.
const VIEWER_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5 * 60);

const PREVIEW_PREFIX: &str = "preview_";

/// Where the image at `url` is kept for previews and the viewer.
pub fn preview_path(url: &str) -> PathBuf {
    preview_cache_dir().join(format!("{PREVIEW_PREFIX}{:016x}.img", fnv1a(url)))
}

pub(super) fn is_preview(resource: &gpui_kit::Resource) -> bool {
    matches!(resource, gpui_kit::Resource::Path(path)
        if path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with(PREVIEW_PREFIX)))
}

/// Whether the preview file at `path` is due for a new download.
pub fn preview_is_stale(path: &std::path::Path) -> bool {
    file_is_stale(path, PREVIEW_TTL_SECS)
}

/// Writes the preview file for `url`.
pub fn store_preview(url: &str, bytes: &[u8]) -> Result<PathBuf> {
    let path = preview_path(url);
    write_whole(&path, bytes)?;
    Ok(path)
}

/// Deletes the preview files older than [`PREVIEW_TTL_SECS`].
pub fn prune_previews() {
    super::cache::prune_partial(&preview_cache_dir());
    let removed = prune_dir(
        &preview_cache_dir(),
        std::time::Duration::from_secs(PREVIEW_TTL_SECS),
    );
    if !removed.is_empty() {
        crate::images::preview::forget(&removed);
    }
}

/// Deletes the preview files in `dir` older than `max_age`. Returns the
/// deleted paths.
fn prune_dir(dir: &std::path::Path, max_age: std::time::Duration) -> Vec<PathBuf> {
    let is_preview = |path: &PathBuf| {
        path.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with(PREVIEW_PREFIX))
    };
    expired_files(dir, max_age)
        .into_iter()
        .filter(is_preview)
        .filter(|path| std::fs::remove_file(path).is_ok())
        .collect()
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
    type LoadedFn = Box<dyn FnOnce(Vec<u8>, &mut gpui_kit::App)>;
    thread_local! {
        /// The callbacks waiting for each URL being downloaded.
        static WAITERS: std::cell::RefCell<std::collections::HashMap<String, Vec<LoadedFn>>> =
            std::cell::RefCell::default();
    }

    let on_disk = resolved_images()
        .lock()
        .ok()
        .and_then(|m| m.get(url).cloned())
        .unwrap_or_else(|| preview_path(url));
    if let Ok(bytes) = std::fs::read(&on_disk) {
        loaded(bytes, cx);
        return;
    }
    let url_owned = url.to_string();
    let waiting = WAITERS.with_borrow_mut(|waiters| {
        let list = waiters.entry(url_owned.clone()).or_default();
        list.push(Box::new(loaded));
        list.len()
    });
    if waiting > 1 {
        return;
    }

    let http = cx.http_client();
    cx.spawn(async move |cx| {
        let url_for_fetch = url_owned.clone();
        let fetch = cx.background_executor().spawn(async move {
            let bytes =
                download_image(&http, &url_for_fetch, VIEWER_MAX_BYTES, VIEWER_TIMEOUT).await?;
            if image::guess_format(&bytes).is_ok() {
                let _ = store_preview(&url_for_fetch, &bytes);
            }
            Ok::<Vec<u8>, FetchError>(bytes)
        });
        let result = fetch.await;
        let queued = WAITERS.with_borrow_mut(|waiters| waiters.remove(&url_owned));
        if let Ok(bytes) = result {
            let all = queued.unwrap_or_default();
            cx.update(|cx| {
                for f in all {
                    f(bytes.clone(), cx);
                }
            });
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::prune_dir;

    #[test]
    fn prunes_expired_preview_files_only() {
        let dir = std::env::temp_dir().join(format!("purrly-prune-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let start = std::time::SystemTime::now();
        for (age, name) in ["preview_new", "preview_mid", "preview_old", "emote"]
            .iter()
            .enumerate()
        {
            let file = std::fs::File::create(dir.join(name)).unwrap();
            file.set_modified(start - std::time::Duration::from_secs(age as u64 * 60))
                .unwrap();
        }
        assert_eq!(
            prune_dir(&dir, std::time::Duration::from_secs(90)),
            vec![dir.join("preview_old")]
        );
        assert!(dir.join("preview_new").exists() && dir.join("preview_mid").exists());
        assert!(dir.join("emote").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
