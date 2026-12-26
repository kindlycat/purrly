//! Autocomplete for the message input: typing `@` followed by the start of a
//! nickname opens a popup listing matching names seen in the channel's chat
//! messages; typing `:` followed by the start of an emote name lists matching
//! emotes; a `/` at the start of the message lists the chat commands. Pressing
//! Tab on a plain word being typed opens the emote popup for that word. Up/Down
//! select, Enter or Tab completes, Esc closes.

use std::ops::Range;
use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui_kit::base::input::{
    InlineToken, InlineTokenError, InputBaseState, InputMode, InputModeKind, TextareaMode,
};
use gpui_kit::component::list::{ListDelegate, ListItem, ListState};
use gpui_kit::component::{ActiveTheme as _, IndexPath, h_flex, v_flex};
use gpui_kit::*;

use super::emote_image::EmoteImage;
use crate::chat::NameStyle;

/// Heights of the rows. Each list has rows of one height, as it measures only
/// one of them.
const ROW_HEIGHT: f32 = 32.0;
const COMMAND_ROW_HEIGHT: f32 = 44.0;

/// Space around the rows.
pub const LIST_PADDING: f32 = 3.0;

/// The most height the rows of a list take.
const MAX_ROWS_HEIGHT: f32 = 320.0;

/// The height of a list with rows of `row_height` that take `rows_height` at
/// most. Only whole rows fit: the list would scroll a little when a row that is
/// cut off is selected.
fn max_list_height(rows_height: f32, row_height: f32) -> f32 {
    (rows_height / row_height).floor() * row_height + 2.0 * LIST_PADDING
}

/// Width of the column of emote images, so that the names line up. Wider emotes
/// take more.
const IMAGE_COLUMN: f32 = 28.0;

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

/// Whether the cursor is in the middle of a word: `Kap|pa`.
pub fn is_inside_word(text: &str, cursor: usize) -> bool {
    let before = text_before(text, cursor);
    let after = &text[before.len()..];
    before.ends_with(|c: char| !c.is_whitespace())
        && after.starts_with(|c: char| !c.is_whitespace())
}

