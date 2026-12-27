//! What of a typed message is sent.

use crate::command::{ChatCommand, parse_command};
use crate::emotes::emoji;
use crate::options;

/// The longest message Twitch accepts, in characters.
pub const MAX_MESSAGE_CHARS: usize = 500;

/// How many more characters fit into the message `typed` in the message box
/// (negative: how many are too many), as it would be sent. `None` for a command
/// that sends no message.
pub fn chars_left(typed: &str) -> Option<isize> {
    let sent = emoji::replace_shortcodes(typed, options::get().emoji_tone);
    let chars = match parse_command(sent.trim()) {
        None => sent.trim().chars().count(),
        Some(ChatCommand::Me(text)) => text.chars().count(),
        Some(_) => return None,
    };
    Some(MAX_MESSAGE_CHARS as isize - chars as isize)
}

/// `text` with its lines joined by spaces: a Twitch message has no line breaks.
pub fn single_line(text: &str) -> String {
    let lines: Vec<&str> = text
        .split(['\r', '\n'])
        .filter(|line| !line.trim().is_empty())
        .collect();
    lines.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_the_characters_that_are_sent() {
        assert_eq!(chars_left(""), Some(500));
        assert_eq!(chars_left(" hi \n"), Some(498));
        assert_eq!(chars_left(&"é".repeat(501)), Some(-1));
        assert_eq!(chars_left("/me waves"), Some(495));
        assert_eq!(chars_left("/ban bob"), None);
        emoji::ensure_test_catalogue();
        assert_eq!(chars_left(":point_right:"), Some(499));
    }

    #[test]
    fn line_breaks_become_single_spaces() {
        assert_eq!(single_line("one\ntwo\r\n\r\nthree\n"), "one two three");
        assert_eq!(single_line("\r\n"), "");
        assert_eq!(single_line(" as  is "), " as  is ");
    }
}
