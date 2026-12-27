//! Where the app keeps its files.

use std::path::PathBuf;
use std::sync::OnceLock;

static APP_DIR: OnceLock<PathBuf> = OnceLock::new();

/// Chooses the folder for the app's files. For phones, which give each app its
/// own; must be called before anything is read or written.
pub fn set_app_dir(dir: PathBuf) {
    let _ = APP_DIR.set(dir);
}

/// The folder with the app's files: `Purrly` in [`data_dir`], unless another one
/// was chosen.
pub fn app_dir() -> PathBuf {
    let chosen = APP_DIR.get().cloned();
    chosen.unwrap_or_else(|| data_dir().join("Purrly"))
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