/// The byte offset just after the last whitespace in `text`, which may be
/// longer than one byte (a no-break or an ideographic space).
fn last_word_start(text: &str) -> usize {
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

/// The word just before a trailing run of whitespace, with its byte range:
/// `"foo Kappa "` → `(Some(4..9), "Kappa")`. `None` when the text does not
/// end in whitespace or has no word before it.
pub fn word_before_trailing_space(text: &str) -> Option<(Range<usize>, &str)> {
    let trimmed_len = text.trim_end().len();
    if trimmed_len == text.len() {
        return None;
    }
    let word_start = last_word_start(&text[..trimmed_len]);
    let word = &text[word_start..trimmed_len];
    (!word.is_empty()).then_some((word_start..trimmed_len, word))
}

/// Every whitespace-delimited word in `text` that names an emote (per
/// `is_emote`), with its byte range: `"hi Kappa there Kappa"` →
/// `(4..9, "Kappa")`, `(16..21, "Kappa")`. Used to turn pasted words into
/// emote tokens.
pub fn emote_words<'a>(
    text: &'a str,
    is_emote: &impl Fn(&str) -> bool,
) -> Vec<(Range<usize>, &'a str)> {
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    for (i, c) in text.char_indices() {
        if c.is_whitespace() {
            if let Some(s) = start.take() {
                let word = &text[s..i];
                if is_emote(word) {
                    out.push((s..i, word));
                }
            }
        } else if start.is_none() {
            start = Some(i);
        }
    }
    if let Some(s) = start {
        let word = &text[s..];
        if is_emote(word) {
            out.push((s..text.len(), word));
        }
    }
    out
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

/// Applies a completion to the word before the cursor. Emote completions become
/// an atomic inline token whose text is the emote name (drawn as the emote
/// image);
/// mention completions become an atomic token `@name` (drawn in the user's
/// chat colour). A `:name:` emoji suggestion completes to its (toned) glyph
/// as plain text — the same unicode a pick in the emote panel sends. A command
/// completes to plain text too. Everything is followed by a space, with the
/// cursor after it. Returns whether the input changed.
pub fn apply_completion<M>(
    input: &Entity<InputBaseState<M>>,
    kind: TokenKind,
    name: &str,
    window: &mut Window,
    cx: &mut App,
) -> bool
where
    M: InputModeKind,
    InputBaseState<M>: CompInput,
{
    let state = input.read(cx);
    let (value, cursor) = (state.input_value(), state.input_cursor());
    let before = text_before(&value, cursor);
    let Some(range) = token_range(before, kind) else {
        return false;
    };
    // In the middle of a message there may be a space already.
    let has_space = value[before.len()..].starts_with(' ');
    let replace_with_text = |text: String, window: &mut Window, cx: &mut App| {
        input.update(cx, |input, cx| {
            let end = range.start + text.len() + 1;
            let text = if has_space { text } else { text + " " };
            input.input_set_selected_range(range.clone(), cx);
            input.input_replace(text.into(), window, cx);
            if has_space {
                input.input_set_selected_range(end..end, cx);
            }
        });
    };
    if kind == TokenKind::Command {
        replace_with_text(format!("/{name}"), window, cx);
        return true;
    }
    // Emoji shortcode suggestions (`:point_right:`) are text, not emote
    // tokens: replace them with the glyph so the message box's tokenizer
    // turns it into an emoji token (drawn as the emoji image).
    if kind == TokenKind::Emote
        && let Some(emoji) = name
            .strip_prefix(':')
            .and_then(|n| n.strip_suffix(':'))
            .and_then(crate::emotes::emoji::shortcode)
    {
        let glyph =
            crate::emotes::emoji::resolve_glyph(emoji, crate::config::settings().emoji_tone);
        replace_with_text(glyph.to_string(), window, cx);
        return true;
    }
    let token = match kind {
        TokenKind::Emote | TokenKind::BareEmote | TokenKind::Command => {
            InlineToken::new(name.to_string(), name.to_string())
        }
        TokenKind::Mention => InlineToken::new(format!("mention:{name}"), format!("@{name}")),
    };
    let token_end = range.start + token.text().len();
    let replaced = input.update(cx, |input, cx| {
        input
            .input_replace_range_with_token(range.clone(), token, window, cx)
            .is_ok()
    });
    if replaced {
        // A trailing space separates the token from the next word.
        input.update(cx, |input, cx| {
            if has_space {
                input.input_set_selected_range(token_end + 1..token_end + 1, cx);
            } else {
                input.input_insert(" ".into(), window, cx);
            }
        });
        return true;
    }
    // Fallback plain-text completion: replace only the token, in place.
    // `set_value` would drop the input's other inline tokens along
    // with their ranges.
    let replacement = match kind {
        TokenKind::Mention => format!("@{name}"),
        _ => name.to_string(),
    };
    replace_with_text(replacement, window, cx);
    true
}

/// Supplies the autocomplete candidates for the active tab.
pub type CandidatesFn = Rc<dyn Fn(&App) -> Vec<String>>;

/// A user whose name can be completed, by either name.
#[derive(Clone, Debug)]
pub struct Nickname {
    pub display_name: String,
    pub login: String,
}

/// Supplies the users of the active tab.
pub type NicknamesFn = Rc<dyn Fn(&App) -> Vec<Nickname>>;

/// The names the popup completes, by kind.
pub struct Candidates {
    pub nicknames: NicknamesFn,
    pub emotes: CandidatesFn,
    /// Command names, without the slash.
    pub commands: CandidatesFn,
    /// The messages sent in the active tab, latest first.
    pub sent: CandidatesFn,
}

/// A message mentioning the signed-in user, listed by the reply-to-mention
/// autocomplete (opened with Cmd+R).
#[derive(Clone, Debug)]
pub struct MentionItem {
    pub id: String,
    pub display_name: String,
    pub text: String,
}

/// Called when a mention is picked to reply to.
pub type MentionPickedFn = Rc<dyn Fn(&mut App, MentionItem)>;

/// Called with the sent message that was picked.
pub type SentPickedFn = Rc<dyn Fn(&mut App, String)>;

/// Renders a mention list row as a full styled message (badges, colours,
/// emotes).
pub type MentionRowFn = Rc<dyn Fn(&mut App, &MentionItem) -> AnyElement>;

/// What the autocomplete rows show of an emote besides its name.
#[derive(Default)]
pub struct EmotePreview {
    pub image: Option<EmoteImage>,
    /// Where the emote comes from, such as "7TV".
    pub source: &'static str,
}

/// Resolves an emote name for the autocomplete rows.
pub type EmotePreviewFn = Rc<dyn Fn(&mut App, &str) -> EmotePreview>;

/// Resolves a user's chat colour (ready to draw on the popup background) for
/// the user autocomplete rows.
pub type UserColorFn = Rc<dyn Fn(&App, &str) -> Option<Hsla>>;

/// The state a [`NickDelegate`] completes into: the single-line
/// [`InputState`] kind, or the auto-growing [`TextareaState`] kind used by
/// the message box.
pub trait CompInput: Sized {
    fn input_value(&self) -> SharedString;
    fn input_cursor(&self) -> usize;
    fn input_set_selected_range(&mut self, range: std::ops::Range<usize>, cx: &mut Context<Self>);
    fn input_replace(&mut self, text: SharedString, window: &mut Window, cx: &mut Context<Self>);
    fn input_insert(&mut self, text: SharedString, window: &mut Window, cx: &mut Context<Self>);
    fn input_replace_range_with_token(
        &mut self,
        range: std::ops::Range<usize>,
        token: InlineToken,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), InlineTokenError>;
}

macro_rules! comp_input {
    ($mode:ty) => {
        impl CompInput for InputBaseState<$mode> {
            fn input_value(&self) -> SharedString {
                self.value()
            }
            fn input_cursor(&self) -> usize {
                self.cursor()
            }
            fn input_set_selected_range(
                &mut self,
                range: std::ops::Range<usize>,
                cx: &mut Context<Self>,
            ) {
                self.set_selected_range(range, cx)
            }
            fn input_replace(
                &mut self,
                text: SharedString,
                window: &mut Window,
                cx: &mut Context<Self>,
            ) {
                self.replace(text, window, cx)
            }
            fn input_insert(
                &mut self,
                text: SharedString,
                window: &mut Window,
                cx: &mut Context<Self>,
            ) {
                self.insert(text, window, cx)
            }
            fn input_replace_range_with_token(
                &mut self,
                range: std::ops::Range<usize>,
                token: InlineToken,
                window: &mut Window,
                cx: &mut Context<Self>,
            ) -> Result<(), InlineTokenError> {
                self.replace_range_with_token(range, token, window, cx)
            }
        }
    };
}
comp_input!(InputMode);
comp_input!(TextareaMode);

pub struct NickDelegate<M: InputModeKind = InputMode> {
    input: Entity<InputBaseState<M>>,
    candidates: Candidates,
    emote_preview: EmotePreviewFn,
    user_color: UserColorFn,
    _mode: std::marker::PhantomData<fn() -> M>,
    mention_row: MentionRowFn,
    on_mention_picked: MentionPickedFn,
    on_sent_picked: SentPickedFn,
    items: Vec<String>,
    /// The names shown for `items` while these are nicknames.
    nickname_labels: Vec<String>,
    /// What `items` were searched for, without the `@`, `:` or `/`.
    query: String,
    /// The input's text and cursor that `items` were searched for.
    searched: (SharedString, usize),
    kind: Option<TokenKind>,
    selected: Option<IndexPath>,
    /// The plain word (as it was when Tab was pressed) the emote popup was
    /// opened for; the word before the cursor keeps matching emote names while
    /// it is still that same word being edited.
    bare_seed: Option<String>,
    /// `items` are sent messages (Cmd+H). They are searched for the whole text
    /// of the input, until the list is closed.
    sent_mode: bool,
    /// The reply-to-mention list is showing (Cmd+R).
    mentions_mode: bool,
    mention_items: Vec<MentionItem>,
    /// The input text when the mention list was opened; editing it closes
    /// the list.
    mentions_open_value: String,
    /// The most height the rows take.
    rows_height: f32,
}

impl<M: InputModeKind> NickDelegate<M>
where
    InputBaseState<M>: CompInput,
{
    pub fn new(
        input: Entity<InputBaseState<M>>,
        candidates: Candidates,
        emote_preview: EmotePreviewFn,
        user_color: UserColorFn,
        mention_row: MentionRowFn,
        on_mention_picked: MentionPickedFn,
        on_sent_picked: SentPickedFn,
    ) -> Self {
        Self {
            input,
            candidates,
            emote_preview,
            user_color,
            _mode: std::marker::PhantomData,
            mention_row,
            on_mention_picked,
            on_sent_picked,
            items: Vec::new(),
            nickname_labels: Vec::new(),
            query: String::new(),
            searched: Default::default(),
            kind: None,
            selected: None,
            bare_seed: None,
            sent_mode: false,
            mentions_mode: false,
            mention_items: Vec::new(),
            mentions_open_value: String::new(),
            rows_height: MAX_ROWS_HEIGHT,
        }
    }

    /// Shows only `rows` names at a time.
    pub fn visible_rows(mut self, rows: u8) -> Self {
        self.rows_height = f32::from(rows) * ROW_HEIGHT;
        self
    }

    /// Completes the token before the input's cursor with the delegate's item at
    /// `ix` (or the first item).
    fn complete(&mut self, ix: Option<usize>, window: &mut Window, cx: &mut App) {
        let Some(kind) = self.kind else { return };
        let ix = ix.or(if self.items.is_empty() { None } else { Some(0) });
        let Some(name) = ix.and_then(|i| self.items.get(i)).cloned() else {
            return;
        };
        apply_completion(&self.input, kind, &name, window, cx);
    }

    /// The popup's title, and what its keys do.
    pub fn heading(&self) -> (&'static str, &'static str) {
        if self.mentions_mode {
            return ("Reply to a mention", "Enter to reply");
        }
        if self.sent_mode {
            return ("Sent messages", "Tab or Enter to insert");
        }
        let title = match self.kind {
            Some(TokenKind::Emote | TokenKind::BareEmote) => "Emotes",
            Some(TokenKind::Command) => "Commands",
            Some(TokenKind::Mention) | None => "People",
        };
        (title, "Tab or Enter to insert")
    }

    /// The most height of the list.
    pub fn max_height(&self) -> Pixels {
        let commands = !self.mentions_mode && self.kind == Some(TokenKind::Command);
        px(max_list_height(
            self.rows_height,
            if commands {
                COMMAND_ROW_HEIGHT
            } else {
                ROW_HEIGHT
            },
        ))
    }

    /// Number of current matches.
    pub fn len(&self) -> usize {
        if self.mentions_mode {
            return self.mention_items.len();
        }
        self.items.len()
    }

    /// Whether the popup has anything to offer at the input's cursor.
    pub fn is_active(&self, cx: &App) -> bool {
        if self.mentions_mode || self.sent_mode {
            return true;
        }
        let (value, cursor) = self.input_state(cx);
        let before = text_before(&value, cursor);
        if before.ends_with(char::is_whitespace) {
            return false;
        }
        if token_prefix(before).is_some() {
            return true;
        }
        self.bare_word_at(&value, cursor).is_some()
    }

    /// The plain word that ends at the cursor, when the bare-emote popup was
    /// opened for it (or for a word it is still being edited from).
    fn bare_word_at<'a>(&self, value: &'a str, cursor: usize) -> Option<&'a str> {
        let seed = self.bare_seed.as_deref()?;
        if is_inside_word(value, cursor) {
            return None;
        }
        let word = bare_word(text_before(value, cursor))?;
        (word.starts_with(seed) || seed.starts_with(word)).then_some(word)
    }

    /// Opens the emote autocomplete for the plain word that ends at the cursor
    /// (Tab pressed on a word being typed).
    pub fn begin_bare_emote(&mut self, cx: &App) -> bool {
        let (value, cursor) = self.input_state(cx);
        let before = text_before(&value, cursor);
        if self.mentions_mode || token_prefix(before).is_some() || is_inside_word(&value, cursor) {
            return false;
        }
        let Some(word) = bare_word(before) else {
            return false;
        };
        self.sent_mode = false;
        self.searched = (value.clone(), cursor);
        self.bare_seed = Some(word.to_string());
        self.kind = Some(TokenKind::BareEmote);
        self.query = word.to_string();
        self.items = emote_matches(&self.candidates.emotes, word, cx);
        self.selected = None;
        !self.items.is_empty()
    }

    /// The input's text and cursor.
    fn input_state(&self, cx: &App) -> (SharedString, usize) {
        let input = self.input.read(cx);
        (input.input_value(), input.input_cursor())
    }

    /// Ends the completion after it was accepted.
    pub fn clear_accepted(&mut self) {
        self.bare_seed = None;
        self.items.clear();
        self.selected = None;
    }

    /// Opens the reply-to-mention list with `items` (the latest messages
    /// mentioning the signed-in user). Returns whether there is anything to
    /// show.
    pub fn begin_mentions(&mut self, items: Vec<MentionItem>, cx: &App) -> bool {
        self.mention_items = items;
        self.mentions_open_value = self.input.read(cx).input_value().to_string();
        self.mentions_mode = !self.mention_items.is_empty();
        self.sent_mode = false;
        self.items.clear();
        self.kind = None;
        self.bare_seed = None;
        self.selected = None;
        self.mentions_mode
    }

    /// Opens the list of those sent `messages` that contain `query`. Returns
    /// whether there is anything to show.
    pub fn begin_sent(&mut self, messages: &[String], query: &str, cx: &App) -> bool {
        self.clear_mentions();
        self.searched = self.input_state(cx);
        self.kind = None;
        self.bare_seed = None;
        self.selected = None;
        self.search_sent(messages, query);
        self.sent_mode = !self.items.is_empty();
        self.sent_mode
    }

    /// Closes the list of sent messages. Returns whether it was open.
    pub fn end_sent(&mut self) -> bool {
        let shown = self.sent_mode && !self.items.is_empty();
        if self.sent_mode {
            self.sent_mode = false;
            self.items.clear();
            self.selected = None;
        }
        shown
    }

    /// Whether the list shows sent messages.
    pub fn shows_sent(&self) -> bool {
        self.sent_mode && !self.items.is_empty()
    }

    fn search_sent(&mut self, messages: &[String], query: &str) {
        self.items = sent_matches(messages, query);
        self.query = query.to_string();
    }

    fn clear_mentions(&mut self) {
        self.mentions_mode = false;
        self.mention_items.clear();
        self.mentions_open_value.clear();
    }

    /// Rows the popup should show for the input's current text: none when the
    /// popup is inactive or the input changed since the mentions were opened.
    pub fn visible_count(&self, cx: &App) -> usize {
        if self.mentions_mode {
            if self.input.read(cx).input_value() != self.mentions_open_value {
                return 0;
            }
            return self.mention_items.len();
        }
        if self.sent_mode {
            return self.items.len();
        }
        // Hide the popup once the token is no longer being typed (e.g. "@ki "
        // / ":Kap " finished), or the cursor was moved away from it. After an
        // edit the search is about to follow.
        let (value, cursor) = self.input_state(cx);
        let moved = value == self.searched.0 && cursor != self.searched.1;
        if moved || !self.is_active(cx) {
            return 0;
        }
        self.items.len()
    }

    /// The name the user would accept: the selected row, or the first match.
    pub fn target(&self) -> Option<(TokenKind, String)> {
        let kind = self.kind?;
        let ix = self
            .selected
            .map(|ix| ix.row)
            .filter(|row| *row < self.items.len())
            .or(if self.items.is_empty() { None } else { Some(0) });
        ix.and_then(|i| self.items.get(i).cloned())
            .map(|name| (kind, name))
    }
}

