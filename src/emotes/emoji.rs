//! The full emoji catalogue (from FrankerFaceZ's emoji data): every unicode
//! emoji with its shortcodes, category, skin-tone variants, and the image URL
//! in each selectable emoji set. Also resolves raw unicode emoji back to their
//! catalogue entries, and applies the configured skin tone.

use std::collections::HashMap;
use std::sync::OnceLock;

/// One skin-tone variant of an emoji (a toned code like `1f44b-1f3fb`).
#[derive(Debug, Clone, Copy)]
pub struct Variant {
    /// The unified hex code, e.g. `1f44b-1f3fb`.
    pub code: &'static str,
    /// Tone 1..=5; 0 for multi-tone combos (not picked by the tone picker).
    pub tone: u8,
}

/// One emoji of the catalogue.
#[derive(Debug, Clone, Copy)]
pub struct Emoji {
    /// The unified hex code of the base emoji, e.g. `1f44b`.
    pub code: &'static str,
    /// Shortcode names (first one is the primary), lowercase, `_`-separated.
    pub names: &'static [&'static str],
    /// Category name, e.g. `people-body`.
    pub category: &'static str,
    /// Which image sets have a picture for this emoji (bitmask: google=8,
    /// blob=4, twitter=2, open=1).
    pub caps: u8,
    /// Skin-tone variants (empty for emoji without tones).
    pub variants: &'static [Variant],
}

/// A selectable image set for rendering emoji (`Native` shows the font glyph).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Style {
    /// The system emoji font, no image.
    Native,
    /// Twemoji (Twitter) — the default, has every emoji.
    #[default]
    Twitter,
    /// Google Noto.
    Google,
    /// OpenMoji.
    OpenMoji,
    /// Blob emoji (falls back to Noto for unsupported emoji).
    Blob,
}

impl Style {
    pub const ALL: [Style; 5] = [
        Style::Native,
        Style::Twitter,
        Style::Google,
        Style::OpenMoji,
        Style::Blob,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Style::Native => "Native",
            Style::Twitter => "Twitter (Twemoji)",
            Style::Google => "Google (Noto)",
            Style::OpenMoji => "OpenMoji",
            Style::Blob => "Blob",
        }
    }

    /// The setting value of this style.
    pub fn key(self) -> &'static str {
        match self {
            Style::Native => "native",
            Style::Twitter => "twitter",
            Style::Google => "google",
            Style::OpenMoji => "openmoji",
            Style::Blob => "blob",
        }
    }

    pub fn from_key(key: &str) -> Style {
        match key {
            "native" => Style::Native,
            "google" => Style::Google,
            "openmoji" => Style::OpenMoji,
            "blob" => Style::Blob,
            _ => Style::Twitter,
        }
    }

    /// The CDN path segment of this style (FFZ's emoji image server).
    fn path(self) -> Option<&'static str> {
        match self {
            Style::Native => None,
            Style::Twitter => Some("twemoji"),
            Style::Google => Some("noto"),
            Style::OpenMoji => Some("openmoji"),
            Style::Blob => Some("blob"),
        }
    }
}

/// Capability bits of an emoji's image availability (from FFZ's data).
const CAP_TWITTER: u8 = 1 << 1;
const CAP_GOOGLE: u8 = 1 << 3;
const CAP_BLOB: u8 = 1 << 2;
const CAP_OPEN: u8 = 1 << 0;

/// Where the emoji data comes from (FrankerFaceZ's emoji catalogue). The
/// `/script/emoji/v3.2.json` URL redirects here; requesting the static file
/// directly avoids needing redirect-following on the request.
const DATA_URL: &str = "https://cdn2.frankerfacez.com/static/emoji/v3.2.json";

/// How long the on-disk emoji catalogue is considered fresh before it is
/// refreshed from the network.
const CACHE_TTL_SECS: u64 = 7 * 24 * 60 * 60;

