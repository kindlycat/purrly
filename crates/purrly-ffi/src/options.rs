//! The settings of the app that the core needs.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use purrly_core::chat::names::NameStyle;
use purrly_core::net::proxy;
use purrly_core::options as core_options;

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct Options {
    pub names: Names,
    /// How many rows a channel keeps, at least 50.
    pub max_rows: u32,
    /// Get messages past Twitch that are the same as the one before.
    pub allow_duplicates: bool,
    /// Whether 7TV, BetterTTV and FrankerFaceZ are reached through the proxy.
    pub proxy: bool,
}

/// Which names are shown of users whose display name differs from their login.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum Names {
    Both,
    DisplayName,
    Login,
}

/// How many rows are kept by default.
pub const MAX_ROWS: usize = 1000;
const MIN_ROWS: usize = 50;

static ROWS: AtomicUsize = AtomicUsize::new(MAX_ROWS);
static ALLOW_DUPLICATES: AtomicBool = AtomicBool::new(true);

pub fn max_rows() -> usize {
    ROWS.load(Ordering::Relaxed)
}

pub fn allow_duplicates() -> bool {
    ALLOW_DUPLICATES.load(Ordering::Relaxed)
}

impl Options {
    pub fn apply(&self) {
        core_options::set(core_options::Options {
            name_style: match self.names {
                Names::Both => NameStyle::Both,
                Names::DisplayName => NameStyle::DisplayName,
                Names::Login => NameStyle::Login,
            },
            ..core_options::get()
        });
        ROWS.store(MIN_ROWS.max(self.max_rows as usize), Ordering::Relaxed);
        ALLOW_DUPLICATES.store(self.allow_duplicates, Ordering::Relaxed);
        proxy::apply(self.proxy);
    }
}