impl<M: InputModeKind> NickDelegate<M>
where
    InputBaseState<M>: CompInput,
{
    /// The list clears the selection right after `perform_search` returns (the
    /// popup searches without highlighting). Highlights the first match
    /// afterwards so arrow-down starts from it and Tab can complete.
    fn select_first(&self, window: &mut Window, cx: &mut Context<ListState<Self>>) -> Task<()> {
        let has_items = !self.items.is_empty();
        cx.spawn_in(window, async move |list, cx| {
            if !has_items {
                return;
            }
            let _ = list.update_in(cx, |list, window, cx| {
                list.set_selected_index(Some(IndexPath::default()), window, cx);
            });
        })
    }
}

impl<M: InputModeKind> ListDelegate for NickDelegate<M>
where
    InputBaseState<M>: CompInput,
{
    type Item = ListItem;

    fn perform_search(
        &mut self,
        _query: &str,
        window: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) -> Task<()> {
        self.selected = None;
        if self.mentions_mode {
            // The mention list is fixed (the latest mentions); it only ends
            // when the input text changes or a row is accepted.
            if self.input.read(cx).input_value() == self.mentions_open_value {
                cx.notify();
                let has_items = !self.mention_items.is_empty();
                return cx.spawn_in(window, async move |list, cx| {
                    if !has_items {
                        return;
                    }
                    let _ = list.update_in(cx, |list, window, cx| {
                        list.set_selected_index(Some(IndexPath::default()), window, cx);
                    });
                });
            }
            self.clear_mentions();
        }
        if self.sent_mode {
            let messages = (self.candidates.sent)(cx);
            self.searched = self.input_state(cx);
            let query = self.searched.0.trim().to_string();
            self.search_sent(&messages, &query);
            cx.notify();
            return self.select_first(window, cx);
        }
        // The query is the whole text, without the cursor.
        let (value, cursor) = self.input_state(cx);
        let before = text_before(&value, cursor);
        self.searched = (value.clone(), cursor);
        let typed = token_prefix(before).filter(|_| !before.ends_with(char::is_whitespace));
        let token = match typed {
            Some((kind, prefix)) => {
                // A prefixed token takes over from a bare-word completion.
                self.bare_seed = None;
                self.kind = Some(kind);
                Some((kind, prefix.to_string()))
            }
            None => match self.bare_word_at(&value, cursor) {
                Some(word) => {
                    self.kind = Some(TokenKind::BareEmote);
                    Some((TokenKind::BareEmote, word.to_string()))
                }
                None => {
                    // Typed past the word the bare-emote popup was for.
                    self.bare_seed = None;
                    self.kind = None;
                    None
                }
            },
        };
        self.query = token
            .as_ref()
            .map(|(_, prefix)| prefix.clone())
            .unwrap_or_default();
        self.items = match token {
            Some((TokenKind::Mention, prefix)) => {
                let users = (self.candidates.nicknames)(cx);
                let (names, labels) = nickname_matches(&users, &prefix, NameStyle::current());
                self.nickname_labels = labels;
                names
            }
            Some((TokenKind::BareEmote, prefix)) => {
                emote_matches(&self.candidates.emotes, &prefix, cx)
            }
            Some((TokenKind::Emote, prefix)) => {
                let mut names = emote_matches(&self.candidates.emotes, &prefix, cx);
                names.extend(emoji_matches(&prefix));
                names.truncate(50);
                names
            }
            Some((TokenKind::Command, prefix)) => {
                command_matches((self.candidates.commands)(cx), &prefix)
            }
            None => Vec::new(),
        };
        cx.notify();
        self.select_first(window, cx)
    }

    fn items_count(&self, _section: usize, cx: &App) -> usize {
        self.visible_count(cx)
    }

    fn render_item(
        &mut self,
        ix: IndexPath,
        _window: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) -> Option<ListItem> {
        if self.mentions_mode {
            let item = self.mention_items.get(ix.row)?.clone();
            let row = (self.mention_row)(cx, &item);
            return Some(row_item(ix, ROW_HEIGHT).child(div().min_w_0().child(row)));
        }
        let name = self.items.get(ix.row)?.clone();
        let colors = cx.theme().colors;
        // Readable on the selected row, it is on the others too.
        let muted = crate::app::contrast::readable_on(
            colors.muted_foreground,
            super::style::selected_row_bg(&colors),
        );
        let matched = HighlightStyle {
            color: Some(colors.foreground),
            font_weight: Some(FontWeight::SEMIBOLD),
            ..Default::default()
        };
        if self.sent_mode {
            let highlights = match_range(&name, &self.query).map(|range| (range, matched));
            return Some(
                row_item(ix, ROW_HEIGHT).child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(if self.query.is_empty() {
                            colors.foreground
                        } else {
                            muted
                        })
                        .child(StyledText::new(name).with_highlights(highlights)),
                ),
            );
        }
        let row = match self.kind {
            Some(TokenKind::Emote | TokenKind::BareEmote) => {
                let preview = (self.emote_preview)(cx, &name);
                let image = match preview.image {
                    Some(image) => Some(image.into_any_element()),
                    // Native emoji style: show the glyph in the row.
                    None => name
                        .strip_prefix(':')
                        .and_then(|n| n.strip_suffix(':'))
                        .and_then(crate::emotes::emoji::shortcode)
                        .map(|emoji| {
                            let tone = crate::config::settings().emoji_tone;
                            let glyph = crate::emotes::emoji::resolve_glyph(emoji, tone);
                            div().text_lg().child(glyph).into_any_element()
                        }),
                };
                let highlights = match_range(&name, &self.query).map(|range| (range, matched));
                row_item(ix, ROW_HEIGHT).child(
                    h_flex()
                        .w_full()
                        .gap_2()
                        .child(
                            h_flex()
                                .flex_shrink_0()
                                .min_w(px(IMAGE_COLUMN))
                                .justify_center()
                                .children(image),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(muted)
                                .child(StyledText::new(name).with_highlights(highlights)),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_xs()
                                .text_color(muted)
                                .child(preview.source),
                        ),
                )
            }
            Some(TokenKind::Command) => {
                let info = crate::command::command_info(&name)?;
                row_item(ix, COMMAND_ROW_HEIGHT).child(
                    v_flex()
                        .w_full()
                        .min_w_0()
                        .child(
                            h_flex()
                                .gap_1p5()
                                .line_height(px(18.0))
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(format!("/{name}")),
                                )
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_color(muted)
                                        .child(info.args),
                                ),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_xs()
                                .line_height(px(16.0))
                                .text_color(muted)
                                .child(info.description),
                        ),
                )
            }
            _ => {
                // A nickname is drawn in the user's chat colour, when known.
                let label = self.nickname_labels.get(ix.row).unwrap_or(&name);
                let color = (self.user_color)(cx, &name);
                row_item(ix, ROW_HEIGHT).child(
                    div()
                        .truncate()
                        .font_weight(FontWeight::SEMIBOLD)
                        .when_some(color, |el, c| el.text_color(c))
                        .child(format!("@{label}")),
                )
            }
        };
        Some(row)
    }

    fn set_selected_index(
        &mut self,
        ix: Option<IndexPath>,
        _window: &mut Window,
        _cx: &mut Context<ListState<Self>>,
    ) {
        self.selected = ix;
    }

    fn confirm(
        &mut self,
        _secondary: bool,
        window: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) {
        if self.mentions_mode {
            // Enter replies to the chosen mention.
            let ix = self
                .selected
                .map(|ix| ix.row)
                .filter(|row| *row < self.mention_items.len())
                .or(if self.mention_items.is_empty() {
                    None
                } else {
                    Some(0)
                });
            if let Some(item) = ix.and_then(|i| self.mention_items.get(i)).cloned() {
                (self.on_mention_picked)(cx, item);
            }
            self.clear_mentions();
            self.items.clear();
            self.selected = None;
            cx.notify();
            return;
        }
        if self.sent_mode {
            let row = self.selected.map_or(0, |ix| ix.row);
            if let Some(text) = self.items.get(row).cloned() {
                (self.on_sent_picked)(cx, text);
            }
            self.end_sent();
            cx.notify();
            return;
        }
        let row = self.selected.map(|ix| ix.row);
        // A selected row should always exist; when the user presses Enter
        // without moving, fall back to the first match.
        let ix = row.or(if self.items.is_empty() { None } else { Some(0) });
        self.complete(ix, window, cx);
        self.items.clear();
        self.selected = None;
        self.bare_seed = None;
        cx.notify();
    }

    fn cancel(&mut self, _window: &mut Window, cx: &mut Context<ListState<Self>>) {
        self.clear_mentions();
        self.sent_mode = false;
        self.items.clear();
        self.selected = None;
        self.bare_seed = None;
        self.kind = None;
        cx.notify();
    }
}