/// The cached catalogue file under the app data directory.
fn cache_path() -> std::path::PathBuf {
    crate::emotes::cache_dir().join("emoji.json")
}

struct Catalogue {
    /// Every emoji, in FFZ's listing order.
    emojis: Vec<Emoji>,
    /// Shortcode (lowercase, `_`-separated) → index into `emojis`.
    by_name: HashMap<&'static str, usize>,
    /// Unified code → index into `emojis` (base codes and variant codes).
    by_code: HashMap<&'static str, usize>,
    /// First glyph char → what may start with it, the best match first, to
    /// find raw unicode emoji in message text.
    by_first: HashMap<char, Vec<Sequence>>,
}

/// An emoji, or one of its skin tones, as it is written in text.
struct Sequence {
    glyph: String,
    /// The length of `glyph` in chars.
    chars: usize,
    /// Index into the catalogue's `emojis`.
    emoji: usize,
    /// The skin tone, 0 for the base form.
    tone: u8,
}

/// The loaded catalogue, set by [`init`]. Immutable once built (a refresh
/// swaps in a new leaked catalogue).
fn catalogue_cell() -> &'static std::sync::RwLock<Option<&'static Catalogue>> {
    static CELL: OnceLock<std::sync::RwLock<Option<&'static Catalogue>>> = OnceLock::new();
    CELL.get_or_init(|| std::sync::RwLock::new(None))
}

fn catalogue() -> Option<&'static Catalogue> {
    catalogue_cell().read().ok().and_then(|c| *c)
}

/// Parses FFZ's raw emoji data into a leaked (immutable, `'static`) catalogue.
fn parse(raw: &serde_json::Value) -> &'static Catalogue {
    let cats = &raw["c"];
    let cat_name = |ix: u64| -> &'static str {
        let name = cats[ix.to_string().as_str()].as_str().unwrap_or("");
        CATEGORY_NAMES
            .iter()
            .copied()
            .find(|n| *n == name)
            .unwrap_or("")
    };

    let mut emojis: Vec<Emoji> = Vec::new();
    let mut by_name: HashMap<&'static str, usize> = HashMap::new();
    let mut by_code: HashMap<&'static str, usize> = HashMap::new();
    let mut by_first: HashMap<char, Vec<Sequence>> = HashMap::new();
    let mut add_sequence = |code: &str, emoji: usize, tone: u8| {
        let glyph = glyph(code);
        if let Some(first) = glyph.chars().next() {
            by_first.entry(first).or_default().push(Sequence {
                chars: glyph.chars().count(),
                glyph,
                emoji,
                tone,
            });
        }
    };

    let Some(list) = raw["e"].as_array() else {
        return Box::leak(Box::new(Catalogue {
            emojis,
            by_name,
            by_code,
            by_first,
        }));
    };
    for entry in list {
        // Entry: [category, sort, names, name, unified, [x, y], caps,
        // variants, flag]. `names` may be a single string.
        let cat = entry[0].as_u64().unwrap_or(0);
        let names: &'static [&'static str] = match &entry[2] {
            serde_json::Value::Array(arr) => arr
                .iter()
                .filter_map(|n| n.as_str().map(|s| s.to_owned().leak() as &'static str))
                .collect::<Vec<&'static str>>()
                .leak(),
            serde_json::Value::String(s) => {
                vec![s.as_str().to_owned().leak() as &'static str].leak()
            }
            _ => continue,
        };
        let Some(code) = entry[4].as_str() else {
            continue;
        };
        let code: &'static str = code.to_lowercase().leak();
        let caps = entry[6].as_u64().unwrap_or(0) as u8;
        // Variant: [unified, [x, y], caps, tone, flag, name]; tone is an int
        // 1..=5 for normal skin tones, or a list for two-tone combos (kept
        // out of the picker, tone 0).
        let variants: &'static [Variant] = match entry[7].as_array() {
            Some(list) => list
                .iter()
                .filter_map(|v| {
                    let vcode = v[0].as_str()?.to_lowercase().leak();
                    let tone = v[3].as_u64().unwrap_or(0).min(u8::MAX as u64) as u8;
                    Some(Variant { code: vcode, tone })
                })
                .collect::<Vec<_>>()
                .leak(),
            None => &[],
        };

        let ix = emojis.len();
        emojis.push(Emoji {
            code,
            names,
            category: cat_name(cat),
            caps,
            variants,
        });
        for name in names {
            by_name.entry(name).or_insert(ix);
        }
        by_code.entry(code).or_insert(ix);
        add_sequence(code, ix, 0);
        for (n, v) in variants.iter().enumerate() {
            by_code.entry(v.code).or_insert(ix);
            // The first variant with a tone is the one drawn for it.
            if v.tone != 0 && !variants[..n].iter().any(|other| other.tone == v.tone) {
                add_sequence(v.code, ix, v.tone);
            }
        }
    }
    // The longest first (sequences like ZWJ combos and flags must win over
    // their prefixes), and the base form before a tone of the same length.
    for sequences in by_first.values_mut() {
        sequences.sort_by_key(|s| std::cmp::Reverse((s.chars, s.tone == 0)));
    }

    Box::leak(Box::new(Catalogue {
        emojis,
        by_name,
        by_code,
        by_first,
    }))
}

