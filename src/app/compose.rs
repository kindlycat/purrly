//! What the message box does: sending, replies, mentions and image uploads.

use gpui_kit::component::input::TextareaState;
use gpui_kit::*;

use super::App;
use crate::chat::{self, ChatTab, ReplyTarget};
use crate::ui::autocomplete::MentionItem;

/// Image uploads.
#[derive(Default)]
pub(super) struct Uploads {
    /// Image uploads in flight, by id (shown in the status bar). Dropping a
    /// task cancels its upload.
    pub(super) in_flight: Vec<(u64, Task<()>)>,
    pub(super) next_id: u64,
    /// Last upload error, shown in the status bar until dismissed.
    pub(super) error: Option<String>,
}

/// The longest message Twitch accepts, in characters.
pub(super) const MAX_MESSAGE_CHARS: usize = 500;

/// How many more characters fit into the message `typed` in the message box
/// (negative: how many are too many), as [`App::send_text`] would send it.
/// `None` for a command that sends no message.
pub(super) fn chars_left(typed: &str) -> Option<isize> {
    let sent =
        crate::emotes::emoji::replace_shortcodes(typed, crate::config::settings().emoji_tone);
    let chars = match crate::command::parse_command(sent.trim()) {
        None => sent.trim().chars().count(),
        Some(crate::command::ChatCommand::Me(text)) => text.chars().count(),
        Some(_) => return None,
    };
    Some(MAX_MESSAGE_CHARS as isize - chars as isize)
}

/// `text` with its lines joined by spaces: a Twitch message has no line breaks.
pub(super) fn single_line(text: &str) -> String {
    let lines: Vec<&str> = text
        .split(['\r', '\n'])
        .filter(|line| !line.trim().is_empty())
        .collect();
    lines.join(" ")
}

/// Sends `text` as a chat message in `tab`, as a reply when a reply target is
/// set. Twitch echoes the message back over IRC (with its real id and tags),
/// which is what adds it to the transcript. Returns `false` when nothing was
/// sent: the connection is down, or the message being replied to was deleted
/// (the reply banner says so).
pub(super) fn send_to_chat(text: &str, tab: &Entity<ChatTab>, cx: &mut gpui_kit::App) -> bool {
    tab.update(cx, |tab, cx| {
        if tab.reply_target_deleted() {
            return false;
        }
        let Some(target) = tab.reply_target.clone() else {
            return tab.send(text, cx);
        };
        let sent = tab.send_reply(text, &target.id, cx);
        if sent {
            tab.reply_target = None;
            cx.notify();
        }
        sent
    })
}

