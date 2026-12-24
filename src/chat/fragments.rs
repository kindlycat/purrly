//! Splitting message text into plain text, emotes, emoji, mentions and links.

use crate::twitch::EmoteRegistry;
use crate::twitch::irc::{ChatMessage, ReplyInfo};

/// One rendered chunk of a message: plain text or an inline emote image.
#[derive(Debug, Clone)]
pub enum Fragment {
    Text(String),
    /// A clickable URL found in the message text.
    Link {
        url: String,
        text: String,
    },
    /// An `@name` mention; `login` is the lowercase name used to look up the
    /// mentioned user's chat colour.
    Mention {
        text: String,
        login: String,
    },
    /// An inline emote; `width`/`height` are the source image's pixel size
    /// (0 when unknown — treat as square).
    Emote {
        /// The emote's text name (what the emote copies as).
        name: String,
        url: String,
        width: u32,
        height: u32,
        /// A 7TV zero-width emote, drawn over the preceding emote.
        zero_width: bool,
        /// Which service the emote comes from (shown in its tooltip).
        source: crate::emotes::EmoteSource,
        /// For Twitch emotes, the set they come from (global or a channel),
        /// shown in the tooltip as `Twitch Global` / `Twitch <channel>`.
        scope: Option<crate::twitch::TwitchEmoteScope>,
    },
    /// A unicode emoji (from a `:shortcode:` or typed raw), shown as an
    /// image from the selected emoji set or as its glyph (native style).
    Emoji {
        /// The unified hex code (base emoji), e.g. `1f44b`.
        code: &'static str,
        /// The skin tone applied (0 = base form, 1..=5 = tone variants).
        tone: u8,
    },
}

/// Splits a plain text span into fragments, turning whitespace-delimited
/// words that name a known emote (7TV and Twitch) into emote fragments, and
/// `:shortcode:` tokens (like `:point_right:`) into their unicode emoji.
fn split_text_emotes(text: &str, registry: &EmoteRegistry, out: &mut Vec<Fragment>) {
    let mut rest = text;
    let mut plain = String::new();
    while !rest.is_empty() {
        // Take the next token: a run of non-whitespace, or a run of whitespace.
        let is_ws = rest
            .chars()
            .next()
            .map(|c| c.is_whitespace())
            .unwrap_or(false);
        let end = rest
            .char_indices()
            .find(|(_, c)| c.is_whitespace() != is_ws)
            .map(|(i, _)| i)
            .unwrap_or(rest.len());
        let (token, tail) = rest.split_at(end);
        rest = tail;
        if !is_ws {
            if let Some(emote) = registry.by_name.get(token) {
                if !plain.is_empty() {
                    out.push(Fragment::Text(std::mem::take(&mut plain)));
                }
                let (width, height) = registry.dims.get(token).copied().unwrap_or((0, 0));
                // A zero-width emote overlays the emote right before it; the
                // whitespace separating them is not shown. Without a preceding
                // emote it is an ordinary emote.
                let zero_width =
                    registry.zero_width.contains(token) && strip_space_before_emote(out);
                out.push(Fragment::Emote {
                    name: token.to_string(),
                    url: crate::images::cache::animated_url(&emote.images.url_2x).into_owned(),
                    width,
                    height,
                    zero_width,
                    source: registry
                        .source_of(token)
                        .unwrap_or(crate::emotes::EmoteSource::Twitch),
                    scope: registry.twitch_scope_of(token).cloned(),
                });
                continue;
            }
            if has_shortcode(token) {
                split_shortcodes(token, &mut plain, out);
                continue;
            }
            if has_raw_emoji(token) {
                split_raw_emoji(token, &mut plain, out);
                continue;
            }
            if let Some((text, login, rest)) = split_mention(token) {
                if !plain.is_empty() {
                    out.push(Fragment::Text(std::mem::take(&mut plain)));
                }
                out.push(Fragment::Mention {
                    text: text.to_string(),
                    login: login.to_lowercase(),
                });
                plain.push_str(rest);
                continue;
            }
            if let Some((start, end)) = find_url(token) {
                plain.push_str(&token[..start]);
                if !plain.is_empty() {
                    out.push(Fragment::Text(std::mem::take(&mut plain)));
                }
                let url = &token[start..end];
                out.push(Fragment::Link {
                    url: url.to_string(),
                    text: url.to_string(),
                });
                plain.push_str(&token[end..]);
                continue;
            }
        }
        plain.push_str(token);
    }
    if !plain.is_empty() {
        out.push(Fragment::Text(plain));
    }
}

