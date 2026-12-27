//! What the word being typed may become.

use purrly_core::chat::completion::{
    TokenKind, bare_word, best_matches, emoji_matches, nickname_matches, token_prefix, token_range,
};
use purrly_core::chat::fragments::emote_words;
use purrly_core::chat::state::ChatState;
use purrly_core::emotes::emoji;
use purrly_core::options;

/// No more than are worth looking through.
const MAX: usize = 25;

/// How much of a word without `:` has to be there for emotes to be suggested.
const MIN_BARE: usize = 2;

#[derive(Debug, Clone, Default, PartialEq, uniffi::Record)]
pub struct Suggestions {
    /// So much before the cursor is replaced by a suggestion, in UTF-16 units.
    pub replaces: u32,
    pub found: Vec<Suggestion>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct Suggestion {
    /// To be written, with a space after it.
    pub text: String,
    /// To be shown.
    pub label: String,
    /// The image of an emote.
    pub image: Option<String>,
    /// Whether it is drawn over an emote before it.
    pub overlay: bool,
}

/// The name of an emote in a text. In UTF-16 units.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct EmoteName {
    pub start: u32,
    pub length: u32,
    pub name: String,
    /// The image of the emote.
    pub image: String,
    /// Whether it is drawn over an emote before it.
    pub overlay: bool,
}

/// The words of `text` that will be emotes when `user_id` sends it.
pub fn emote_names(text: &str, state: &ChatState, user_id: Option<&str>) -> Vec<EmoteName> {
    let units = |text: &str| text.encode_utf16().count() as u32;
    // The codes of effects are no emotes of their own.
    let known = |word: &str| {
        let known = state.registry.get_for(word, user_id);
        known.filter(|known| known.effect.is_none())
    };
    emote_words(text, &|word| known(word).is_some())
        .into_iter()
        .filter_map(|(range, name)| {
            let known = known(name)?;
            let image = known.url().into_owned();
            (!image.is_empty()).then(|| EmoteName {
                start: units(&text[..range.start]),
                length: units(name),
                name: name.to_string(),
                image,
                overlay: known.zero_width,
            })
        })
        .collect()
}

/// For the end of `text`, when `user_id` writes it.
pub fn suggestions(text: &str, state: &ChatState, user_id: Option<&str>) -> Suggestions {
    if text.ends_with(char::is_whitespace) {
        return Suggestions::default();
    }
    let typed = token_prefix(text)
        .or_else(|| bare_word(text).map(|word| (TokenKind::BareEmote, word)))
        .and_then(|(kind, prefix)| Some((kind, prefix, token_range(text, kind)?)));
    let Some((kind, prefix, range)) = typed else {
        return Suggestions::default();
    };
    let emotes = |only_start: bool| {
        let names = state.registry.names_for(user_id).cloned().collect();
        let mut names = best_matches(names, prefix, MAX);
        if only_start {
            let prefix = prefix.to_lowercase();
            names.retain(|name| name.to_lowercase().starts_with(&prefix));
        }
        let emote = |name: String| {
            let known = state.registry.get(&name);
            Suggestion {
                image: known
                    .map(|known| known.url().into_owned())
                    .filter(|url| !url.is_empty()),
                overlay: known.is_some_and(|known| known.zero_width),
                label: name.clone(),
                text: name,
            }
        };
        names.into_iter().map(emote).collect::<Vec<_>>()
    };
    let mut found = match kind {
        TokenKind::Mention => {
            let (names, labels) =
                nickname_matches(&state.senders, prefix, options::get().name_style);
            let user = |(name, label)| Suggestion {
                text: format!("@{name}"),
                label,
                image: None,
                overlay: false,
            };
            names.into_iter().zip(labels).map(user).collect()
        }
        TokenKind::Emote if prefix.is_empty() => Vec::new(),
        TokenKind::Emote => {
            let mut found = emoji_matches(prefix);
            found.truncate(MAX / 2);
            let emoji = found.into_iter().filter_map(|code| {
                let emoji = emoji::shortcode(code.trim_matches(':'))?;
                let text = emoji::resolve_glyph(emoji, options::get().emoji_tone);
                Some(Suggestion {
                    label: format!("{text} {code}"),
                    text,
                    image: None,
                    overlay: false,
                })
            });
            let emoji: Vec<_> = emoji.collect();
            let mut found = emotes(false);
            found.truncate(MAX - emoji.len());
            found.extend(emoji);
            found
        }
        // Not those that only contain it: they would come up at every word.
        TokenKind::BareEmote if prefix.chars().count() >= MIN_BARE => emotes(true),
        TokenKind::BareEmote | TokenKind::Command => Vec::new(),
    };
    found.truncate(MAX);
    // Written in full already.
    if matches!(&found[..], [only] if only.text == text[range.clone()]) {
        found.clear();
    }
    Suggestions {
        replaces: text[range].encode_utf16().count() as u32,
        found,
    }
}
