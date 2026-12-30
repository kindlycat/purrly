//! What Purrly does without a UI: the network, Twitch, emotes and the chat.
//! Shared by the desktop and mobile apps, so nothing here may depend on gpui.

pub mod bounded;
pub mod chat;
pub mod command;
pub mod emotes;
pub mod images;
pub mod net;
pub mod old_cache;
pub mod options;
pub mod paths;
pub mod tabs;
pub mod time;
pub mod twitch;
