//! Prepares fetched recent messages for a tab, away from the UI thread: there
//! can be hundreds per tab, and all tabs fetch them at about the same time.

use std::sync::Arc;

use super::line::{Line, to_line};
use crate::twitch::EmoteRegistry;
use crate::twitch::irc::{IrcEvent, handle_line};

/// Parsed recent messages, oldest first, with the lines to show for them.
pub(super) struct RecentMessages {
    pub(super) events: Vec<(IrcEvent, Option<Line>)>,
    /// When the API received the newest one, in unix ms.
    pub(super) newest: Option<u64>,
    /// What the lines were built with. Holding the registry makes a change to
    /// the tab's one a copy, so the two can be told apart.
    registry: Arc<EmoteRegistry>,
    emoji_version: u64,
}

impl RecentMessages {
    /// Slow: not for the UI thread.
    pub(super) fn prepare(raw_lines: &[String], registry: Arc<EmoteRegistry>) -> Self {
        let emoji_version = crate::emotes::emoji::version();
        let events = raw_lines
            .iter()
            .filter_map(|raw| handle_line(raw))
            .map(|event| {
                let line = match &event {
                    IrcEvent::Message(msg) => Some(to_line(msg, &registry)),
                    _ => None,
                };
                (event, line)
            })
            .collect();
        Self {
            events,
            newest: crate::twitch::recent::newest_time(raw_lines),
            registry,
            emoji_version,
        }
    }

    /// Whether the lines look as if they were built with `registry` now. The
    /// emotes may have been loaded in the meantime.
    pub(super) fn is_current(&self, registry: &Arc<EmoteRegistry>) -> bool {
        Arc::ptr_eq(&self.registry, registry)
            && self.emoji_version == crate::emotes::emoji::version()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prepared_lines_are_out_of_date_once_the_registry_changes() {
        crate::emotes::emoji::ensure_test_catalogue();
        let raw = [
            "@id=1;user-id=2;rm-received-ts=1700 :user!u@u PRIVMSG #chan :hello".to_string(),
            "not a message".to_string(),
        ];
        let mut registry = Arc::new(EmoteRegistry::default());
        let recent = RecentMessages::prepare(&raw, registry.clone());
        assert_eq!(recent.events.len(), 1);
        assert_eq!(recent.events[0].1.as_ref().unwrap().text, "hello");
        assert_eq!(recent.newest, Some(1700));
        assert!(recent.is_current(&registry));
        Arc::make_mut(&mut registry).insert_badges(Vec::new());
        assert!(!recent.is_current(&registry));
    }
}
