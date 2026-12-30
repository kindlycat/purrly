//! Where the app keeps its files.

use std::path::PathBuf;
use std::sync::OnceLock;

static CHOSEN: OnceLock<Folders> = OnceLock::new();

struct Folders {
    app: PathBuf,
    cache: PathBuf,
}

/// Chooses the folders for the app's files and for its cache. For phones, which
/// give each app its own; must be called before anything is read or written.
pub fn set_dirs(app: PathBuf, cache: PathBuf) {
    let _ = CHOSEN.set(Folders { app, cache });
}

/// Keeps everything in `dir`, the cache too.
pub fn set_app_dir(dir: PathBuf) {
    let cache = dir.join("cache");
    set_dirs(dir, cache);
}

/// The folder with the files that can't be had again: `Purrly` in [`data_dir`],
/// unless another one was chosen.
pub fn app_dir() -> PathBuf {
    match CHOSEN.get() {
        Some(folders) => folders.app.clone(),
        None => test_dir().unwrap_or_else(|| data_dir().join("Purrly")),
    }
}

/// The folder with the files that are downloaded again when they are missing.
/// All of it is ours: clearing the cache deletes it.
pub fn cache_dir() -> PathBuf {
    match CHOSEN.get() {
        Some(folders) => folders.cache.clone(),
        None => test_dir().map_or_else(default_cache_dir, |dir| dir.join("cache")),
    }
}

/// Tests never use the folders of the user.
fn test_dir() -> Option<PathBuf> {
    cfg!(any(test, feature = "test-dirs"))
        .then(|| std::env::temp_dir().join(format!("purrly-test-{}", std::process::id())))
}

/// `~/Library/Caches/Purrly` on macOS, `%LOCALAPPDATA%\Purrly\cache` on Windows,
/// `Purrly` in `$XDG_CACHE_HOME` (or `~/.cache`) elsewhere.
fn default_cache_dir() -> PathBuf {
    if cfg!(target_os = "macos") {
        return home_dir().join("Library/Caches/Purrly");
    }
    let chosen = |var| std::env::var_os(var).filter(|v| !v.is_empty());
    if cfg!(target_os = "windows") {
        let local =
            chosen("LOCALAPPDATA").map_or_else(|| home_dir().join("AppData/Local"), PathBuf::from);
        return local.join("Purrly").join("cache");
    }
    chosen("XDG_CACHE_HOME")
        .map_or_else(|| home_dir().join(".cache"), PathBuf::from)
        .join("Purrly")
}

/// Per-user application data directory: `~/Library/Application Support` on
/// macOS, `%APPDATA%` on Windows, `$XDG_DATA_HOME` (or `~/.local/share`)
/// elsewhere.
pub fn data_dir() -> PathBuf {
    if cfg!(target_os = "macos") {
        return home_dir().join("Library/Application Support");
    }
    if cfg!(target_os = "windows")
        && let Some(dir) = std::env::var_os("APPDATA").filter(|v| !v.is_empty())
    {
        return PathBuf::from(dir);
    }
    if let Some(dir) = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(dir);
    }
    home_dir().join(".local/share")
}

/// The user's home directory (`%USERPROFILE%` on Windows, `$HOME` elsewhere),
/// falling back to the current directory so a missing variable is not fatal.
pub fn home_dir() -> PathBuf {
    for var in ["HOME", "USERPROFILE"] {
        if let Some(dir) = std::env::var_os(var).filter(|v| !v.is_empty()) {
            return PathBuf::from(dir);
        }
    }
    PathBuf::from(".")
}
