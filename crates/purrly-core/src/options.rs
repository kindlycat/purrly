//! The settings that the core itself needs. The app that has the settings hands
//! them over with [`set`] whenever they change.

use std::sync::RwLock;

use crate::chat::names::NameStyle;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Options {
    /// The skin tone of emoji written without one: 0 for none, 1 to 5.
    pub emoji_tone: u8,
    /// Which names of a user are shown.
    pub name_style: NameStyle,
}

static OPTIONS: RwLock<Options> = RwLock::new(Options {
    emoji_tone: 0,
    name_style: NameStyle::Both,
});

pub fn get() -> Options {
    *OPTIONS.read().unwrap_or_else(|e| e.into_inner())
}

pub fn set(options: Options) {
    *OPTIONS.write().unwrap_or_else(|e| e.into_inner()) = options;
}
