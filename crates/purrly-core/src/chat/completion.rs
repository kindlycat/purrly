//! Completing the name, emote or command that is being typed.

use std::ops::Range;

use super::names::NameStyle;
use super::state::Sender;
use crate::emotes::emoji;

/// What kind of token the popup is completing.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TokenKind {
    /// `@nickname`
    Mention,
    /// `:emote`
    Emote,
    /// A bare word, matched against emote names (popup opened with Tab).
    BareEmote,
    /// `/command`, at the start of the message
    Command,
}

/// The part of `text` before the cursor. Words are completed there, whatever
/// follows them.
pub fn text_before(text: &str, cursor: usize) -> &str {
    text.get(..cursor).unwrap_or(text)
}

/// The byte offset just after the last whitespace in `text`, which may be
/// longer than one byte (a no-break or an ideographic space).
pub fn last_word_start(text: &str) -> usize {
    text.char_indices()
        .rfind(|(_, c)| c.is_whitespace())
        .map_or(0, |(i, c)| i + c.len_utf8())
}

/// The word being typed at the end of `text`, if it is a plain word (no
/// `@`/`:` prefix and no trailing whitespace).
pub fn bare_word(text: &str) -> Option<&str> {
    if text.is_empty() || text.ends_with(char::is_whitespace) {
        return None;
    }
    let word_start = last_word_start(text);
    let word = &text[word_start..];
    if word.is_empty() || word.starts_with('@') || word.starts_with(':') {
        None
    } else {
        Some(word)
    }
}

/// Extracts the token being typed at the end of `text`: if the text ends with
/// `@word` or `:word` (word not containing whitespace), or is nothing but a
/// `/word`, returns the kind and the prefix — possibly empty for a lone `@`,
/// `:` or `/`.
pub fn token_prefix(text: &str) -> Option<(TokenKind, &str)> {
    let trimmed = text.trim_end();
    let word = &trimmed[last_word_start(trimmed)..];
    if let Some(rest) = word.strip_prefix('@') {
        if rest.contains('@') || rest.contains(char::is_whitespace) {
            return None;
        }
        return Some((TokenKind::Mention, rest));
    }
    if let Some(rest) = word.strip_prefix(':') {
        if rest.contains(':') || rest.contains(char::is_whitespace) {
            return None;
        }
        return Some((TokenKind::Emote, rest));
    }
    // `//text` is not a command, see `parse_command`.
    if let Some(rest) = trimmed.trim_start().strip_prefix('/')
        && rest.chars().all(|c| c.is_ascii_alphanumeric())
    {
        return Some((TokenKind::Command, rest));
    }
    None
}

/// The byte range of the trailing token in `text` that `kind` would replace:
/// the `@prefix` word for a mention, the `:prefix` word for an emote, the
/// bare word for a bare emote, or the `/prefix` that starts the message for a
/// command. `None` when the trailing word is not of that
/// kind.
pub fn token_range(text: &str, kind: TokenKind) -> Option<Range<usize>> {
    let trimmed_len = text.trim_end().len();
    let word_start = last_word_start(&text[..trimmed_len]);
    let word = &text[word_start..trimmed_len];
    let ok = match kind {
        TokenKind::Emote => word.starts_with(':'),
        TokenKind::BareEmote => {
            !word.is_empty() && !word.starts_with('@') && !word.starts_with(':')
        }
        TokenKind::Mention => word.starts_with('@'),
        TokenKind::Command => word.starts_with('/') && text[..word_start].trim().is_empty(),
    };
    (ok && !word.is_empty()).then_some(word_start..trimmed_len)
}

/// The users one of whose names starts with `prefix`, in any case: the names to
/// insert, and those to show in the list.
pub fn nickname_matches(
    users: &[Sender],
    prefix: &str,
    style: NameStyle,
) -> (Vec<String>, Vec<String>) {
    let prefix = prefix.to_lowercase();
    users
        .iter()
        .filter(|user| {
            [&user.display_name, &user.login]
                .into_iter()
                .any(|name| name.to_lowercase().starts_with(&prefix))
        })
        .map(|user| {
            let (display_name, login) = (&user.display_name, &user.login);
            let name = style.short(display_name, login).to_string();
            (name, style.full(display_name, login))
        })
        .unzip()
}

/// The best `max` of the `names` that contain `prefix`, in any case: those
/// starting with it first, then alphabetically.
pub fn best_matches(names: Vec<String>, prefix: &str, max: usize) -> Vec<String> {
    let prefix = prefix.to_lowercase();
    // Thousands of names are searched at every key press, so each is lowercased
    // once, and only those returned are sorted.
    let mut matches: Vec<(bool, String, String)> = names
        .into_iter()
        .filter_map(|name| {
            let lower = name.to_lowercase();
            let contains = lower.contains(&prefix);
            contains.then(|| (!lower.starts_with(&prefix), lower, name))
        })
        .collect();
    if matches.len() > max {
        matches.select_nth_unstable(max);
        matches.truncate(max);
    }
    matches.sort_unstable();
    matches.into_iter().map(|(_, _, name)| name).collect()
}