/// Installs a parsed catalogue (replacing any previous one).
fn install(raw: &serde_json::Value) {
    let cat = parse(raw);
    if let Ok(mut cell) = catalogue_cell().write() {
        *cell = Some(cat);
    }
    VERSION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    if let Ok(mut list) = loaded_listeners().lock() {
        list.retain(|tx| tx.try_send(()).is_ok());
    }
}

fn loaded_listeners() -> &'static std::sync::Mutex<Vec<async_channel::Sender<()>>> {
    static LISTENERS: std::sync::OnceLock<std::sync::Mutex<Vec<async_channel::Sender<()>>>> =
        std::sync::OnceLock::new();
    LISTENERS.get_or_init(|| std::sync::Mutex::new(Vec::new()))
}

/// Subscribes to notifications fired whenever a catalogue is installed (so
/// text typed before the catalogue loaded can be re-tokenized).
pub fn on_catalogue_loaded() -> async_channel::Receiver<()> {
    let (tx, rx) = async_channel::unbounded();
    if let Ok(mut list) = loaded_listeners().lock() {
        list.push(tx);
    }
    rx
}

/// A counter bumped every time a catalogue is installed, so callers can tell
/// when the emoji list changed (e.g. after the remote data loaded).
pub fn version() -> u64 {
    VERSION.load(std::sync::atomic::Ordering::Relaxed)
}

static VERSION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Loads the emoji catalogue: the on-disk cache immediately (when present),
/// then refreshes it from the network in the background when the cache is
/// missing or stale (or on the first run), repainting windows when it lands.
pub fn init(cx: &mut gpui_kit::App) {
    let path = cache_path();
    let mut fresh = false;
    if let Ok(bytes) = std::fs::read(&path)
        && let Ok(raw) = serde_json::from_slice::<serde_json::Value>(&bytes)
    {
        install(&raw);
        fresh = std::fs::metadata(&path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age.as_secs() < CACHE_TTL_SECS);
    }
    if fresh {
        return;
    }
    let http = cx.http_client();
    cx.spawn(async move |cx| {
        let load = || crate::emotes::get_json::<serde_json::Value>(&http, DATA_URL);
        let Some(raw) = crate::net::retry::retry(load, || true).await else {
            return;
        };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(bytes) = serde_json::to_vec(&raw) {
            let _ = std::fs::write(&path, bytes);
        }
        cx.update(|cx| {
            install(&raw);
            cx.refresh_windows();
        });
    })
    .detach();
}

