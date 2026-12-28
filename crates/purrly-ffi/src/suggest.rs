//! What the word being typed may become.

use purrly_core::chat::completion::{
    TokenKind, bare_word, best_matches, emoji_matches, mention_words, nickname_matches,
    token_prefix, token_range,
};
use purrly_core::chat::fragments::{Fragment, written_emotes};
use purrly_core::chat::line::parse_color;
use purrly_core::chat::state::ChatState;
use purrly_core::emotes::effects::Effects;
use purrly_core::emotes::emoji;
use purrly_core::options;

use crate::row::image_size;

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
    /// The colour of a user as `0xrrggbb`, if it is known.
    pub color: Option<u32>,
}

/// An emote in a typed text, with its codes and the emotes drawn over it.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct WrittenEmote {
    /// Where all of that is written, in UTF-16 units.
    pub start: u32,
    pub length: u32,
    /// The lowest first.
    pub images: Vec<EmoteImage>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct EmoteImage {
    /// See `Client.image`.
    pub url: String,
    /// The size of the image in pixels; 0 when not known yet.
    pub width: u32,
    pub height: u32,
    /// For `emote_size` and `draw_effects`; 0 for none.
    pub effects: u32,
}

/// An `@name` in a typed text.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct WrittenMention {
    /// Where it is written, in UTF-16 units.
    pub start: u32,
    pub length: u32,
    /// The colour of that user, as `0xrrggbb`.
    pub color: u32,
}

/// The mentions in `text` of users whose colour is known.
pub fn mentions_in(text: &str, state: &ChatState) -> Vec<WrittenMention> {
    let units = |text: &str| text.encode_utf16().count() as u32;
    let mentions = mention_words(text).into_iter();
    mentions
        .filter_map(|(range, name)| {
            let color = state.user_colors.get(&name.to_lowercase())?;
            Some(WrittenMention {
                start: units(&text[..range.start]),
                length: units(&text[range]),
                color: parse_color(color)?,
            })
        })
        .collect()
}

/// The emotes that `text` is shown as when `user_id` sends it.
pub fn emotes_in(text: &str, state: &ChatState, user_id: Option<&str>) -> Vec<WrittenEmote> {
    let units = |text: &str| text.encode_utf16().count() as u32;
    let image = |emote: Fragment| match emote {
        Fragment::Emote {
            url,
            width,
            height,
            effects,
            effect,
            ..
        } if !url.is_empty() => {
            let (width, height) = image_size(&url, width, height);
            // The image of a code already shows what it does.
            let effects = match effect {
                Some(_) => Effects::default(),
                None => effects.without(Effects::JOINED),
            };
            Some(EmoteImage {
                url,
                width,
                height,
                effects: effects.bits(),
            })
        }
        _ => None,
    };
    written_emotes(text, user_id.unwrap_or_default(), &state.registry)
        .into_iter()
        .filter_map(|(range, emotes)| {
            Some(WrittenEmote {
                start: units(&text[..range.start]),
                length: units(&text[range]),
                images: emotes.into_iter().map(image).collect::<Option<_>>()?,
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
                label: name.clone(),
                text: name,
                color: None,
            }
        };
        names.into_iter().map(emote).collect::<Vec<_>>()
    };
    let mut found = match kind {
        TokenKind::Mention => {
            let (names, labels) =
                nickname_matches(&state.senders, prefix, options::get().name_style);
            let user = |(name, label): (String, String)| {
                let color = state.user_colors.get(&name.to_lowercase());
                Suggestion {
                    text: format!("@{name}"),
                    label,
                    image: None,
                    color: color.and_then(|color| parse_color(color)),
                }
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
                    color: None,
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