/// Emoji shortcode suggestions for a `:prefix` query, as `:name:` strings.
pub fn emoji_matches(prefix: &str) -> Vec<String> {
    let prefix = prefix.to_lowercase();
    if prefix.is_empty() {
        return Vec::new();
    }
    let mut out: Vec<(String, &'static emoji::Emoji)> = emoji::all()
        .iter()
        .filter_map(|e| {
            let name = e.names.iter().find(|n| n.starts_with(&prefix))?;
            Some(((*name).to_string(), e))
        })
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out.truncate(25);
    out.into_iter()
        .map(|(name, _)| format!(":{name}:"))
        .collect()
}

/// Every `@name` mention in `text` (a `@` followed by letters, digits or
/// underscores), with the range of the `@name` part and the name without the
/// `@`: `"hi @alice, @bob"` → `(3..9, "alice")`, `(11..15, "bob")`. Any
/// punctuation after the name stays outside the range. Used to turn pasted
/// mentions into mention tokens.
pub fn mention_words(text: &str) -> Vec<(Range<usize>, &str)> {
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(at) = text[i..].find('@') {
        let start = i + at;
        // Like chat, `@` starts a mention only at a word boundary (not in
        // `foo@bar` or an email address).
        if start > 0 && !text[..start].ends_with(char::is_whitespace) {
            i = start + 1;
            continue;
        }
        let rest = &text[start + 1..];
        let len = rest
            .char_indices()
            .find(|(_, c)| !(c.is_alphanumeric() || *c == '_'))
            .map(|(i, _)| i)
            .unwrap_or(rest.len());
        if len > 0 {
            out.push((start..start + 1 + len, &rest[..len]));
        }
        i = start + 1 + len;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emotes_starting_with_the_prefix_come_first() {
        let matches = |prefix: &str, max| {
            let names = ["sadKap", "kappa", "Kappa", "KAPOW", "Kap", "other"];
            best_matches(names.map(String::from).into(), prefix, max)
        };
        assert_eq!(
            matches("kap", 50),
            ["Kap", "KAPOW", "Kappa", "kappa", "sadKap"]
        );
        assert_eq!(matches("Kap", 3), ["Kap", "KAPOW", "Kappa"]);
        assert_eq!(matches("kap", 5).len(), 5);
        assert!(matches("x", 50).is_empty());
    }

    #[test]
    fn users_are_found_by_either_name() {
        let users =
            [("Tom", "tom"), ("太郎", "taro123"), ("Ann", "ann")].map(|(name, login)| Sender {
                display_name: name.into(),
                login: login.into(),
            });
        let matches = |prefix: &str, style| nickname_matches(&users, prefix, style);
        let taro = (vec!["太郎".to_string()], vec!["太郎 (taro123)".to_string()]);
        assert_eq!(matches("TAR", NameStyle::Both), taro);
        assert_eq!(matches("太", NameStyle::Both), taro);
        for prefix in ["tar", "太"] {
            let (names, labels) = matches(prefix, NameStyle::DisplayName);
            assert_eq!(
                (&names[..], &labels[..]),
                (&["太郎".into()][..], &["太郎".into()][..])
            );
            let (names, _) = matches(prefix, NameStyle::Login);
            assert_eq!(names, ["taro123"]);
        }
        assert_eq!(matches("t", NameStyle::Both).0, ["Tom", "太郎"]);
        assert_eq!(matches("", NameStyle::Both).0.len(), 3);
        assert!(matches("x", NameStyle::Both).0.is_empty());
    }

    #[test]
    fn words_are_completed_before_the_cursor() {
        let before = text_before("hi @al there", 6);
        assert_eq!(token_prefix(before), Some((TokenKind::Mention, "al")));
        assert_eq!(token_range(before, TokenKind::Mention), Some(3..6));
        let before = text_before("hi :Kap there", 7);
        assert_eq!(token_prefix(before), Some((TokenKind::Emote, "Kap")));
        assert_eq!(bare_word(text_before("Kap there", 3)), Some("Kap"));
        assert_eq!(text_before("hi", 9), "hi");
    }

    #[test]
    fn a_command_is_completed_only_at_the_start() {
        assert_eq!(token_prefix("/"), Some((TokenKind::Command, "")));
        assert_eq!(token_prefix("/ti"), Some((TokenKind::Command, "ti")));
        assert_eq!(token_prefix("  /ti"), Some((TokenKind::Command, "ti")));
        for text in ["//", "//ti", "hi /ti", "/ban bob", "/ban /ti", "/a/b"] {
            assert_eq!(token_prefix(text), None, "{text}");
        }
        assert_eq!(token_prefix("/ban @bo"), Some((TokenKind::Mention, "bo")));
        assert_eq!(token_range("  /ti", TokenKind::Command), Some(2..5));
        assert_eq!(token_range("hi /ti", TokenKind::Command), None);
    }

    #[test]
    fn mention_words_finds_mentions_at_word_boundaries() {
        assert_eq!(
            mention_words("hi @alice, @bob"),
            vec![(3..9, "alice"), (11..15, "bob")]
        );
        assert_eq!(mention_words("@start"), vec![(0..6, "start")]);
        assert_eq!(
            mention_words("foo@bar"),
            Vec::<(std::ops::Range<usize>, &str)>::new()
        );
        assert_eq!(
            mention_words("@"),
            Vec::<(std::ops::Range<usize>, &str)>::new()
        );
    }
}