/// Whether `token` contains any known `:shortcode:`.
fn has_shortcode(token: &str) -> bool {
    token
        .match_indices(':')
        .any(|(i, _)| crate::emotes::emoji::shortcode_at(&token[i..]).is_some())
}

/// Splits `token` into plain text and emoji fragments, replacing known
/// `:shortcode:` occurrences with emoji fragments (unknown ones stay text).
fn split_shortcodes(token: &str, plain: &mut String, out: &mut Vec<Fragment>) {
    let mut rest = token;
    while let Some(i) = rest.find(':') {
        plain.push_str(&rest[..i]);
        rest = &rest[i..];
        if let Some((len, emoji)) = crate::emotes::emoji::shortcode_at(rest) {
            if !plain.is_empty() {
                out.push(Fragment::Text(std::mem::take(plain)));
            }
            out.push(Fragment::Emoji {
                code: emoji.code,
                tone: crate::config::settings().emoji_tone,
            });
            rest = &rest[len..];
        } else {
            plain.push(':');
            rest = &rest[1..];
        }
    }
    plain.push_str(rest);
}

/// Whether `token` contains a raw unicode emoji.
fn has_raw_emoji(token: &str) -> bool {
    let mut rest = token;
    while let Some(c) = rest.chars().next() {
        if crate::emotes::emoji::parse_raw(rest).is_some() {
            return true;
        }
        rest = &rest[c.len_utf8()..];
    }
    false
}