/// The fixed list of FFZ category names, used to intern them as `'static`.
const CATEGORY_NAMES: [&str; 10] = [
    "smileys-emotion",
    "people-body",
    "component",
    "animals-nature",
    "food-drink",
    "travel-places",
    "activities",
    "objects",
    "symbols",
    "flags",
];

/// The unicode glyph of a unified hex code (`1f44b-1f3fb` → 👋🏻).
pub fn glyph(code: &str) -> String {
    code.split('-')
        .filter_map(|part| u32::from_str_radix(part, 16).ok())
        .filter_map(char::from_u32)
        .collect()
}

/// Every emoji of the catalogue (empty until the catalogue is loaded).
pub fn all() -> &'static [Emoji] {
    catalogue().map(|c| c.emojis.as_slice()).unwrap_or(&[])
}

/// Looks up an emoji by shortcode: case-insensitive, `-` and `_` are treated
/// as the same separator (`:point_right:`, `:point-right:`, `:Point_Right:`).
pub fn shortcode(name: &str) -> Option<&'static Emoji> {
    let norm = |s: &str| s.replace('-', "_").to_lowercase();
    let wanted = norm(name);
    if wanted.is_empty() {
        return None;
    }
    let cat = catalogue()?;
    cat.by_name.get(wanted.as_str()).map(|&ix| &cat.emojis[ix])
}

/// Looks up an emoji by its unified code or one of its variants.
pub fn by_code(code: &str) -> Option<&'static Emoji> {
    let cat = catalogue()?;
    cat.by_code
        .get(code.to_lowercase().as_str())
        .map(|&ix| &cat.emojis[ix])
}

/// Parses the raw unicode emoji at the start of `text`, returning the emoji,
/// its matched tone (0 = base form) and the matched sequence length in chars.
pub fn parse_raw(text: &str) -> Option<(&'static Emoji, u8, usize)> {
    let cat = catalogue()?;
    let sequences = cat.by_first.get(&text.chars().next()?)?;
    let found = sequences.iter().find(|s| text.starts_with(&s.glyph))?;
    Some((&cat.emojis[found.emoji], found.tone, found.chars))
}

/// The image URL of a skin-tone variant in `style`.
pub fn variant_image_url(emoji: &Emoji, tone: u8, style: Style) -> Option<String> {
    let path = style.path()?;
    let code = resolve_code(emoji, tone);
    let code = if uses_style(emoji, style) {
        style_code(style, code)
    } else {
        style_code(Style::Twitter, code)
    };
    Some(format!(
        "https://cdn2.frankerfacez.com/static/emoji/images/{path}/{code}.png"
    ))
}

/// Whether the style (or Twitter, which has all) has an image for `emoji`.
fn uses_style(emoji: &Emoji, style: Style) -> bool {
    let cap = match style {
        Style::Native => return true,
        Style::Twitter => CAP_TWITTER,
        Style::Google => CAP_GOOGLE,
        Style::OpenMoji => CAP_OPEN,
        Style::Blob => CAP_BLOB,
    };
    emoji.caps & cap != 0
}

/// FFZ's image file name is the lower-case unified code; some codes lack the
/// `-fe0f` suffix that the image file has — the CDN serves both names for
/// those, so the plain code is used.
fn style_code(_style: Style, code: &str) -> String {
    code.to_lowercase()
}

/// The unified code of `emoji` with `tone` applied (the base code when the
/// emoji has no such tone variant).
pub fn resolve_code(emoji: &Emoji, tone: u8) -> &'static str {
    if tone == 0 {
        return emoji.code;
    }
    emoji
        .variants
        .iter()
        .find(|v| v.tone == tone)
        .map(|v| v.code)
        .unwrap_or(emoji.code)
}

/// The glyph of `emoji` with `tone` applied.
pub fn resolve_glyph(emoji: &Emoji, tone: u8) -> String {
    glyph(resolve_code(emoji, tone))
}

