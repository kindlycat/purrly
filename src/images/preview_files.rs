//! The files of link previews and their shrunk copies, which are kept for a day.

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

/// How much disk space all preview files may take; beyond that the oldest are
/// deleted.
const PREVIEW_DISK_BYTES: u64 = 5 * 1024 * 1024 * 1024;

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

/// Where the shrunk copy of the preview file at `path` is kept.
fn small_path(path: &std::path::Path) -> PathBuf {
    path.with_extension("small")
}

/// The shrunk copy of the preview file at `path`, which was written at
/// `modified`. `None` when there is none, or it was made from an older file.
pub(super) fn read_small(
    path: &std::path::Path,
    modified: std::time::SystemTime,
) -> Option<Vec<u8>> {
    let small = small_path(path);
    let made_from = std::fs::metadata(&small).and_then(|m| m.modified()).ok()?;
    (made_from == modified).then(|| std::fs::read(small).ok())?
}

/// Keeps `image` as the shrunk copy of the preview file at `path`. It gets the
/// time of that file, so both expire together, and a new download is noticed.
pub(super) fn store_small(
    path: &std::path::Path,
    modified: std::time::SystemTime,
    image: &image::RgbaImage,
) -> Result<()> {
    let mut png = Vec::new();
    image.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)?;
    let small = small_path(path);
    write_whole(&small, &png)?;
    let file = std::fs::File::options().write(true).open(small)?;
    file.set_modified(modified)?;
    Ok(())
}

/// Writes the preview file for `url`, making room for it if needed.
pub fn store_preview(url: &str, bytes: &[u8]) -> Result<PathBuf> {
    let path = preview_path(url);
    write_whole(&path, bytes)?;
    forget(&prune_to_size(&preview_cache_dir(), PREVIEW_DISK_BYTES));
    Ok(path)
}

/// Deletes all preview files.
pub fn clear_previews() {
    forget(&prune_to_size(&preview_cache_dir(), 0));
}

/// Deletes the preview files older than [`PREVIEW_TTL_SECS`], and the oldest ones
/// over [`PREVIEW_DISK_BYTES`].
pub fn prune_previews() {
    super::cache::prune_partial(&preview_cache_dir());
    forget(&prune_dir(
        &preview_cache_dir(),
        std::time::Duration::from_secs(PREVIEW_TTL_SECS),
    ));
    forget(&prune_to_size(&preview_cache_dir(), PREVIEW_DISK_BYTES));
}

fn forget(removed: &[PathBuf]) {
    if !removed.is_empty() {
        crate::images::preview::forget(removed);
    }
}

fn is_preview_file(path: &std::path::Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.starts_with(PREVIEW_PREFIX))
}

/// Deletes the oldest preview files in `dir` until the rest take no more than
/// `max_bytes`. Returns the deleted paths.
fn prune_to_size(dir: &std::path::Path, max_bytes: u64) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<_> = entries
        .flatten()
        .filter(|entry| is_preview_file(&entry.path()))
        .filter_map(|entry| {
            let file = entry.metadata().ok().filter(|m| m.is_file())?;
            Some((file.modified().ok()?, file.len(), entry.path()))
        })
        .collect();
    let mut total: u64 = files.iter().map(|(_, size, _)| size).sum();
    if total <= max_bytes {
        return Vec::new();
    }
    files.sort();
    let mut removed = Vec::new();
    for (_, size, path) in files {
        if total <= max_bytes {
            break;
        }
        if std::fs::remove_file(&path).is_ok() {
            total -= size;
            removed.push(path);
        }
    }
    removed
}

/// Deletes the preview files in `dir` older than `max_age`. Returns the
/// deleted paths.
fn prune_dir(dir: &std::path::Path, max_age: std::time::Duration) -> Vec<PathBuf> {
    expired_files(dir, max_age)
        .into_iter()
        .filter(|path| is_preview_file(path))
        .filter(|path| std::fs::remove_file(path).is_ok())
        .collect()
}

/// Reads the image at `url` from its file, or downloads it again when that is
/// gone.
pub fn load_image_bytes(
    url: &str,
    cx: &mut gpui_kit::App,
) -> gpui_kit::Task<Result<Vec<u8>, FetchError>> {
    let on_disk = resolved_images()
        .lock()
        .ok()
        .and_then(|m| m.get(url).cloned())
        .unwrap_or_else(|| preview_path(url));
    let url = url.to_string();
    let http = cx.http_client();
    let max_bytes = crate::config::settings().preview_max_bytes();
    cx.background_executor().spawn(async move {
        if let Ok(bytes) = std::fs::read(&on_disk) {
            return Ok(bytes);
        }
        let bytes = download_image(&http, &url, max_bytes).await?;
        if image::guess_format(&bytes).is_ok() {
            let _ = store_preview(&url, &bytes);
        }
        Ok(bytes)
    })
}

#[cfg(test)]
mod tests {
    use super::{prune_dir, prune_to_size};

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

    #[test]
    fn deletes_the_oldest_preview_files_over_the_size_limit() {
        let dir = std::env::temp_dir().join(format!("purrly-prune-size-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let start = std::time::SystemTime::now();
        // Not in the order of their names.
        for (age, name) in [
            (1, "preview_a"),
            (3, "preview_b"),
            (2, "preview_c"),
            (4, "emote"),
        ] {
            std::fs::write(dir.join(name), [0; 10]).unwrap();
            let file = std::fs::File::options()
                .write(true)
                .open(dir.join(name))
                .unwrap();
            file.set_modified(start - std::time::Duration::from_secs(age * 60))
                .unwrap();
        }
        // The other file does not count.
        assert!(prune_to_size(&dir, 30).is_empty());
        assert_eq!(prune_to_size(&dir, 29), [dir.join("preview_b")]);
        assert_eq!(prune_to_size(&dir, 10), [dir.join("preview_c")]);
        assert!(dir.join("preview_a").exists() && dir.join("emote").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
