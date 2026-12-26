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
            if let Some(known) = registry.get(token) {
                if !plain.is_empty() {
                    out.push(Fragment::Text(std::mem::take(&mut plain)));
                }
                let (width, height) = known.dims().unwrap_or((0, 0));
                // A zero-width emote overlays the emote right before it; the
                // whitespace separating them is not shown. Without a preceding
                // emote it is an ordinary emote.
                let zero_width = known.zero_width && strip_space_before_emote(out);
                out.push(Fragment::Emote {
                    name: token.to_string(),
                    url: known.url().into_owned(),
                    width,
                    height,
                    zero_width,
                    source: known.source,
                    scope: known.scope.clone(),
                });
                continue;
            }
            split_word(token, &mut plain, out);
            continue;
        }
        plain.push_str(token);
    }
    if !plain.is_empty() {
        out.push(Fragment::Text(plain));
    }
}

/// Splits a word that is no emote into links, emoji, mentions and plain text.
fn split_word(word: &str, plain: &mut String, out: &mut Vec<Fragment>) {
    let (shortcode, raw_emoji) = (has_shortcode(word), has_raw_emoji(word));
    let mention = split_mention(word).filter(|_| !shortcode && !raw_emoji);
    if let Some((text, login, rest)) = mention {
        if !plain.is_empty() {
            out.push(Fragment::Text(std::mem::take(plain)));
        }
        out.push(Fragment::Mention {
            text: text.to_string(),
            login: login.to_lowercase(),
        });
        plain.push_str(rest);
    } else if let Some((start, end)) = find_url(word) {
        split_word(&word[..start], plain, out);
        if !plain.is_empty() {
            out.push(Fragment::Text(std::mem::take(plain)));
        }
        let url = &word[start..end];
        out.push(Fragment::Link {
            url: url.to_string(),
            text: url.to_string(),
        });
        split_word(&word[end..], plain, out);
    } else if shortcode {
        split_shortcodes(word, plain, out);
    } else if raw_emoji {
        split_raw_emoji(word, plain, out);
    } else {
        plain.push_str(word);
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
    raw_emoji_start(token).is_some()
}

/// Where the first raw unicode emoji of `token` starts.
fn raw_emoji_start(token: &str) -> Option<usize> {
    token
        .char_indices()
        .map(|(i, _)| i)
        .find(|&i| crate::emotes::emoji::parse_raw(&token[i..]).is_some())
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
/// it. Returns whether there is one: with anything else between them, the
/// zero-width emote has nothing to be drawn over.
fn strip_space_before_emote(out: &mut Vec<Fragment>) -> bool {
    let len = out.len();
    let before_is_emote = len >= 2 && matches!(out.get(len - 2), Some(Fragment::Emote { .. }));
    match out.last() {
        Some(Fragment::Emote { .. }) => true,
        Some(Fragment::Text(text)) if before_is_emote && text.trim().is_empty() => {
            out.pop();
            true
        }
        _ => false,
    }
}

/// Finds a URL (`http://` or `https://`) inside a whitespace-delimited token,
/// returning its byte range: it ends at an emoji, and trailing punctuation is not
/// part of it, nor is a closing bracket whose opening one is not in the URL.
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
                let mut end = raw_emoji_start(&token[start..]).map_or(token.len(), |i| start + i);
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
            if skip <= *s && s <= e {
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
        let (name, url, scope) = match registry.twitch_by_id(&id) {
            Some(known) => (
                known.emote.name.clone(),
                known.url().into_owned(),
                known.scope.clone(),
            ),
            // An emote from a channel we have not loaded (another channel's
            // sub emote): the registry does not know its set.
            None => (
                text.clone(),
                format!("https://static-cdn.jtvnw.net/emoticons/v2/{id}/default/dark/2.0"),
                None,
            ),
        };
        let (width, height) = crate::images::cache::image_dims(&url).unwrap_or((0, 0));
        out.push(Fragment::Emote {
            name,
            url,
            width,
            height,
            zero_width: false,
            source: crate::emotes::EmoteSource::Twitch,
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

    /// What `text` is split into, one short string per fragment.
    fn parts_of(text: &str, registry: &EmoteRegistry) -> Vec<String> {
        crate::emotes::emoji::ensure_test_catalogue();
        let mut out = Vec::new();
        split_text_emotes(text, registry, &mut out);
        out.into_iter()
            .map(|f| match f {
                Fragment::Text(text) => text,
                Fragment::Link { url, .. } => format!("link {url}"),
                Fragment::Mention { login, .. } => format!("mention {login}"),
                Fragment::Emoji { code, .. } => format!("emoji {code}"),
                Fragment::Emote {
                    name, zero_width, ..
                } if zero_width => format!("over {name}"),
                Fragment::Emote { name, .. } => format!("emote {name}"),
            })
            .collect()
    }

    #[test]
    fn links_touching_an_emoji_are_links() {
        let parts = |text: &str| parts_of(text, &EmoteRegistry::default());
        assert_eq!(
            parts("👉https://x.y/a"),
            ["emoji 1f449", "link https://x.y/a"]
        );
        assert_eq!(
            parts("https://x.y/a👉"),
            ["link https://x.y/a", "emoji 1f449"]
        );
        assert_eq!(
            parts("a:wave:https://x.y/a, b"),
            ["a", "emoji 1f44b", "link https://x.y/a", ", b"]
        );
        assert_eq!(
            parts("http://x.y👉https://x.y/a"),
            ["link http://x.y", "emoji 1f449", "link https://x.y/a"]
        );
        // A shortcode in a link is part of it.
        assert_eq!(parts("https://x.y/:wave:/a"), ["link https://x.y/:wave:/a"]);
        assert_eq!(parts("https://👉"), ["https://", "emoji 1f449"]);
        // Mentions stay as they were.
        assert_eq!(parts("@bob👋"), ["@bob", "emoji 1f44b"]);
        assert_eq!(parts("@bob,https://x.y"), ["mention bob", ",https://x.y"]);
    }

    #[test]
    fn a_zero_width_emote_covers_only_the_emote_right_before_it() {
        use crate::emotes::{Emote, EmoteSource};
        let emote = |name: &str, zero_width| Emote {
            id: name.into(),
            name: name.into(),
            url: format!("https://cdn.7tv.app/emote/{name}/2x.webp"),
            width: 0,
            height: 0,
            zero_width,
            source: Some(EmoteSource::SevenTv),
        };
        let mut registry = EmoteRegistry::default();
        registry.insert_third_party(vec![emote("Base", false), emote("Rain", true)]);
        let parts = |text: &str| parts_of(text, &registry);
        assert_eq!(
            parts("Base Rain Rain"),
            ["emote Base", "over Rain", "over Rain"]
        );
        assert_eq!(
            parts("Base hello Rain"),
            ["emote Base", " hello ", "emote Rain"]
        );
        assert_eq!(parts("hello Rain"), ["hello ", "emote Rain"]);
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
    fn malformed_emote_ranges_are_ignored() {
        let line = "@reply-parent-display-name=bob;reply-parent-msg-id=1 \
                    :ann!ann@ann PRIVMSG #chan :@bob Kappa hi";
        let Some(crate::twitch::irc::IrcEvent::Message(message)) =
            crate::twitch::irc::handle_line(line)
        else {
            panic!("not a message");
        };
        let emotes = |ranges| {
            let mut message = message.clone();
            message.emotes = vec![("25".into(), ranges)];
            let fragments = super::build_fragments(&message, &EmoteRegistry::default());
            let emotes = fragments.iter();
            emotes
                .filter(|f| matches!(f, Fragment::Emote { .. }))
                .count()
        };
        assert_eq!(emotes(vec![(5, 9)]), 1);
        // Backwards, ending in the removed mention, and past the end.
        assert_eq!(emotes(vec![(9, 5), (6, 2), (5, 99), (0, 3)]), 0);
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
