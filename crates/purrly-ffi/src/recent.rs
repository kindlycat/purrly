//! The emotes last sent in each channel, kept in a file.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, OnceLock};

use purrly_core::{chat::recent_emotes, paths};

/// How many are kept for a channel.
const MAX: usize = 40;

/// By login.
type Channels = HashMap<String, Vec<String>>;

fn file() -> PathBuf {
    paths::app_dir().join("recent_emotes.json")
}

/// Read from the file when first needed.
fn channels() -> MutexGuard<'static, Channels> {
    static CHANNELS: OnceLock<Mutex<Channels>> = OnceLock::new();
    let channels = CHANNELS.get_or_init(|| {
        let saved = std::fs::read(file()).ok();
        let saved = saved.and_then(|bytes| serde_json::from_slice(&bytes).ok());
        Mutex::new(saved.unwrap_or_default())
    });
    channels.lock().unwrap_or_else(|e| e.into_inner())
}

/// The names of the emotes last sent in the channel `login`, latest first.
pub fn get(login: &str) -> Vec<String> {
    channels().get(login).cloned().unwrap_or_default()
}

/// Remembers the emotes sent in the channel `login` and saves them.
pub fn add(login: &str, used: &[&str]) {
    let mut channels = channels();
    let names = channels.entry(login.to_string()).or_default();
    recent_emotes::add(names, used);
    names.truncate(MAX);
    drop(channels);
    smol::unblock(save).detach();
}

/// Writes what is there now, so it does not matter in which order saves run.
fn save() {
    let channels = channels();
    let Ok(bytes) = serde_json::to_vec(&*channels) else {
        return;
    };
    // A file that was written only in part would lose all of them.
    let (path, partial) = (file(), file().with_extension("partial"));
    // Not saved, they are only forgotten at the next start.
    let _ = std::fs::create_dir_all(paths::app_dir())
        .and_then(|()| std::fs::write(&partial, bytes))
        .and_then(|()| std::fs::rename(&partial, path));
}