/// The users one of whose names starts with `prefix`, in any case: the names to
/// insert, and those to show in the list.
fn nickname_matches(
    users: &[Nickname],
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

/// An empty row of the popup.
fn row_item(ix: IndexPath, height: f32) -> ListItem {
    ListItem::new(ix.row)
        .h(px(height))
        .overflow_hidden()
        // Inset in the panel, whose corners are rounder.
        .rounded(px(6.0))
        .px(px(6.0))
        .text_sm()
}

/// The `messages` that contain `query`, ignoring case.
fn sent_matches(messages: &[String], query: &str) -> Vec<String> {
    let query = query.to_lowercase();
    messages
        .iter()
        .filter(|message| message.to_lowercase().contains(&query))
        .cloned()
        .collect()
}

/// Where `name` contains `query`, ignoring case.
fn match_range(name: &str, query: &str) -> Option<Range<usize>> {
    if query.is_empty() {
        return None;
    }
    let query = query.to_lowercase();
    let start = name.to_lowercase().find(&query)?;
    let range = start..start + query.len();
    // Lowercasing can change the length of some letters.
    let same = name.get(range.clone())?.to_lowercase() == query;
    same.then_some(range)
}

/// Emotes matching `prefix` (substring, case-insensitive): names starting
/// with the prefix rank above ones that only contain it, then alphabetically;
/// capped so a short query stays cheap.
fn emote_matches(emotes: &CandidatesFn, prefix: &str, cx: &App) -> Vec<String> {
    best_matches(emotes(cx), prefix, 50)
}

/// The first `max` of [`emote_matches`].
fn best_matches(names: Vec<String>, prefix: &str, max: usize) -> Vec<String> {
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

/// The commands starting with `prefix`, the one called so first. None when that
/// one takes no arguments: Enter is to run it, not to complete it to a longer
/// one (`/shield` to `/shieldoff`).
fn command_matches(mut names: Vec<String>, prefix: &str) -> Vec<String> {
    let prefix = prefix.to_ascii_lowercase();
    if crate::command::command_info(&prefix).is_some_and(|c| c.args.is_empty()) {
        return Vec::new();
    }
    names.retain(|name| name.starts_with(&prefix));
    names.sort_by_key(|name| *name != prefix);
    names
}

/// Emoji shortcode suggestions for a `:prefix` query, as `:name:` strings.
fn emoji_matches(prefix: &str) -> Vec<String> {
    let prefix = prefix.to_lowercase();
    if prefix.is_empty() {
        return Vec::new();
    }
    let mut out: Vec<(String, &'static crate::emotes::emoji::Emoji)> = crate::emotes::emoji::all()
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

#[cfg(test)]
mod tests {
    use super::{
        COMMAND_ROW_HEIGHT, MAX_ROWS_HEIGHT, Nickname, ROW_HEIGHT, TokenKind, bare_word,
        best_matches, command_matches, emote_words, is_inside_word, match_range, max_list_height,
        mention_words, nickname_matches, sent_matches, text_before, token_prefix, token_range,
        word_before_trailing_space,
    };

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
        use crate::chat::NameStyle;
        let users =
            [("Tom", "tom"), ("太郎", "taro123"), ("Ann", "ann")].map(|(name, login)| Nickname {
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
    fn only_whole_rows_fit_in_the_list() {
        assert_eq!(
            max_list_height(MAX_ROWS_HEIGHT, ROW_HEIGHT),
            10.0 * 32.0 + 6.0
        );
        assert_eq!(
            max_list_height(MAX_ROWS_HEIGHT, COMMAND_ROW_HEIGHT),
            7.0 * 44.0 + 6.0
        );
    }

    #[test]
    fn the_matching_part_of_a_name() {
        assert_eq!(match_range("sadKap", "kap"), Some(3..6));
        assert_eq!(match_range(":wave:", "WAVE"), Some(1..5));
        assert_eq!(match_range("Kappa", ""), None);
        assert_eq!(match_range("Kappa", "x"), None);
        // "İ" is longer in lower case.
        assert_eq!(match_range("İKap", "kap"), None);
    }

    #[test]
    fn words_after_a_multi_byte_space() {
        for space in ['\u{a0}', '\u{3000}', '\u{2009}'] {
            let start = 1 + space.len_utf8();
            let text = format!("a{space}bc");
            assert_eq!(bare_word(&text), Some("bc"));
            assert_eq!(
                token_range(&text, TokenKind::BareEmote),
                Some(start..start + 2)
            );
            assert_eq!(token_prefix(&text), None);
            assert_eq!(
                token_prefix(&format!("a{space}@bc")),
                Some((TokenKind::Mention, "bc"))
            );
            assert_eq!(
                token_prefix(&format!("a{space}:bc")),
                Some((TokenKind::Emote, "bc"))
            );
            assert_eq!(
                word_before_trailing_space(&format!("a{space}bc{space}")),
                Some((start..start + 2, "bc"))
            );
        }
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
    fn sent_messages_match_anywhere() {
        let messages = ["Hello there", "well", "bye"].map(String::from);
        assert_eq!(sent_matches(&messages, "ELL"), ["Hello there", "well"]);
        assert_eq!(sent_matches(&messages, "nope"), [""; 0]);
        assert_eq!(sent_matches(&messages, ""), messages);
    }

    #[test]
    fn the_cursor_inside_a_word() {
        assert!(is_inside_word("hi Kappa", 6));
        for cursor in [0, 2, 3, 8] {
            assert!(!is_inside_word("hi Kappa", cursor), "{cursor}");
        }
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
    fn command_matches_by_prefix() {
        let matches = |prefix: &str| {
            let names = ["me", "slowoff", "slow", "shield", "shieldoff"].map(String::from);
            command_matches(names.into(), prefix)
        };
        assert_eq!(
            matches(""),
            ["me", "slowoff", "slow", "shield", "shieldoff"]
        );
        assert_eq!(matches("SH"), ["shield", "shieldoff"]);
        assert_eq!(matches("me"), ["me"]);
        assert_eq!(matches("slow"), ["slow", "slowoff"]);
        // Takes no arguments: Enter runs it.
        assert!(matches("shield").is_empty());
        assert!(matches("x").is_empty());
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

    #[test]
    fn emote_words_finds_emote_names_in_text() {
        let is_emote = |w: &str| matches!(w, "Kappa" | "PogChamp");
        assert_eq!(
            emote_words("hi Kappa there PogChamp", &is_emote),
            vec![(3..8, "Kappa"), (15..23, "PogChamp")]
        );
        assert_eq!(
            emote_words("Kappa Kappa", &is_emote),
            vec![(0..5, "Kappa"), (6..11, "Kappa")]
        );
        assert_eq!(
            emote_words("nothing here", &is_emote),
            Vec::<(std::ops::Range<usize>, &str)>::new()
        );
        assert!(emote_words("", &is_emote).is_empty());
    }

    #[test]
    fn word_before_trailing_space_finds_the_word() {
        assert_eq!(
            word_before_trailing_space("foo Kappa "),
            Some((4..9, "Kappa"))
        );
        assert_eq!(word_before_trailing_space("Kappa  "), Some((0..5, "Kappa")));
        assert_eq!(word_before_trailing_space("Kappa"), None);
        assert_eq!(word_before_trailing_space(" "), None);
        assert_eq!(word_before_trailing_space(""), None);
    }
}
