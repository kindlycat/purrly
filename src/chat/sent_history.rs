//! The messages sent in a tab, to go back to with Up and Down.

/// How many sent messages are kept.
const MAX_MESSAGES: usize = 100;

/// The messages sent in one tab, kept only until it is closed.
#[derive(Default)]
pub struct SentHistory {
    /// Oldest first.
    messages: Vec<String>,
    /// The message in the box; `messages.len()` stands for the draft.
    index: usize,
    /// What was in the box before going back.
    draft: String,
    /// The text the history last put into the box, until it is edited.
    shown: Option<String>,
}

impl SentHistory {
    /// Adds a message that was sent, unless it repeats the one before.
    pub fn push(&mut self, text: &str) {
        if self.messages.last().is_none_or(|last| last != text) {
            if self.messages.len() == MAX_MESSAGES {
                self.messages.remove(0);
            }
            self.messages.push(text.to_string());
        }
        self.index = self.messages.len();
        self.draft.clear();
        self.shown = None;
    }

    /// Whether `current`, the text in the box, was put there by the history.
    pub fn is_shown(&self, current: &str) -> bool {
        self.shown.as_deref() == Some(current)
    }

    /// The sent messages, latest first, each once.
    pub fn latest(&self) -> Vec<String> {
        let mut seen = std::collections::HashSet::new();
        self.messages
            .iter()
            .rev()
            .filter(|message| seen.insert(message.as_str()))
            .cloned()
            .collect()
    }

    /// Goes to the sent message `text`, picked from a list. Returns `false` when
    /// there is none.
    pub fn pick(&mut self, text: &str, current: &str) -> bool {
        let Some(index) = self.messages.iter().rposition(|message| message == text) else {
            return false;
        };
        if !self.is_shown(current) {
            self.draft = current.to_string();
        }
        self.index = index;
        true
    }

    /// What was typed before going back, while `current`, the text in the box,
    /// is a sent message.
    pub fn draft_behind(&self, current: &str) -> Option<&str> {
        (self.is_shown(current) && self.index < self.messages.len()).then_some(&self.draft)
    }

    /// Remembers the text in the box after a message was put there: its emoji
    /// may have been rewritten.
    pub fn set_shown(&mut self, text: String) {
        self.shown = Some(text);
    }

    /// Follows a change of the text in the box: an edited message is a draft.
    pub fn text_changed(&mut self, current: &str) {
        if !self.is_shown(current) {
            self.shown = None;
        }
    }

    /// The message before the one in the box.
    pub fn older(&mut self, current: &str) -> Option<String> {
        if self.messages.is_empty() {
            return None;
        }
        if !self.is_shown(current) {
            self.index = self.messages.len();
            self.draft = current.to_string();
        }
        self.index = self.index.checked_sub(1)?;
        Some(self.messages[self.index].clone())
    }

    /// The message after the one in the box, or the draft after the last one.
    pub fn newer(&mut self, current: &str) -> Option<String> {
        if !self.is_shown(current) || self.index >= self.messages.len() {
            return None;
        }
        self.index += 1;
        let text = self.messages.get(self.index).unwrap_or(&self.draft);
        Some(text.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::{MAX_MESSAGES, SentHistory};

    #[derive(Clone, Copy)]
    enum Direction {
        Older,
        Newer,
    }

    /// Goes through the history as the message box does.
    fn go(history: &mut SentHistory, direction: Direction, current: &str) -> Option<String> {
        let text = match direction {
            Direction::Older => history.older(current),
            Direction::Newer => history.newer(current),
        }?;
        history.set_shown(text.clone());
        Some(text)
    }

    fn history(messages: &[&str]) -> SentHistory {
        let mut history = SentHistory::default();
        for message in messages {
            history.push(message);
        }
        history
    }

    #[test]
    fn goes_back_and_returns_to_the_draft() {
        use Direction::{Newer, Older};
        let mut history = history(&["one", "two"]);
        assert_eq!(go(&mut history, Newer, "draft"), None);
        assert_eq!(go(&mut history, Older, "draft").as_deref(), Some("two"));
        assert_eq!(go(&mut history, Older, "two").as_deref(), Some("one"));
        assert_eq!(go(&mut history, Older, "one"), None);
        assert_eq!(go(&mut history, Newer, "one").as_deref(), Some("two"));
        assert_eq!(go(&mut history, Newer, "two").as_deref(), Some("draft"));
        assert_eq!(go(&mut history, Newer, "draft"), None);
        assert_eq!(go(&mut history, Older, "draft").as_deref(), Some("two"));
    }

    #[test]
    fn an_edited_message_becomes_the_draft() {
        use Direction::{Newer, Older};
        let mut history = history(&["one", "two"]);
        go(&mut history, Older, "");
        go(&mut history, Older, "two");
        history.text_changed("one!");
        assert_eq!(go(&mut history, Newer, "one!"), None);
        assert_eq!(go(&mut history, Older, "one!").as_deref(), Some("two"));
        assert_eq!(go(&mut history, Newer, "two").as_deref(), Some("one!"));
    }

    #[test]
    fn a_draft_is_behind_sent_messages_only() {
        use Direction::{Newer, Older};
        let mut history = history(&["one"]);
        assert_eq!(history.draft_behind("draft"), None);
        go(&mut history, Older, "draft");
        assert_eq!(history.draft_behind("one"), Some("draft"));
        assert_eq!(history.draft_behind("one!"), None);
        go(&mut history, Newer, "one");
        assert_eq!(history.draft_behind("draft"), None);
    }

    #[test]
    fn a_picked_message_is_a_place_in_the_history() {
        use Direction::{Newer, Older};
        let mut history = history(&["one", "two", "one", "three"]);
        assert_eq!(history.latest(), ["three", "one", "two"]);
        assert!(!history.pick("four", "dra"));
        assert!(history.pick("one", "dra"));
        history.set_shown("one".to_string());
        assert_eq!(history.draft_behind("one"), Some("dra"));
        assert_eq!(go(&mut history, Older, "one").as_deref(), Some("two"));
        assert!(history.pick("three", "two"));
        history.set_shown("three".to_string());
        assert_eq!(go(&mut history, Newer, "three").as_deref(), Some("dra"));
    }

    #[test]
    fn sending_starts_again_from_the_newest() {
        let mut history = history(&["one", "two"]);
        go(&mut history, Direction::Older, "");
        go(&mut history, Direction::Older, "two");
        history.push("one");
        assert_eq!(history.messages, ["one", "two", "one"]);
        assert_eq!(
            go(&mut history, Direction::Older, "").as_deref(),
            Some("one")
        );
    }

    #[test]
    fn repeats_are_kept_once_and_old_messages_dropped() {
        let mut history = history(&["same", "same"]);
        assert_eq!(history.messages, ["same"]);
        for i in 0..MAX_MESSAGES {
            history.push(&i.to_string());
        }
        assert_eq!(history.messages.len(), MAX_MESSAGES);
        assert_eq!(history.messages[0], "0");
    }
}