impl App {
    /// Returns keyboard focus to the message box after actions that take it
    /// away (clicking a tab, adding or closing one, …).
    pub(super) fn focus_message_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.message_input
            .update(cx, |input, cx| input.focus(window, cx));
    }

    /// Whether a message can be written: the user is signed in and the active
    /// tab is connected. Otherwise the message box keeps its text, but takes no
    /// changes.
    pub(super) fn can_write(&self, cx: &gpui_kit::App) -> bool {
        self.config.tokens.is_some()
            && self
                .tabs
                .get(self.active)
                .is_some_and(|tab| tab.read(cx).is_connected())
    }

    /// Uploads an image file in the background and appends its public link to
    /// the message box when it finishes.
    pub(super) fn upload_image_file(&mut self, path: std::path::PathBuf, cx: &mut Context<Self>) {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "image".into());
        if !crate::images::upload::is_image_path(&path) {
            self.uploads.error = Some(format!("{name} is not an image"));
            self.changed(cx);
            return;
        }
        self.start_upload(crate::images::upload::upload_file(path), cx);
    }

    /// Uploads raw image bytes (e.g. from the clipboard).
    pub(super) fn upload_image_bytes(
        &mut self,
        bytes: Vec<u8>,
        format: gpui_kit::ImageFormat,
        cx: &mut Context<Self>,
    ) {
        let ext = format.extension();
        let name = format!("image.{ext}");
        let mime = format.mime_type();
        self.start_upload(
            async move { crate::images::upload::upload_bytes(bytes, &name, mime).await },
            cx,
        );
    }

    /// Runs `upload` in the background, shown in the status bar until it
    /// finishes or is cancelled.
    fn start_upload(
        &mut self,
        upload: impl Future<Output = Result<String, String>> + 'static,
        cx: &mut Context<Self>,
    ) {
        let id = self.uploads.next_id;
        self.uploads.next_id += 1;
        self.uploads.error = None;
        let task = cx.spawn(async move |weak, cx| {
            let result = upload.await;
            cx.update(|cx| {
                if let Some(app) = weak.upgrade() {
                    app.update(cx, |this, cx| {
                        this.uploads.in_flight.retain(|(upload, _)| *upload != id);
                        this.finish_upload(result, cx);
                    });
                }
            });
        });
        self.uploads.in_flight.push((id, task));
        self.changed(cx);
    }

    /// Called on the main thread when an upload finishes: appends the link to
    /// the message box or shows the error.
    fn finish_upload(&mut self, result: Result<String, String>, cx: &mut Context<Self>) {
        match result {
            Ok(link) => {
                self.defer_in_window(cx, move |this, window, cx| {
                    this.append_to_message(&link, window, cx);
                    this.focus_message_input(window, cx);
                    this.changed(cx);
                });
            }
            Err(e) => {
                self.uploads.error = Some(e);
                self.changed(cx);
            }
        }
    }

    /// Runs `change` with the chat window: changing the message box needs it, and
    /// it can only be updated once this update of the app has finished. The
    /// settings and image viewer windows are left alone.
    pub(super) fn defer_in_window(
        &self,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let weak = cx.weak_entity();
        let handle = self.window.handle;
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, window, cx| {
                if let Some(app) = weak.upgrade() {
                    app.update(cx, |this, cx| change(this, window, cx));
                }
            });
        });
    }

    /// Puts the `text` sent in `tab` back in the message box: it failed.
    /// Returns `false` when something else was typed since or another tab is
    /// active.
    pub(super) fn restore_message(
        &mut self,
        text: &str,
        tab: &Entity<ChatTab>,
        cx: &mut Context<Self>,
    ) -> bool {
        let free = self.tabs.get(self.active) == Some(tab)
            && self.message_input.read(cx).value().is_empty();
        if free {
            let text = text.to_string();
            self.defer_in_window(cx, move |this, window, cx| {
                this.append_to_message(&text, window, cx);
                let input = this.message_input.clone();
                this.tokenize_emotes(&input, window, cx);
                this.changed(cx);
            });
        }
        free
    }

    /// Adds `text` to the end of the message, after a space. The rest of the
    /// message keeps its emotes, and the cursor stays in a word being typed.
    pub(super) fn append_to_message(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = single_line(text);
        self.message_input.update(cx, |input, cx| {
            let value = input.value();
            let after_word = value.ends_with(|c: char| !c.is_whitespace());
            let selection = input.selected_range();
            input.set_selected_range(value.len()..value.len(), cx);
            let sep = if after_word { " " } else { "" };
            input.replace(format!("{sep}{text}"), window, cx);
            if after_word || selection.end < value.len() {
                input.set_selected_range(selection, cx);
            }
        });
    }

    pub(super) fn send_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = single_line(&self.message_input.read(cx).value());
        // The status bar says when there is no connection.
        if text.trim().is_empty() || !self.can_write(cx) {
            return;
        }
        // A message that could not be sent stays in the box.
        if self.send_text(&text, cx) {
            self.close_sent_list(cx);
            if let Some(tab) = self.tabs.get(self.active) {
                tab.update(cx, |tab, _| tab.sent_history.push(&text));
            }
            self.message_input
                .update(cx, |s, cx| s.set_value("", window, cx));
        }
    }

    /// Sends `text` in the active tab as the signed-in user, or runs the chat
    /// command it is. Returns `false` when that was not possible: the text is
    /// to stay in the box then.
    fn send_text(&mut self, text: &str, cx: &mut Context<Self>) -> bool {
        // A `:shortcode:` still in the text (e.g. typed just before Enter,
        // before the deferred tokenizer ran) goes out as the unicode symbol.
        let replaced =
            crate::emotes::emoji::replace_shortcodes(text, crate::config::settings().emoji_tone);
        let text = replaced.as_str();
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return true;
        }
        let Some(tab) = self.tabs.get(self.active).cloned() else {
            return true;
        };
        self.clear_command_error(cx);
        // Twitch would drop it.
        if let Some(over) = chars_left(trimmed).filter(|left| *left < 0) {
            let over = over.unsigned_abs();
            let plural = if over == 1 { "" } else { "s" };
            self.command_error = Some(format!(
                "Message is too long by {over} character{plural} (the limit is {MAX_MESSAGE_CHARS})"
            ));
            self.changed(cx);
            return false;
        }
        // A `/command` is handled here (Twitch's IRC server no longer
        // accepts chat commands over PRIVMSG: it answers "Unrecognized
        // command").
        if let Some(command) = crate::command::parse_command(trimmed) {
            let info = crate::command::typed_command(trimmed);
            return self.run_chat_command(command, info, trimmed, tab, cx);
        }
        send_to_chat(text, &tab, cx)
    }

    /// Removes the command error from the status bar: the text it is about was
    /// changed or sent.
    pub(super) fn clear_command_error(&mut self, cx: &mut Context<Self>) {
        if self.command_error.take().is_some() {
            self.changed(cx);
        }
    }

    /// The Helix client, or `None` with a notice in the tab that signing in is
    /// needed to do `what`.
    pub(super) fn helix_or_notice(
        &mut self,
        what: &str,
        tab: &Entity<ChatTab>,
        cx: &mut Context<Self>,
    ) -> Option<crate::twitch::Helix> {
        let helix = self.helix_authed();
        if helix.is_none() {
            tab.update(cx, |tab, cx| {
                tab.add_notice(format!("You must be signed in to {what}."), cx)
            });
            self.changed(cx);
        }
        helix
    }

    /// Copies the message text and sends it in the active tab.
    pub(super) fn copy_and_send(&mut self, text: String, cx: &mut Context<Self>) {
        let text =
            crate::emotes::emoji::replace_shortcodes(&text, crate::config::settings().emoji_tone);
        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(text.clone()));
        // Sends as a plain message, not as a reply. The user may have signed out
        // since the button was drawn.
        if self.config.tokens.is_some()
            && let Some(tab) = self.tabs.get(self.active).cloned()
        {
            tab.update(cx, |tab, cx| tab.send(&text, cx));
        }
        self.changed(cx);
    }

    /// Messages mentioning the signed-in user in the active tab, latest first.
    fn mention_candidates(&self, cx: &mut Context<Self>) -> Vec<MentionItem> {
        let Some(tab) = self.tabs.get(self.active) else {
            return Vec::new();
        };
        tab.read(cx)
            .lines
            .iter()
            .rev()
            .filter(|l| l.mentions_me && !l.own && !l.deleted)
            .take(10)
            .map(|l| MentionItem {
                id: l.id.clone(),
                display_name: crate::chat::NameStyle::current()
                    .short(&l.display_name, &l.login)
                    .to_string(),
                text: l.text.clone(),
            })
            .collect()
    }

    /// Opens the reply-to-mention list in the message box's autocomplete
    /// popup. Returns whether there is anything to show.
    pub(super) fn open_mentions_popup(&mut self, cx: &mut Context<Self>) -> bool {
        let items = self.mention_candidates(cx);
        self.nick_list.update(cx, |list, cx| {
            let opened = list.delegate_mut().begin_mentions(items, cx);
            if opened {
                cx.notify();
            }
            opened
        })
    }

    /// Sets the active tab's reply target to a message picked in the
    /// reply-to-mention list.
    pub(super) fn start_reply_to(&mut self, item: MentionItem, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.get(self.active).cloned() {
            tab.update(cx, |tab, cx| {
                tab.reply_target = Some(ReplyTarget {
                    id: item.id,
                    display_name: item.display_name,
                    body: item.text,
                });
                cx.notify();
            });
        }
        self.changed(cx);
    }

    /// Sets the active tab's reply target: the next sent message is a reply
    /// to `target`.
    pub(super) fn start_reply(
        &mut self,
        target: ReplyTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(tab) = self.tabs.get(self.active).cloned() {
            tab.update(cx, |tab, cx| {
                tab.reply_target = Some(target);
                cx.notify();
            });
        }
        self.focus_message_input(window, cx);
        self.changed(cx);
    }

    /// Inserts `@name ` into the message box at the cursor (replacing any
    /// selection) and turns it into a mention token, as when typing or
    /// pasting a mention. Called when the sender's name is clicked in a chat
    /// line; `name` keeps the display name's casing.
    pub(super) fn insert_mention(
        &mut self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if name.is_empty() || !self.can_write(cx) {
            return;
        }
        let mention = format!("@{name} ");
        self.message_input
            .update(cx, |input, cx| input.replace(mention, window, cx));
        let input = self.message_input.clone();
        self.tokenize_emotes(&input, window, cx);
        self.focus_message_input(window, cx);
        self.changed(cx);
    }

    /// Cancels replying (the next message is sent normally).
    pub(super) fn cancel_reply(&mut self, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.get(self.active).cloned() {
            tab.update(cx, |tab, cx| {
                tab.reply_target = None;
                cx.notify();
            });
        }
        self.changed(cx);
    }

    /// Replaces every emote-named word and every `@name` mention in the
    /// message box with inline tokens, so pasted text renders its emote names
    /// as images and its mentions in the user's chat colour. Existing tokens
    /// (and words overlapping them) are left alone.
    pub(super) fn tokenize_emotes(
        &self,
        input: &Entity<TextareaState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use gpui_kit::component::input::InlineToken;
        let text = input.read(cx).value().to_string();
        // (range, token): emote names, `@name` mentions, emoji shortcodes and
        // raw unicode emoji. Emoji shortcodes are replaced by their glyph
        // text, so ranges are applied back-to-front (later replacements can
        // change the length of the text before them).
        let mut tokens: Vec<(std::ops::Range<usize>, InlineToken)> = Vec::new();
        if let Some(tab) = self.tabs.get(self.active) {
            let registry = &tab.read(cx).registry;
            let user_id = self.config.user_id.as_deref();
            let is_emote = |word: &str| registry.get_for(word, user_id).is_some();
            for (range, word) in crate::ui::autocomplete::emote_words(&text, &is_emote) {
                tokens.push((range, InlineToken::new(word.to_string(), word.to_string())));
            }
        }
        for (range, name) in crate::ui::autocomplete::mention_words(&text) {
            tokens.push((
                range,
                InlineToken::new(format!("mention:{name}"), format!("@{name}")),
            ));
        }
        // Emoji: `:shortcode:` tokens become their (toned) glyph text, raw
        // emoji keep their glyph text.
        let tone = crate::config::settings().emoji_tone;
        for (range, emoji) in crate::emotes::emoji::find_shortcodes(&text) {
            let glyph = crate::emotes::emoji::resolve_glyph(emoji, tone);
            tokens.push((
                range,
                InlineToken::new(format!("emoji:{}", emoji.code), glyph),
            ));
        }
        for (range, emoji, raw_tone) in crate::emotes::emoji::find_raw(&text) {
            let original_text = text[range.clone()].to_string();
            let tone_applied = if raw_tone == 0 { tone } else { raw_tone };
            // A base-form raw emoji takes the configured tone (so the text
            // sent carries it); an explicit tone in the text stays as is.
            let token_text = if tone_applied != raw_tone {
                crate::emotes::emoji::resolve_glyph(emoji, tone_applied)
            } else {
                original_text
            };
            tokens.push((
                range,
                InlineToken::new(format!("emoji:{}:{tone_applied}", emoji.code), token_text),
            ));
        }
        if tokens.is_empty() {
            self.combine_effects(input, cx);
            return;
        }
        let selection = input.read(cx).selected_range();
        let existing: Vec<std::ops::Range<usize>> = input
            .read(cx)
            .tokens()
            .iter()
            .map(|span| span.range())
            .collect();
        // Apply back-to-front so a replacement that changes the text length
        // does not shift the ranges still to be replaced.
        tokens.sort_by_key(|(range, _)| std::cmp::Reverse(range.start));
        let original = text.clone();
        let mut changed = false;
        let mut new_selection = selection;
        for (range, token) in tokens {
            let overlaps = existing
                .iter()
                .any(|r| r.start < range.end && range.start < r.end);
            if overlaps {
                continue;
            }
            let delta = token.text().len() as isize - original[range.clone()].len() as isize;
            let old_end = range.end;
            input.update(cx, |input, cx| {
                let _ = input.replace_range_with_token(range, token, window, cx);
            });
            if delta != 0 {
                let shift = |pos: usize| -> usize {
                    if pos >= old_end {
                        (pos as isize + delta).max(0) as usize
                    } else {
                        pos
                    }
                };
                new_selection = shift(new_selection.start)..shift(new_selection.end);
            }
            changed = true;
        }
        if changed {
            input.update(cx, |input, cx| input.set_selected_range(new_selection, cx));
        }
        self.combine_effects(input, cx);
    }

    /// Makes one token of every emote token and those of the effects on it. The
    /// text stays the same.
    pub(super) fn combine_effects(&self, input: &Entity<TextareaState>, cx: &mut Context<Self>) {
        use gpui_kit::component::input::{InlineToken, InputContent};
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        let state = input.read(cx);
        let text = state.value();
        let is_emote = |id: &str| !id.starts_with("mention:") && !id.starts_with("emoji:");
        let words: Vec<_> = state
            .tokens()
            .iter()
            .filter(|span| is_emote(span.token().id()))
            .map(|span| span.range())
            .collect();
        let user_id = self.config.user_id.as_deref().unwrap_or_default();
        let registry = &tab.read(cx).registry;
        let mut combined = chat::emotes_with_codes(&text, &words, user_id, registry);
        combined.retain(|range| !words.contains(range));
        if combined.is_empty() {
            return;
        }
        let kept = state
            .tokens()
            .iter()
            .map(|span| (span.range(), span.token().clone()))
            .filter(|(token, _)| {
                let covers = |range: &std::ops::Range<usize>| {
                    range.start < token.end && token.start < range.end
                };
                !combined.iter().any(covers)
            });
        let new = combined.iter().map(|range| {
            let text = text[range.clone()].to_string();
            (range.clone(), InlineToken::new(text.clone(), text))
        });
        let content = kept.chain(new).try_fold(
            InputContent::new(text.clone()),
            |content, (range, token)| content.with_token(range, token),
        );
        if let Ok(content) = content {
            // Refused while the cursor is between the emote and a code, and
            // while a character is being composed: the next change tries again.
            input.update(cx, |input, cx| {
                let _ = input.set_tokens(content, cx);
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{chars_left, single_line};

    #[test]
    fn line_breaks_become_single_spaces() {
        assert_eq!(single_line("one\ntwo\r\n\r\nthree\n"), "one two three");
        assert_eq!(single_line("\r\n"), "");
        assert_eq!(single_line(" as  is "), " as  is ");
    }

    #[test]
    fn counts_the_characters_that_are_sent() {
        assert_eq!(chars_left(""), Some(500));
        assert_eq!(chars_left(" hi \n"), Some(498));
        assert_eq!(chars_left(&"é".repeat(501)), Some(-1));
        assert_eq!(chars_left("/me waves"), Some(495));
        assert_eq!(chars_left("/ban bob"), None);
        crate::emotes::emoji::ensure_test_catalogue();
        assert_eq!(chars_left(":point_right:"), Some(499));
    }
}