/// A shortcode's "search text": every name plus the category.
pub fn search_text(emoji: &Emoji) -> String {
    let mut out = emoji.names.join(" ");
    out.push(' ');
    out.push_str(emoji.category);
    out
}

/// The byte length of the `:name:` shortcode at the start of `text` and its
/// emoji, if it names a known emoji (the `:([-+\w]+):` rule).
pub fn shortcode_at(text: &str) -> Option<(usize, &'static Emoji)> {
    let rest = text.strip_prefix(':')?;
    let len = rest
        .char_indices()
        .find(|(_, c)| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '+')))
        .map(|(i, _)| i)
        .unwrap_or(rest.len());
    if len == 0 || !rest[len..].starts_with(':') {
        return None;
    }
    shortcode(&rest[..len]).map(|emoji| (len + 2, emoji))
}

/// Finds every known `:shortcode:` in `text`: (byte range, emoji).
pub fn find_shortcodes(text: &str) -> Vec<(std::ops::Range<usize>, &'static Emoji)> {
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(rel) = text[i..].find(':') {
        let start = i + rel;
        if let Some((len, emoji)) = shortcode_at(&text[start..]) {
            out.push((start..start + len, emoji));
            i = start + len;
        } else {
            i = start + 1;
        }
    }
    out
}

/// Replaces every known `:shortcode:` in `text` with its (toned) unicode
/// glyph; unknown shortcodes are left as typed. Used at the send boundary so
/// a shortcode still in the box (e.g. typed just before pressing Enter) is
/// sent as the unicode symbol, never as literal text.
pub fn replace_shortcodes(text: &str, tone: u8) -> String {
    let found = find_shortcodes(text);
    if found.is_empty() {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0;
    for (range, emoji) in found {
        out.push_str(&text[cursor..range.start]);
        out.push_str(&resolve_glyph(emoji, tone));
        cursor = range.end;
    }
    out.push_str(&text[cursor..]);
    out
}

/// Finds every raw unicode emoji in `text`: (byte range, emoji, matched tone).
pub fn find_raw(text: &str) -> Vec<(std::ops::Range<usize>, &'static Emoji, u8)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < text.len() {
        if let Some((emoji, tone, chars)) = parse_raw(&text[i..]) {
            let len = text[i..]
                .char_indices()
                .nth(chars)
                .map(|(ix, _)| ix)
                .unwrap_or(text.len() - i);
            out.push((i..i + len, emoji, tone));
            i += len;
        } else {
            i += text[i..].chars().next().map(char::len_utf8).unwrap_or(1);
        }
    }
    out
}