/// Splits `token` into plain text and emoji fragments, recognising raw
/// unicode emoji in the text.
fn split_raw_emoji(token: &str, plain: &mut String, out: &mut Vec<Fragment>) {
    let mut rest = token;
    while !rest.is_empty() {
        if let Some((emoji, tone, len)) = crate::emotes::emoji::parse_raw(rest) {
            if !plain.is_empty() {
                out.push(Fragment::Text(std::mem::take(plain)));
            }
            // A toned raw emoji keeps its own tone; a base one takes the
            // configured skin tone (when the emoji supports tones).
            let tone = if tone == 0 {
                crate::config::settings().emoji_tone
            } else {
                tone
            };
            out.push(Fragment::Emoji {
                code: emoji.code,
                tone,
            });
            rest = &rest[emoji_len_bytes(rest, len)..];
        } else {
            let c = rest.chars().next().unwrap();
            plain.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
}

/// The byte length of the first `len` chars of `text`.
fn emoji_len_bytes(text: &str, len: usize) -> usize {
    text.char_indices()
        .nth(len)
        .map(|(i, _)| i)
        .unwrap_or(text.len())
}

/// Splits an `@name` mention off the start of `token`: returns the mention
/// text (`@name`, as typed), the lowercase login and the rest of the token.
/// The name is the run of word characters after the `@`.
fn split_mention(token: &str) -> Option<(&str, &str, &str)> {
    let rest = token.strip_prefix('@')?;
    let len = rest
        .char_indices()
        .find(|(_, c)| !(c.is_alphanumeric() || *c == '_'))
        .map(|(i, _)| i)
        .unwrap_or(rest.len());
    if len == 0 {
        return None;
    }
    Some((&token[..1 + len], &rest[..len], &rest[len..]))
}

/// Removes the whitespace separating a zero-width emote from the emote before
/// it, returning whether there was a preceding emote at all.
fn strip_space_before_emote(out: &mut Vec<Fragment>) -> bool {
    let len = out.len();
    let before_is_emote = len >= 2 && matches!(out.get(len - 2), Some(Fragment::Emote { .. }));
    match out.last_mut() {
        Some(Fragment::Emote { .. }) => true,
        Some(Fragment::Text(text)) if before_is_emote => {
            let trimmed_len = text.trim_end().len();
            if trimmed_len < text.len() {
                text.truncate(trimmed_len);
                if text.is_empty() {
                    out.pop();
                }
                true
            } else {
                false
            }
        }
        _ => false,
    }
}

/// Finds a URL (`http://` or `https://`) inside a whitespace-delimited token,
/// returning its byte range: trailing punctuation is not part of the URL, nor
/// is a closing bracket whose opening one is not in the URL.
fn find_url(token: &str) -> Option<(usize, usize)> {
    for scheme in ["https://", "http://"] {
        let mut from = 0;
        while let Some(rel) = token[from..].find(scheme) {
            let start = from + rel;
            let after_word_char = token[..start]
                .chars()
                .last()
                .is_some_and(|c| c.is_alphanumeric());
            if !after_word_char {
                let mut end = token.len();
                while let Some(c) = token[start..end].chars().last() {
                    let unopened = |open: char| {
                        let count = |of: char| token[start..end].matches(of).count();
                        count(c) > count(open)
                    };
                    let trailing = match c {
                        ',' | '.' | '!' | '?' | ';' | ':' | '\'' | '"' | '>' => true,
                        ')' => unopened('('),
                        ']' => unopened('['),
                        '}' => unopened('{'),
                        _ => false,
                    };
                    if !trailing {
                        break;
                    }
                    end -= c.len_utf8();
                }
                if end > start + scheme.len() {
                    return Some((start, end));
                }
            }
            from = start + scheme.len();
        }
    }
    None
}

/// For a reply, the leading `@<parent display name> ` mention that Twitch
/// clients add to the reply text is redundant with the "Replying to" line, so
/// it is dropped — unless nothing else would remain.
pub(super) fn strip_reply_mention<'a>(text: &'a str, reply: Option<&ReplyInfo>) -> &'a str {
    let Some(reply) = reply else { return text };
    if reply.parent_display_name.is_empty() {
        return text;
    }
    let Some(rest) = text.strip_prefix('@') else {
        return text;
    };
    // The text may mention someone else, so the parent's name can end in the
    // middle of one of its characters.
    let Some((mention, after)) = rest.split_at_checked(reply.parent_display_name.len()) else {
        return text;
    };
    if !mention.eq_ignore_ascii_case(&reply.parent_display_name) {
        return text;
    }
    let Some(after) = after.strip_prefix(' ') else {
        return text;
    };
    let trimmed = after.trim_start();
    if trimmed.is_empty() { text } else { trimmed }
}

