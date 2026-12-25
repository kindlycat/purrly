//! What the message box does: sending, chat commands, replies, mentions and
//! image uploads.

use gpui_kit::component::input::TextareaState;
use gpui_kit::*;

use super::App;
use super::moderation::user_id_of;
use crate::chat::{ChatTab, ReplyTarget};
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

/// Sends `text` as a chat message in `tab`, as a reply when a reply target is
/// set. Twitch echoes the message back over IRC (with its real id and tags),
/// which is what adds it to the transcript. Returns `false` when nothing was
/// sent: the connection is down, or the message being replied to was deleted
/// (the reply banner says so).
fn send_to_chat(text: &str, tab: &Entity<ChatTab>, cx: &mut gpui_kit::App) -> bool {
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
                // Changing the message box needs its window, which can only be
                // updated once this update of the app has finished. The
                // settings and image viewer windows are left alone.
                let weak = cx.weak_entity();
                let handle = self.window.handle;
                cx.defer(move |cx| {
                    let _ = handle.update(cx, |_, window, cx| {
                        let Some(app) = weak.upgrade() else {
                            return;
                        };
                        app.update(cx, |this, cx| {
                            this.append_to_message(&link, window, cx);
                            this.focus_message_input(window, cx);
                            this.changed(cx);
                        });
                    });
                });
            }
            Err(e) => {
                self.uploads.error = Some(e);
                self.changed(cx);
            }
        }
    }

    /// Adds `text` to the end of the message, after a space. The rest of the
    /// message keeps its emotes, and the cursor stays in a word being typed.
    pub(super) fn append_to_message(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
        let text = self.message_input.read(cx).value().to_string();
        if text.trim().is_empty() {
            return;
        }
        // A message that could not be sent stays in the box.
        if self.send_text(&text, cx) {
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
        // A `/command` is handled here (Twitch's IRC server no longer
        // accepts chat commands over PRIVMSG: it answers "Unrecognized
        // command"). Moderation commands go through the Helix API; `/me` is
        // still sent as a chat message.
        if let Some(command) = crate::command::parse_command(trimmed) {
            return self.run_chat_command(command, tab, cx);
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

    /// Runs a `/command` typed in the message box. Moderation commands go
    /// through the Helix API; `/me` is sent as an ordinary message; an unknown
    /// or incomplete command is reported in the status bar. Returns whether it
    /// was run.
    fn run_chat_command(
        &mut self,
        command: crate::command::ChatCommand,
        tab: Entity<ChatTab>,
        cx: &mut Context<Self>,
    ) -> bool {
        use crate::command::ChatCommand;
        let run = match command {
            ChatCommand::Unknown(name) => {
                self.command_error = Some(format!("Unrecognized command: {name}"));
                false
            }
            ChatCommand::Usage(usage) => {
                self.command_error = Some(format!("Usage: {usage}"));
                false
            }
            // Twitch turns `/me` into a CTCP ACTION and echoes it back.
            ChatCommand::Me(text) => return send_to_chat(&format!("/me {text}"), &tab, cx),
            ChatCommand::Pasta { query } => {
                self.open_pasta_popup(query, cx);
                true
            }
            ChatCommand::PastaAdd => {
                cx.open_url("https://ext.rte.net.ru/pasta/add");
                true
            }
            ChatCommand::Delete { msg_id } => {
                let helix = self.helix_or_notice("delete messages", &tab, cx);
                let signed_in = helix.is_some();
                if let Some(helix) = helix {
                    let failure = "Failed to delete message".to_string();
                    self.moderate(helix, &tab, failure, cx, async move |helix, channel, me| {
                        helix.delete_chat_message(channel, me, &msg_id).await
                    });
                }
                signed_in
            }
            ChatCommand::Ban { user, reason } => self.run_ban_command(&tab, user, None, reason, cx),
            ChatCommand::Timeout {
                user,
                duration_secs,
                reason,
            } => {
                let secs = duration_secs.unwrap_or(600);
                self.run_ban_command(&tab, user, Some(secs), reason, cx)
            }
            ChatCommand::Unban { user } => {
                let helix = self.helix_or_notice("unban users", &tab, cx);
                let signed_in = helix.is_some();
                if let Some(helix) = helix {
                    let failure = format!("Failed to unban {user}");
                    self.moderate(helix, &tab, failure, cx, async move |helix, channel, me| {
                        let target = user_id_of(helix, &user).await?;
                        helix.unban_chat_user(channel, me, &target).await
                    });
                }
                signed_in
            }
        };
        self.changed(cx);
        run
    }

    /// Runs `/ban` (duration `None`) or `/timeout` (`Some(secs)`) for `user`
    /// through the Helix bans API, reporting failures in the tab. Returns
    /// `false` when nobody is signed in.
    pub(super) fn run_ban_command(
        &mut self,
        tab: &Entity<ChatTab>,
        user: String,
        duration_secs: Option<u64>,
        reason: Option<String>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(helix) = self.helix_or_notice("moderate", tab, cx) else {
            return false;
        };
        let failure = format!("Failed to moderate {user}");
        self.moderate(helix, tab, failure, cx, async move |helix, channel, me| {
            let target = user_id_of(helix, &user).await?;
            helix
                .ban_chat_user(channel, me, &target, duration_secs, reason.as_deref())
                .await
        });
        true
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
                display_name: l.display_name.clone(),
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
        if name.is_empty() {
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
            for (range, word) in
                crate::ui::autocomplete::emote_words(&text, &|w| registry.contains(w))
            {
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
    }
}