/// Loads a small FFZ-format sample catalogue for unit tests.
#[cfg(test)]
pub(crate) fn ensure_test_catalogue() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let raw = serde_json::json!({
            "c": {"0": "smileys-emotion", "1": "people-body", "8": "symbols"},
            "e": [
                [0, 1, ["grinning", "gleeful"], "GRINNING FACE", "1f600", [0, 0], 15, 0, 1],
                [0, 2, ["point_right"], "BACKHAND INDEX POINTING RIGHT", "1f449", [0, 1], 15, 0, 1],
                [1, 3, "wave", "WAVING HAND SIGN", "1f44b", [0, 2], 15, [
                    ["1f44b-1f3fb", [0, 2], 15, 1, 1, "wave_tone1"],
                    ["1f44b-1f3fc", [0, 2], 15, 2, 1, "wave_tone2"],
                    ["1f44b-1f3fd", [0, 2], 15, 3, 1, "wave_tone3"]
                ], 1],
                [0, 4, ["thumbsup", "yes"], "THUMBS UP SIGN", "1f44d", [0, 3], 15, 0, 1],
                [8, 5, ["flag_us"], "UNITED STATES", "1f1fa-1f1f8", [0, 4], 14, 0, 1]
            ]
        });
        install(&raw);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalogue_is_full() {
        ensure_test_catalogue();
        assert!(all().len() >= 5);
        assert!(shortcode("point_right").is_some());
        assert!(shortcode("point-right").is_some());
        assert!(shortcode("POINT-RIGHT").is_some());
        assert!(shortcode("thumbsup").is_some());
        assert!(shortcode("nope_not_real").is_none());
    }

    #[test]
    fn raw_unicode_parses() {
        ensure_test_catalogue();
        let (emoji, tone, len) = parse_raw("👉 there").expect("point_right");
        assert_eq!(emoji.names[0], "point_right");
        assert_eq!(tone, 0);
        assert_eq!(len, 1);

        // Toned hand.
        let (emoji, tone, _) = parse_raw("👋🏻").expect("wave tone1");
        assert_eq!(emoji.names[0], "wave");
        assert_eq!(tone, 1);
        assert_eq!(resolve_glyph(emoji, tone), "👋🏻");

        // Every emoji and tone is found by its own glyph, whole.
        for emoji in all() {
            for tone in std::iter::once(0).chain(emoji.variants.iter().map(|v| v.tone)) {
                let glyph = resolve_glyph(emoji, tone);
                let (found, found_tone, len) = parse_raw(&glyph).expect(&glyph);
                assert_eq!(resolve_glyph(found, found_tone), glyph);
                assert_eq!(len, glyph.chars().count());
            }
        }

        // Flag (two codepoints) is matched whole.
        let (emoji, _, len) = parse_raw("🇺🇸!").expect("us flag");
        assert_eq!(len, 2);
        assert!(
            emoji
                .names
                .iter()
                .any(|n| n.contains("us") || *n == "flag_us")
        );
    }

    #[test]
    fn tone_variants_resolve() {
        ensure_test_catalogue();
        let wave = shortcode("wave").unwrap();
        assert_eq!(resolve_glyph(wave, 0), "👋");
        assert_eq!(resolve_glyph(wave, 3), "👋🏽");
        // Emoji without tones keep their base glyph.
        let grin = shortcode("grinning").unwrap();
        assert_eq!(resolve_glyph(grin, 3), "😀");
    }

    #[test]
    fn finds_shortcodes_and_raw_emoji() {
        ensure_test_catalogue();
        let found: Vec<_> = find_shortcodes("hi :point_right: and :nope: :wave:")
            .into_iter()
            .map(|(r, e)| (r.clone(), e.names[0]))
            .collect();
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].0, 3..16);
        assert_eq!(found[0].1, "point_right");
        assert_eq!(found[1].1, "wave");

        let raw = find_raw("a 👋🏻 b 👉");
        assert_eq!(raw.len(), 2);
        assert_eq!(raw[0].1.names[0], "wave");
        assert_eq!(raw[0].2, 1);
        assert_eq!(raw[1].1.names[0], "point_right");
    }

    #[test]
    fn replace_shortcodes_at_send() {
        ensure_test_catalogue();
        assert_eq!(replace_shortcodes("hi :point_right:, ok", 0), "hi 👉, ok");
        assert_eq!(replace_shortcodes("hi :wave:", 1), "hi 👋🏻");
        // Unknown shortcodes and plain text stay as typed.
        assert_eq!(replace_shortcodes(":nope: :wave:", 0), ":nope: 👋");
        assert_eq!(replace_shortcodes("no emoji here", 0), "no emoji here");
    }

    #[test]
    fn image_urls() {
        ensure_test_catalogue();
        let grin = shortcode("grinning").unwrap();
        assert!(variant_image_url(grin, 0, Style::Native).is_none());
        assert_eq!(
            variant_image_url(grin, 0, Style::Twitter).unwrap(),
            "https://cdn2.frankerfacez.com/static/emoji/images/twemoji/1f600.png"
        );
        assert!(
            variant_image_url(grin, 0, Style::Google)
                .unwrap()
                .contains("/noto/")
        );
        assert_eq!(Style::from_key("google"), Style::Google);
        assert_eq!(Style::from_key("weird"), Style::Twitter);
    }
}