/// Convert an IRC message into render fragments using the registry's emotes.
pub fn build_fragments(msg: &ChatMessage, registry: &EmoteRegistry) -> Vec<Fragment> {
    let stripped = strip_reply_mention(&msg.text, msg.reply.as_ref());
    // Number of leading characters dropped from the message text; the emote
    // ranges below are relative to the full text.
    let skip = msg.text.chars().count() - stripped.chars().count();

    // Emotes are described as character ranges into the message text. Collect
    // all ranges with their emote, filter out those dropped with a stripped
    // reply mention, sort by start, then walk the text.
    let mut spans: Vec<(usize, usize, String)> = Vec::new();
    for (id, ranges) in &msg.emotes {
        for (s, e) in ranges {
            if *s >= skip {
                spans.push((*s - skip, *e - skip, id.clone()));
            }
        }
    }
    spans.sort_by_key(|(s, _, _)| *s);

    let chars: Vec<char> = stripped.chars().collect();
    let mut out = Vec::new();
    let mut cursor = 0usize;
    for (start, end, id) in spans {
        if start < cursor || end >= chars.len() || start > end {
            continue;
        }
        if start > cursor {
            let plain: String = chars[cursor..start].iter().collect();
            split_text_emotes(&plain, registry, &mut out);
        }
        let text = chars[start..=end].iter().collect::<String>();
        // A known emote uses the registry's image; an emote from a channel
        // we have not loaded (e.g. someone else's sub emote) is fetched by
        // its id from the Twitch CDN.
        let (name, url, source, scope) = match registry.by_id.get(&id) {
            Some(emote) => (
                emote.name.clone(),
                crate::images::cache::animated_url(&emote.images.url_2x).into_owned(),
                registry
                    .source_of(&emote.name)
                    .unwrap_or(crate::emotes::EmoteSource::Twitch),
                registry.twitch_scope_of(&emote.name).cloned(),
            ),
            // An emote from a channel we have not loaded (another channel's
            // sub emote): the registry does not know its set.
            None => (
                text.clone(),
                format!("https://static-cdn.jtvnw.net/emoticons/v2/{id}/default/dark/2.0"),
                crate::emotes::EmoteSource::Twitch,
                None,
            ),
        };
        let (width, height) = registry.dims.get(&name).copied().unwrap_or((0, 0));
        // A zero-width emote overlaps the preceding emote (the range
        // separated it from it) when there is one.
        let zero_width = registry.zero_width.contains(&name)
            && out
                .last()
                .is_some_and(|f| matches!(f, Fragment::Emote { .. }));
        out.push(Fragment::Emote {
            name,
            url,
            width,
            height,
            zero_width,
            source,
            scope,
        });
        cursor = end + 1;
    }
    if cursor < chars.len() {
        let plain: String = chars[cursor..].iter().collect();
        split_text_emotes(&plain, registry, &mut out);
    }
    if out.is_empty() {
        out.push(Fragment::Text(stripped.to_string()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{Fragment, find_url, split_text_emotes, strip_reply_mention};
    use crate::twitch::EmoteRegistry;
    use crate::twitch::irc::ReplyInfo;

    #[test]
    fn strips_only_the_mention_of_the_parent() {
        let strip = |text: &'static str, parent: &str| {
            let reply = ReplyInfo {
                parent_display_name: parent.into(),
                ..Default::default()
            };
            strip_reply_mention(text, Some(&reply))
        };
        assert_eq!(strip("@bob hi", "Bob"), "hi");
        assert_eq!(strip("@日本語 hi", "日本語"), "hi");
        assert_eq!(strip("@bobby hi", "Bob"), "@bobby hi");
        assert_eq!(strip("@Bob", "Bob"), "@Bob");
        assert_eq!(strip("@Bob ", "Bob"), "@Bob ");
        assert_eq!(strip("@B", "Bob"), "@B");
        // The parent's name ends in the middle of a character of the text.
        assert_eq!(strip("@日本語 hi", "Bob1"), "@日本語 hi");
    }

    #[test]
    fn a_link_keeps_the_brackets_it_opened() {
        let url = |token: &'static str| find_url(token).map(|(start, end)| &token[start..end]);
        let wiki = "https://en.wikipedia.org/wiki/Rust_(programming_language)";
        assert_eq!(url(wiki), Some(wiki));
        assert_eq!(
            url("(https://en.wikipedia.org/wiki/Rust_(programming_language)),"),
            Some(wiki)
        );
        assert_eq!(url("(https://x.y/a)"), Some("https://x.y/a"));
        assert_eq!(url("(https://x.y/a)."), Some("https://x.y/a"));
        assert_eq!(url("[https://x.y/a?b[]=1]"), Some("https://x.y/a?b[]=1"));
        assert_eq!(url("https://x.y/a?!"), Some("https://x.y/a"));
        assert_eq!(url("https://)"), None);
        assert_eq!(url("https://"), None);
    }

    fn text_of(text: &str) -> String {
        crate::emotes::emoji::ensure_test_catalogue();
        let mut out = Vec::new();
        split_text_emotes(text, &EmoteRegistry::default(), &mut out);
        out.into_iter()
            .map(|f| match f {
                Fragment::Text(t) => t,
                Fragment::Emoji { code, tone } => {
                    let emoji = crate::emotes::emoji::by_code(code).unwrap();
                    crate::emotes::emoji::resolve_glyph(emoji, tone)
                }
                _ => String::new(),
            })
            .collect()
    }

    #[test]
    fn shortcodes_become_glyphs() {
        assert_eq!(text_of(":point_right:"), "👉");
        assert_eq!(text_of("hi :point_right:, look"), "hi 👉, look");
        assert_eq!(text_of("a:thumbsup:b :point_right:"), "a👍b 👉");
        // Unknown and malformed shortcodes stay as typed; no infinite loop.
        assert_eq!(text_of(":nope: :::: leftover:"), ":nope: :::: leftover:");
        assert_eq!(text_of("12:30:45"), "12:30:45");
    }

    #[test]
    fn raw_emoji_and_mixed_text() {
        assert_eq!(text_of("hi 👉 there"), "hi 👉 there");
        assert_eq!(text_of("👋🏻 waving"), "👋🏻 waving");
        assert_eq!(text_of(":wave:👋"), "👋👋");
        assert_eq!(text_of("🇺🇸 flag"), "🇺🇸 flag");
    }

    #[test]
    fn emote_fragments_carry_their_source() {
        use crate::emotes::{Emote, EmoteSource};
        let mut registry = EmoteRegistry::default();
        registry.insert_third_party(vec![Emote {
            id: "1".into(),
            name: "Kappa7".into(),
            url: "https://cdn.7tv.app/emote/1/2x.webp".into(),
            width: 0,
            height: 0,
            zero_width: false,
            source: Some(EmoteSource::SevenTv),
        }]);
        registry.insert_emotes_scoped(
            [std::sync::Arc::new(crate::twitch::Emote {
                id: "25".into(),
                name: "Kappa".into(),
                images: crate::twitch::EmoteImages {
                    url_2x: "https://static-cdn.jtvnw.net/emoticons/v2/25/default/dark/2.0".into(),
                },
                emote_type: String::new(),
                owner_id: String::new(),
            })],
            crate::twitch::TwitchEmoteScope::Global,
        );
        let mut out = Vec::new();
        split_text_emotes("Kappa Kappa7", &registry, &mut out);
        let sources: Vec<EmoteSource> = out
            .into_iter()
            .filter_map(|f| match f {
                Fragment::Emote { source, .. } => Some(source),
                _ => None,
            })
            .collect();
        assert_eq!(sources, vec![EmoteSource::Twitch, EmoteSource::SevenTv]);
    }

    #[test]
    fn twitch_emote_fragments_carry_their_twitch_set() {
        use crate::emotes::{Emote, EmoteSource};
        use crate::twitch::TwitchEmoteScope;
        let mut registry = EmoteRegistry::default();
        registry.insert_emotes_scoped(
            [std::sync::Arc::new(crate::twitch::Emote {
                id: "25".into(),
                name: "Kappa".into(),
                images: crate::twitch::EmoteImages {
                    url_2x: "https://static-cdn.jtvnw.net/emoticons/v2/25/default/dark/2.0".into(),
                },
                emote_type: String::new(),
                owner_id: String::new(),
            })],
            TwitchEmoteScope::Global,
        );
        registry.insert_emotes_scoped(
            [std::sync::Arc::new(crate::twitch::Emote {
                id: "99".into(),
                name: "subhype".into(),
                images: crate::twitch::EmoteImages {
                    url_2x: "https://static-cdn.jtvnw.net/emoticons/v2/99/default/dark/2.0".into(),
                },
                emote_type: "subscriptions".into(),
                owner_id: String::new(),
            })],
            TwitchEmoteScope::Channel("xqc".into()),
        );
        registry.insert_third_party(vec![Emote {
            id: "1".into(),
            name: "Kappa7".into(),
            url: "https://cdn.7tv.app/emote/1/2x.webp".into(),
            width: 0,
            height: 0,
            zero_width: false,
            source: Some(EmoteSource::SevenTv),
        }]);
        let mut out = Vec::new();
        split_text_emotes("Kappa subhype Kappa7", &registry, &mut out);
        let scopes: Vec<Option<TwitchEmoteScope>> = out
            .into_iter()
            .filter_map(|f| match f {
                Fragment::Emote { scope, .. } => Some(scope),
                _ => None,
            })
            .collect();
        assert_eq!(
            scopes,
            vec![
                Some(TwitchEmoteScope::Global),
                Some(TwitchEmoteScope::Channel("xqc".into())),
                None,
            ]
        );
    }
}
