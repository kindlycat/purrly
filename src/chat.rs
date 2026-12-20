//! A single chat channel tab: IRC connection, message log, emote/badge data.

use std::sync::Arc;

use gpui_kit::component::message_scroller::MessageScrollerState;
use gpui_kit::http_client::HttpClient;
use gpui_kit::*;

use crate::irc::{ChatMessage, IrcClient, IrcEvent, ReplyInfo};
use crate::oauth::Tokens;
use crate::twitch::{EmoteRegistry, Helix};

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
    },
}

/// Maximum number of chat lines kept per tab (older lines are dropped):
/// the configured scrollback length.
fn max_lines() -> usize {
    crate::config::settings().scrollback_lines.max(1)
}

/// While set, the transcript does not auto-scroll to new messages (the
/// scroller update is held back and applied when the modifier is released):
/// set while Option or Cmd is held.
static AUTOSCROLL_SUPPRESSED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Sets whether auto-scrolling to new messages is suppressed; returns the
/// previous value.
pub fn set_autoscroll_suppressed(suppressed: bool) -> bool {
    AUTOSCROLL_SUPPRESSED.swap(suppressed, std::sync::atomic::Ordering::Relaxed)
}

fn autoscroll_suppressed() -> bool {
    AUTOSCROLL_SUPPRESSED.load(std::sync::atomic::Ordering::Relaxed)
}

/// Whether the app is polling for the modifier to be released while
/// auto-scrolling is suppressed.
static AUTOSCROLL_POLL_ACTIVE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

pub fn set_autoscroll_poll_active(active: bool) {
    AUTOSCROLL_POLL_ACTIVE.store(active, std::sync::atomic::Ordering::Relaxed);
}

pub fn autoscroll_poll_active() -> bool {
    AUTOSCROLL_POLL_ACTIVE.load(std::sync::atomic::Ordering::Relaxed)
}

/// Events a chat tab emits to the app.
#[derive(Debug, Clone)]
pub enum ChatTabEvent {
    /// A new message mentioned the signed-in user.
    Mention,
    /// The channel's Twitch user id (broadcaster id) became known after the
    /// channel was looked up.
    ChannelLoaded,
    /// Our moderator/broadcaster status in this channel became known (from
    /// USERSTATE or our own echoed message): AutoMod can be subscribed to.
    RoleKnown,
    /// Twitch rejected the IRC login (`Login authentication failed`): the
    /// access token is expired or revoked and must be refreshed or the user
    /// signed in again.
    AuthFailed,
}

impl EventEmitter<ChatTabEvent> for ChatTab {}

/// The replied-to message shown above a reply, and the thread it belongs to.
#[derive(Debug, Clone)]
pub struct ReplyRef {
    /// Id of the thread root (the parent itself when replying to the root).
    pub thread_id: String,
    pub display_name: String,
    /// Plain text of the replied-to message.
    pub body: String,
}

/// A message the user is composing a reply to.
#[derive(Debug, Clone)]
pub struct ReplyTarget {
    /// Id of the message being replied to.
    pub id: String,
    pub display_name: String,
    /// Plain text of the message.
    pub body: String,
}

#[derive(Debug, Clone)]
pub struct Line {
    /// Twitch message id (used to de-duplicate recent messages).
    pub id: String,
    /// Sent time in unix milliseconds, 0 when unknown.
    pub ts: u64,
    pub display_name: String,
    /// Sender's login (lowercase), used for moderation commands.
    pub login: String,
    /// Sender's Twitch user id, used for moderation.
    pub user_id: String,
    pub color: Option<String>,
    pub badges: Vec<String>,
    pub fragments: Vec<Fragment>,
    /// Whether the message mentions the signed-in user (their login appears
    /// as a word in the text, case-insensitively).
    pub mentions_me: bool,
    /// Whether the message was sent by the signed-in user.
    pub own: bool,
    /// Set when this message is a reply to another message.
    pub reply: Option<ReplyRef>,
    /// Plain text of the message (used when replying to it).
    pub text: String,
    /// The sender's first message in this channel.
    pub first_msg: bool,
    /// The message was deleted or its sender was banned/timed out; shown
    /// dimmed.
    pub deleted: bool,
    /// A system notice (moderation action: message deleted, user banned,
    /// timed out) rather than a chat message.
    pub system: bool,
    /// An `/me` action message (rendered without the colon, in the sender's
    /// colour).
    pub action: bool,
    /// A `/announce` message, with its colour (`PRIMARY` when none): shown
    /// highlighted.
    pub announcement: Option<String>,
    /// Set when the line is a message held by AutoMod for review (shown with
    /// Allow/Deny buttons).
    pub automod: Option<AutoModInfo>,
    /// The original message, so the line can be re-rendered when the emote
    /// and badge registry finishes loading.
    source: ChatMessage,
}

/// The review state of a message held by AutoMod.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoModStatus {
    /// Waiting for a moderator to allow or deny it.
    Pending,
    Allowed,
    Denied,
}

/// Details of a message held by AutoMod, kept on its chat line.
#[derive(Debug, Clone)]
pub struct AutoModInfo {
    /// Twitch message id (used to allow/deny it).
    pub msg_id: String,
    /// Why it was held: `automod`, `blocked_term`, `blocked_link`, `unknown`.
    pub reason: String,
    /// The blocked terms (or links) in the message, highlighted when shown.
    pub blocked: Vec<String>,
    pub status: AutoModStatus,
}

pub struct ChatTab {
    pub login: String,
    pub broadcaster_id: Option<String>,
    pub status: String,
    pub lines: Vec<Line>,
    /// Display names seen in this channel's messages, most recent first.
    pub nicknames: Vec<String>,
    /// Chat colours of users seen in this channel (and our own), keyed by
    /// lowercase login or display name.
    pub user_colors: std::collections::HashMap<String, String>,
    pub registry: EmoteRegistry,
    /// The third-party emote sets last loaded for this tab (cached on first
    /// `start`), so a reconnect does not wait for the disk cache again and
    /// keeps the channel-scoped sets once the broadcaster id is known.
    cached_third_party: ThirdPartySets,
    /// Message ids of announcements EventSub already rendered, so the IRC
    /// PRIVMSG for the same message is skipped (and vice versa).
    announcement_ids: std::collections::HashSet<String>,
    /// The signed-in user's login (lowercase), used to detect mentions.
    me: Option<String>,
    /// Our own chat colour and badges, as Twitch reports them (USERSTATE /
    /// GLOBALUSERSTATE), used for messages we send ourselves.
    my_color: Option<String>,
    my_badges: Vec<(String, String)>,
    /// Our channel role became known (USERSTATE badges or an own message).
    role_known: bool,
    irc: Option<IrcClient>,
    /// Task forwarding live 7TV emote-set updates into the tab.
    seventv_task: Option<gpui_kit::Task<()>>,
    /// Task applying background emote/badge cache refreshes to the tab.
    refresh_task: Option<gpui_kit::Task<()>>,
    /// A recent-messages fetch is in flight for the current connection.
    recent_loading: bool,
    /// The message the next sent message replies to, if any.
    pub reply_target: Option<ReplyTarget>,
    /// The scroller was not updated because auto-scrolling was suppressed;
    /// `flush_scroller` catches it up.
    scroller_stale: bool,
    /// Whether the list was following its tail when the suppression began
    /// (then the flush resumes following; otherwise the reading position is
    /// kept).
    stale_was_following: bool,
    /// A new message mentioning the signed-in user arrived; cleared when the
    /// tab becomes active (drives the dot on the tab).
    pub unread_mentions: bool,
    /// The channel is live (stream.online /`/streams`): drives the live dot
    /// badge in the tab's top-right corner.
    pub live: bool,
    pub scroller: Entity<MessageScrollerState>,
    /// Bumped whenever `lines` or `user_colors` change, so views can cache
    /// their per-frame snapshots of them.
    pub version: u64,
}

impl ChatTab {
    pub fn new(login: String, cx: &mut Context<Self>) -> Self {
        // Top alignment: a short transcript starts at the top of the view;
        // tail-following still scrolls to the newest message once it overflows.
        let scroller = cx.new(|cx| MessageScrollerState::new(0, cx));
        Self {
            login,
            broadcaster_id: None,
            status: "connecting…".into(),
            lines: Vec::new(),
            nicknames: Vec::new(),
            user_colors: std::collections::HashMap::new(),
            registry: EmoteRegistry::default(),
            cached_third_party: Default::default(),
            announcement_ids: std::collections::HashSet::new(),
            me: None,
            my_color: None,
            my_badges: Vec::new(),
            role_known: false,
            irc: None,
            seventv_task: None,
            refresh_task: None,
            recent_loading: false,
            reply_target: None,
            scroller_stale: false,
            stale_was_following: false,
            unread_mentions: false,
            live: false,
            version: 0,
            scroller,
        }
    }

    pub fn send(&self, text: &str) {
        if let Some(irc) = &self.irc {
            irc.send(text.to_string());
        }
    }

    /// Whether the signed-in user may moderate this channel: they carry a
    /// moderator, broadcaster or lead moderator badge.
    pub fn can_moderate(&self) -> bool {
        self.my_badges
            .iter()
            .any(|(set, _)| matches!(set.as_str(), "moderator" | "broadcaster" | "lead_moderator"))
    }

    /// Whether our channel role (moderator / broadcaster or not) is known:
    /// our badges arrived via USERSTATE, or a message of ours (sent from
    /// anywhere, including another device) came back with its badges.
    pub fn role_known(&self) -> bool {
        self.role_known
    }

    /// Marks the channel live or offline (drives the tab's live dot).
    pub fn set_live(&mut self, live: bool, cx: &mut Context<Self>) {
        if self.live != live {
            self.live = live;
            cx.notify();
        }
    }

    /// Sends `text` as a reply to the message with id `reply_to`.
    pub fn send_reply(&self, text: &str, reply_to: &str) {
        if let Some(irc) = &self.irc {
            irc.send_reply(text.to_string(), reply_to.to_string());
        }
    }

    /// Remembers the chat colour a message's sender chose, so mentions of
    /// the user can be coloured with it.
    /// Remembers a user's chat colour (from an announcement) for mentions.
    fn record_badges_and_color(&mut self, login: &str, display_name: &str, color: Option<&str>) {
        let Some(color) = color.filter(|c| !c.is_empty()) else {
            return;
        };
        for name in [login, display_name] {
            if !name.is_empty() {
                self.user_colors
                    .insert(name.to_lowercase(), color.to_string());
            }
        }
    }

    fn record_user_color(&mut self, msg: &ChatMessage) {
        let Some(color) = msg.color.as_deref().filter(|c| !c.is_empty()) else {
            return;
        };
        for name in [&msg.login, &msg.display_name] {
            if !name.is_empty() {
                self.user_colors
                    .insert(name.to_lowercase(), color.to_string());
            }
        }
    }

    /// Builds a display line for a message, with own/mention flags set.
    fn build_line(&mut self, msg: &ChatMessage) -> Line {
        let mut line = to_line(msg, &self.registry);
        // Our own messages are the ones Twitch echoed back for our account
        // (messages sent from this app or from another device).
        line.own = self
            .me
            .as_deref()
            .is_some_and(|me| msg.login.eq_ignore_ascii_case(me));
        line.mentions_me =
            !line.own && self.me.as_deref().is_some_and(|me| mentions(&msg.text, me));
        line
    }

    /// Installs the loaded emote/badge registry and re-renders every line
    /// with it (messages that arrived before it loaded only had plain text).
    pub fn set_registry(&mut self, registry: EmoteRegistry, cx: &mut Context<Self>) {
        self.registry = registry;
        self.rerender_lines(cx);
    }

    /// Re-renders every line after the registry changed.
    fn rerender_lines(&mut self, cx: &mut Context<Self>) {
        for line in &mut self.lines {
            let rendered = to_line(&line.source, &self.registry);
            line.badges = rendered.badges;
            line.fragments = rendered.fragments;
        }
        self.version = self.version.wrapping_add(1);
        cx.notify();
    }

    /// Merges the cached third-party emote and badge sets into the registry
    /// and re-renders (used when a background refresh updates them).
    fn refresh_cached_sets(&mut self, broadcaster_id: Option<&str>, cx: &mut Context<Self>) {
        let sets = cached_third_party(broadcaster_id);
        insert_sets(&mut self.registry, &sets);
        self.cached_third_party = sets;
        insert_cached_badges(&mut self.registry, broadcaster_id);
        self.rerender_lines(cx);
    }

    /// Applies a live 7TV emote-set update: adds, removes or renames the
    /// emotes in the registry and in the set's on-disk cache (`cache_file`,
    /// when known), and re-renders the transcript.
    pub fn apply_seventv_update(
        &mut self,
        update: &crate::seventv::SetUpdate,
        cache_file: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        use crate::seventv::SetChange;
        let mut notices = Vec::new();
        for change in &update.changes {
            match change {
                SetChange::Added(emote) => {
                    self.registry.upsert_third_party(emote.clone());
                    if let Some(file) = cache_file {
                        crate::emotes::update_cached_set(file, |emotes| {
                            if !emotes.iter().any(|e| e.id == emote.id) {
                                emotes.push(emote.clone());
                            }
                        });
                    }
                    notices.push(format!("Emote \"{}\" added", emote.name));
                }
                SetChange::Removed { id, name } => {
                    self.registry.remove_third_party_emote(id, name);
                    if let Some(file) = cache_file {
                        crate::emotes::update_cached_set(file, |emotes| {
                            emotes.retain(|e| e.id != *id);
                        });
                    }
                    notices.push(format!("Emote \"{name}\" removed"));
                }
                SetChange::Updated {
                    id,
                    old_name,
                    emote,
                } => {
                    self.registry.remove_third_party_emote(id, old_name);
                    self.registry.upsert_third_party(emote.clone());
                    if let Some(file) = cache_file {
                        crate::emotes::update_cached_set(file, |emotes| {
                            if let Some(slot) = emotes.iter_mut().find(|e| e.id == *id) {
                                *slot = emote.clone();
                            } else {
                                emotes.push(emote.clone());
                            }
                        });
                    }
                    notices.push(format!(
                        "Emote \"{old_name}\" renamed to \"{}\"",
                        emote.name
                    ));
                }
            }
        }
        for line in &mut self.lines {
            let rendered = to_line(&line.source, &self.registry);
            line.badges = rendered.badges;
            line.fragments = rendered.fragments;
        }
        self.version = self.version.wrapping_add(1);
        for notice in notices {
            self.push_system(notice, now_millis(), cx);
        }
        cx.notify();
    }

    /// Merges messages fetched from the recent-messages API into the
    /// transcript: messages already shown are skipped, new ones are inserted
    /// in timestamp order. Lines are parsed with the same parser as live
    /// IRC, so `CLEARCHAT`/`CLEARMSG` in the recent history dim messages
    /// and add the same notices.
    pub fn merge_recent(&mut self, raw_lines: &[String], cx: &mut Context<Self>) {
        let existing: std::collections::HashSet<String> = self
            .lines
            .iter()
            .map(|l| l.id.clone())
            .filter(|id| !id.is_empty())
            .collect();
        // Insert a line in timestamp order (after the last line not newer).
        let insert_at = |lines: &mut Vec<Line>, line: Line| {
            let pos = lines
                .iter()
                .rposition(|l| l.ts == 0 || l.ts <= line.ts)
                .map(|i| i + 1)
                .unwrap_or(0);
            lines.insert(pos, line);
        };
        let mut added = 0usize;
        let mut merged_ids = existing;
        for raw in raw_lines {
            match crate::irc::handle_line(raw) {
                Some(IrcEvent::Message(msg)) => {
                    if !msg.id.is_empty()
                        && (merged_ids.contains(&msg.id) || self.announcement_ids.contains(&msg.id))
                    {
                        continue;
                    }
                    if !msg.id.is_empty() {
                        merged_ids.insert(msg.id.clone());
                    }
                    self.record_user_color(&msg);
                    if !msg.display_name.is_empty() && !self.nicknames.contains(&msg.display_name) {
                        self.nicknames.insert(0, msg.display_name.clone());
                        self.nicknames.truncate(500);
                    }
                    let line = self.build_line(&msg);
                    insert_at(&mut self.lines, line);
                    added += 1;
                }
                Some(IrcEvent::Announcement(a)) => {
                    if self.announcement_seen(&a.id) {
                        continue;
                    }
                    if !a.id.is_empty() {
                        self.announcement_ids.insert(a.id.clone());
                        merged_ids.insert(a.id.clone());
                    }
                    if !a.display_name.is_empty() && !self.nicknames.contains(&a.display_name) {
                        self.nicknames.insert(0, a.display_name.clone());
                        self.nicknames.truncate(500);
                    }
                    let mut msg = Self::announcement_message(
                        &a.id,
                        a.ts,
                        &a.login,
                        &a.display_name,
                        a.color.clone(),
                        a.badges.clone(),
                    );
                    msg.text = a.text.clone();
                    msg.emotes = a.emotes.clone();
                    let line = self.announcement_line(&msg, &a.announcement_color);
                    insert_at(&mut self.lines, line);
                    added += 1;
                }
                Some(IrcEvent::ClearMsg { msg_id, ts }) => {
                    if let Some(line) = self.lines.iter_mut().find(|l| l.id == msg_id) {
                        line.deleted = true;
                    }
                    if let Some(text) = deleted_notice(&self.lines, &msg_id) {
                        let line = self.system_line(text, ts);
                        insert_at(&mut self.lines, line);
                        added += 1;
                    }
                }
                Some(IrcEvent::ClearChat {
                    login,
                    user_id,
                    duration,
                    ts,
                }) => {
                    let mut display_name = None;
                    for line in &mut self.lines {
                        let same_user = (!user_id.is_empty() && line.user_id == user_id)
                            || (user_id.is_empty() && line.login.eq_ignore_ascii_case(&login));
                        if same_user {
                            if display_name.is_none() && !line.display_name.is_empty() {
                                display_name = Some(line.display_name.clone());
                            }
                            line.deleted = true;
                        }
                    }
                    let name = display_name.as_deref().unwrap_or(&login);
                    let text = moderation_notice(name, duration);
                    let line = self.system_line(text, ts);
                    insert_at(&mut self.lines, line);
                    added += 1;
                }
                _ => {}
            }
        }
        if added == 0 {
            return;
        }
        self.version = self.version.wrapping_add(1);
        if self.lines.len() > max_lines() {
            let removed = self.lines.len() - max_lines();
            self.lines.drain(..removed);
        }
        self.sync_scroller(cx);
        cx.notify();
    }

    /// Marks the scroller as needing to catch up once the modifier is
    /// released, remembering whether it was following the tail.
    fn mark_scroller_stale(&mut self, cx: &Context<Self>) {
        if !self.scroller_stale {
            self.scroller_stale = true;
            self.stale_was_following = self.scroller.read(cx).is_following_tail();
        }
    }

    /// Brings the scroller's row count in line with `lines` (or marks it
    /// stale when auto-scrolling is suppressed).
    fn sync_scroller(&mut self, cx: &mut Context<Self>) {
        if autoscroll_suppressed() {
            self.mark_scroller_stale(cx);
            return;
        }
        self.scroller_stale = false;
        let count = self.lines.len();
        let scroller = self.scroller.clone();
        scroller.update(cx, |scroller, cx| scroller.reset(count, cx));
    }

    /// Drops the cached row elements so every message re-renders (e.g. after
    /// a theme change), without moving the scroll position.
    pub fn remeasure_rows(&mut self, cx: &mut Context<Self>) {
        self.scroller
            .update(cx, |scroller, cx| scroller.remeasure(cx));
    }

    /// Whether the scroller update is being held back (auto-scroll
    /// suppressed).
    pub fn scroller_stale(&self) -> bool {
        self.scroller_stale
    }

    /// Applies a scroller update held back while auto-scrolling was
    /// suppressed: a list that was following the tail jumps to the latest
    /// message, one that the user had scrolled up keeps its position.
    pub fn flush_scroller(&mut self, cx: &mut Context<Self>) {
        if !self.scroller_stale {
            return;
        }
        self.scroller_stale = false;
        let count = self.lines.len();
        let scroller = self.scroller.clone();
        if self.stale_was_following {
            scroller.update(cx, |scroller, cx| scroller.reset(count, cx));
        } else {
            let old = scroller.read(cx).item_count();
            scroller.update(cx, |scroller, cx| {
                let _ = scroller.splice(0..old, count, cx);
            });
        }
    }

    /// Appends a chat line and updates the virtual list accordingly.
    fn push_message(&mut self, msg: &ChatMessage, cx: &mut Context<Self>) {
        self.record_user_color(msg);
        let line = self.build_line(msg);
        if line.mentions_me {
            self.unread_mentions = true;
            cx.emit(ChatTabEvent::Mention);
        }
        if line.own && !self.role_known {
            self.role_known = true;
            cx.emit(ChatTabEvent::RoleKnown);
        }
        self.lines.push(line);
        self.version = self.version.wrapping_add(1);
        let mut removed = 0;
        if self.lines.len() > max_lines() {
            removed = self.lines.len() - max_lines();
            self.lines.drain(..removed);
        }
        if autoscroll_suppressed() {
            self.mark_scroller_stale(cx);
        } else if self.scroller_stale {
            // Suppression ended without a flush (defensive): catch up now.
            self.flush_scroller(cx);
        } else {
            let scroller = self.scroller.clone();
            scroller.update(cx, |scroller, cx| {
                if removed > 0 {
                    scroller.splice(0..removed, 0, cx);
                }
                scroller.append(1, cx);
            });
        }
        cx.notify();
    }

    /// Builds a highlighted announcement line from an IRC `USERNOTICE`
    /// (`msg-id=announcement`) or EventSub `channel.chat.notification`.
    fn announcement_line(&mut self, msg: &ChatMessage, announcement_color: &str) -> Line {
        let mut line = self.build_line(msg);
        line.announcement = Some(announcement_color.to_string());
        line
    }

    /// The `ChatMessage` for an announcement, before it is turned into a line.
    fn announcement_message(
        id: &str,
        ts: u64,
        login: &str,
        display_name: &str,
        color: Option<String>,
        badges: Vec<(String, String)>,
    ) -> ChatMessage {
        ChatMessage {
            id: id.to_string(),
            ts,
            login: login.to_string(),
            user_id: String::new(),
            display_name: display_name.to_string(),
            color,
            text: String::new(),
            badges,
            emotes: Vec::new(),
            reply: None,
            first_msg: false,
            action: false,
        }
    }

    /// Whether this announcement id was already shown (EventSub +
    /// recent-messages/history both carry the same message id).
    fn announcement_seen(&self, id: &str) -> bool {
        !id.is_empty()
            && (self.announcement_ids.contains(id) || self.lines.iter().any(|l| l.id == id))
    }

    /// Renders an announcement delivered by EventSub
    /// (`channel.chat.notification`): a highlighted line with the
    /// announcement's text and colour. The IRC copy of the same message (if
    /// it arrives) is skipped, and a duplicate event is ignored.
    pub fn push_announcement(
        &mut self,
        ann: &crate::eventsub::ChatAnnouncement,
        cx: &mut Context<Self>,
    ) {
        if self.announcement_seen(&ann.message_id) {
            return;
        }
        if !ann.message_id.is_empty() {
            self.announcement_ids.insert(ann.message_id.clone());
        }
        let color = self
            .user_colors
            .get(&ann.user_login.to_lowercase())
            .cloned();
        let mut msg = Self::announcement_message(
            &ann.message_id,
            ann.ts,
            &ann.user_login,
            &ann.user_name,
            color,
            Vec::new(),
        );
        msg.text = ann.text.clone();
        let line = self.announcement_line(&msg, &ann.color);
        self.push_line(line, cx);
    }

    /// Appends a built line, trimming the history and updating the scroller.
    fn push_line(&mut self, line: Line, cx: &mut Context<Self>) {
        self.lines.push(line);
        self.version = self.version.wrapping_add(1);
        let mut removed = 0;
        if self.lines.len() > max_lines() {
            removed = self.lines.len() - max_lines();
            self.lines.drain(..removed);
        }
        if autoscroll_suppressed() {
            self.mark_scroller_stale(cx);
        } else if self.scroller_stale {
            self.flush_scroller(cx);
        } else {
            let scroller = self.scroller.clone();
            scroller.update(cx, |scroller, cx| {
                if removed > 0 {
                    scroller.splice(0..removed, 0, cx);
                }
                scroller.append(1, cx);
            });
        }
        cx.notify();
    }

    /// Marks the message with `msg_id` as deleted (dimmed) and adds a
    /// system notice line (unless it was not in the loaded lines).
    pub fn mark_deleted(&mut self, msg_id: &str, cx: &mut Context<Self>) {
        let mut changed = false;
        for line in &mut self.lines {
            if line.id == msg_id && !line.deleted {
                line.deleted = true;
                changed = true;
            }
        }
        let Some(notice) = deleted_notice(&self.lines, msg_id) else {
            return;
        };
        if changed {
            self.version = self.version.wrapping_add(1);
        }
        self.push_system(notice, now_millis(), cx);
    }

    /// Marks every message from the banned/timed-out user (by id, or login
    /// when the id is unknown) as deleted (dimmed) and adds a system notice
    /// line.
    pub fn mark_user_deleted(
        &mut self,
        login: &str,
        user_id: &str,
        duration_secs: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        let mut changed = false;
        let mut name = login.to_string();
        for line in &mut self.lines {
            let same_user = (!user_id.is_empty() && line.user_id == user_id)
                || (user_id.is_empty() && line.login.eq_ignore_ascii_case(login));
            if !same_user {
                continue;
            }
            if !line.display_name.is_empty() {
                name = line.display_name.clone();
            }
            if !line.deleted {
                line.deleted = true;
                changed = true;
            }
        }
        if changed {
            self.version = self.version.wrapping_add(1);
        }
        let notice = moderation_notice(&name, duration_secs);
        self.push_system(notice, now_millis(), cx);
    }

    /// Appends a system notice line (e.g. the result of a chat command).
    pub fn add_notice(&mut self, text: String, cx: &mut Context<Self>) {
        self.push_system(text, now_millis(), cx);
    }

    /// Appends a system notice line (moderation action) with timestamp `ts`.
    fn push_system(&mut self, text: String, ts: u64, cx: &mut Context<Self>) {
        let line = self.system_line(text, ts);
        self.lines.push(line);
        self.version = self.version.wrapping_add(1);
        let mut removed = 0;
        if self.lines.len() > max_lines() {
            removed = self.lines.len() - max_lines();
            self.lines.drain(..removed);
        }
        if autoscroll_suppressed() {
            self.mark_scroller_stale(cx);
        } else if self.scroller_stale {
            self.flush_scroller(cx);
        } else {
            let scroller = self.scroller.clone();
            scroller.update(cx, |scroller, cx| {
                if removed > 0 {
                    scroller.splice(0..removed, 0, cx);
                }
                scroller.append(1, cx);
            });
        }
        cx.notify();
    }

    /// Adds a line for a message AutoMod held for review: shown in chat with
    /// Allow/Deny buttons. A repeated hold for the same message is ignored.
    pub fn push_automod(&mut self, hold: &crate::eventsub::AutoModHold, cx: &mut Context<Self>) {
        if self.lines.iter().any(|l| {
            l.automod
                .as_ref()
                .is_some_and(|a| a.msg_id == hold.message_id)
        }) {
            return;
        }
        let msg = ChatMessage {
            id: hold.message_id.clone(),
            ts: now_millis(),
            login: hold.user_login.clone(),
            user_id: hold.user_id.clone(),
            display_name: hold.user_name.clone(),
            color: self
                .user_colors
                .get(&hold.user_login.to_lowercase())
                .cloned(),
            text: hold.text.clone(),
            badges: Vec::new(),
            emotes: Vec::new(),
            reply: None,
            first_msg: false,
            action: false,
        };
        let mut line = to_line(&msg, &self.registry);
        line.color = msg.color.clone();
        line.automod = Some(AutoModInfo {
            msg_id: hold.message_id.clone(),
            reason: hold.reason.clone(),
            blocked: hold.blocked_terms.clone(),
            status: AutoModStatus::Pending,
        });
        self.lines.push(line);
        self.version = self.version.wrapping_add(1);
        let mut removed = 0;
        if self.lines.len() > max_lines() {
            removed = self.lines.len() - max_lines();
            self.lines.drain(..removed);
        }
        if autoscroll_suppressed() {
            self.mark_scroller_stale(cx);
        } else if self.scroller_stale {
            self.flush_scroller(cx);
        } else {
            let scroller = self.scroller.clone();
            scroller.update(cx, |scroller, cx| {
                if removed > 0 {
                    scroller.splice(0..removed, 0, cx);
                }
                scroller.append(1, cx);
            });
        }
        cx.notify();
    }

    /// Updates the review state of a held AutoMod message (allowed/denied).
    pub fn set_automod_status(
        &mut self,
        msg_id: &str,
        status: AutoModStatus,
        cx: &mut Context<Self>,
    ) {
        let mut changed = false;
        for line in &mut self.lines {
            if let Some(a) = &mut line.automod
                && a.msg_id == msg_id
                && a.status != status
            {
                a.status = status;
                changed = true;
            }
        }
        if changed {
            self.version = self.version.wrapping_add(1);
            cx.notify();
        }
    }

    /// Whether this channel has a line with a message held by AutoMod.
    pub fn has_automod(&self, msg_id: &str) -> bool {
        self.lines
            .iter()
            .any(|l| l.automod.as_ref().is_some_and(|a| a.msg_id == msg_id))
    }

    /// Builds a system notice line with timestamp `ts`.
    fn system_line(&self, text: String, ts: u64) -> Line {
        let msg = ChatMessage {
            id: String::new(),
            ts,
            login: String::new(),
            user_id: String::new(),
            display_name: String::new(),
            color: None,
            text: text.clone(),
            badges: Vec::new(),
            emotes: Vec::new(),
            reply: None,
            first_msg: false,
            action: false,
        };
        let mut line = to_line(&msg, &self.registry);
        line.text = text;
        line.system = true;
        line
    }

    /// The messages of the reply thread rooted at `thread_id`: the root
    /// message (when among the loaded lines) followed by its replies.
    pub fn thread_lines(&self, thread_id: &str) -> Vec<Line> {
        let root = self.lines.iter().find(|l| l.id == thread_id);
        let replies = self.lines.iter().filter(|l| {
            l.id != thread_id && l.reply.as_ref().is_some_and(|r| r.thread_id == thread_id)
        });
        root.into_iter().chain(replies).cloned().collect()
    }

    pub fn close(&mut self) {
        self.recent_loading = false;
        self.seventv_task = None;
        if let Some(irc) = &self.irc {
            irc.close();
        }
        self.irc = None;
    }
}

/// Splits a plain text span into fragments, turning whitespace-delimited
/// words that name a known emote (7TV and Twitch) into emote fragments.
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
                    url: emote.images.url_2x.clone(),
                    width,
                    height,
                    zero_width,
                });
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
/// returning its byte range: trailing punctuation is not part of the URL.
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
                while end > start {
                    let c = token[..end].chars().last().unwrap();
                    if matches!(
                        c,
                        ',' | '.' | '!' | '?' | ';' | ':' | ')' | ']' | '}' | '\'' | '"' | '>'
                    ) {
                        end -= c.len_utf8();
                    } else {
                        break;
                    }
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
fn strip_reply_mention<'a>(text: &'a str, reply: Option<&ReplyInfo>) -> &'a str {
    let Some(reply) = reply else { return text };
    if reply.parent_display_name.is_empty() {
        return text;
    }
    let Some(rest) = text.strip_prefix('@') else {
        return text;
    };
    if rest.len() <= reply.parent_display_name.len()
        || !rest[..reply.parent_display_name.len()].eq_ignore_ascii_case(&reply.parent_display_name)
    {
        return text;
    }
    let after = &rest[reply.parent_display_name.len()..];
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
        let (name, url) = match registry.by_id.get(&id) {
            Some(emote) => (emote.name.clone(), emote.images.url_2x.clone()),
            None => (
                text.clone(),
                format!("https://static-cdn.jtvnw.net/emoticons/v2/{id}/default/dark/2.0"),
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

/// Parse a hex color like "#FF0000" into Hsla; fall back to a default.
/// Local wall-clock time of a unix-millisecond timestamp as `HH:MM` (empty
/// string when the timestamp is unknown).
pub fn format_time(ts_ms: u64) -> String {
    if ts_ms == 0 {
        return String::new();
    }
    let secs = (ts_ms / 1000) as libc::time_t;
    // SAFETY: localtime_r fills the tm we pass; it does not touch globals.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe {
        libc::localtime_r(&secs, &mut tm);
    }
    format!("{:02}:{:02}", tm.tm_hour, tm.tm_min)
}

pub fn parse_color(c: &str) -> Option<Hsla> {
    let hex = c.trim_start_matches('#');
    if hex.len() != 6 {
        return None;
    }
    let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some(Hsla::from(gpui::rgb(
        (r as u32) << 16 | (g as u32) << 8 | b as u32,
    )))
}

pub fn to_line(msg: &ChatMessage, registry: &EmoteRegistry) -> Line {
    let badges = msg
        .badges
        .iter()
        .filter_map(|(set, ver)| registry.badge_url(set, ver).map(String::from))
        .collect();
    Line {
        id: msg.id.clone(),
        ts: msg.ts,
        display_name: msg.display_name.clone(),
        login: msg.login.clone(),
        user_id: msg.user_id.clone(),
        color: msg.color.clone(),
        badges,
        fragments: build_fragments(msg, registry),
        mentions_me: false,
        own: false,
        reply: msg.reply.as_ref().map(|r| ReplyRef {
            thread_id: r.thread_parent_id.clone(),
            display_name: r.parent_display_name.clone(),
            body: r.parent_body.clone(),
        }),
        // The text without a reply's leading "@name " mention (as shown).
        text: strip_reply_mention(&msg.text, msg.reply.as_ref()).to_string(),
        first_msg: msg.first_msg,
        deleted: false,
        system: false,
        action: msg.action,
        automod: None,
        announcement: None,
        source: msg.clone(),
    }
}

fn now_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// The notice text for a deleted message: `A message from <name> was
/// deleted: <text>`, or `None` when the message is not among `lines`.
fn deleted_notice(lines: &[Line], msg_id: &str) -> Option<String> {
    let line = lines.iter().find(|l| l.id == msg_id)?;
    let name = if line.display_name.is_empty() {
        "unknown"
    } else {
        &line.display_name
    };
    Some(format!("A message from {name} was deleted: {}", line.text))
}

/// The notice text for a ban/timeout: `<name> has been timed out for 10m.`
/// or `<name> has been permanently banned.`
fn moderation_notice(name: &str, duration_secs: Option<u64>) -> String {
    match duration_secs {
        Some(secs) if secs > 0 => {
            format!("{name} has been timed out for {}.", format_duration(secs))
        }
        _ => format!("{name} has been permanently banned."),
    }
}

/// Formats a duration in seconds compactly, like Chatterino
/// (`1d2h3m4s`, omitting zero components).
fn format_duration(total_secs: u64) -> String {
    let mut out = String::new();
    let days = total_secs / 86_400;
    let hours = (total_secs % 86_400) / 3_600;
    let minutes = (total_secs % 3_600) / 60;
    let seconds = total_secs % 60;
    if days > 0 {
        out.push_str(&format!("{days}d"));
    }
    if hours > 0 {
        out.push_str(&format!("{hours}h"));
    }
    if minutes > 0 {
        out.push_str(&format!("{minutes}m"));
    }
    if seconds > 0 || out.is_empty() {
        out.push_str(&format!("{seconds}s"));
    }
    out
}

/// Whether `text` mentions `login` (case-insensitive): `login` appears as a
/// word, optionally prefixed with `@` (so `@kindlycat`, `kindlycat` match but
/// `kindlycats` doesn't).
pub fn mentions(text: &str, login: &str) -> bool {
    if login.is_empty() {
        return false;
    }
    let lower = text.to_lowercase();
    let me = login.to_lowercase();
    let bytes = lower.as_bytes();
    let mut start = 0usize;
    for (i, c) in lower.char_indices() {
        let is_boundary = !(c.is_alphanumeric() || c == '_');
        if is_boundary {
            if lower[start..i] == me {
                return true;
            }
            start = i + c.len_utf8();
        }
    }
    let _ = bytes;
    lower[start..] == me
}

fn cached_channel_third_party(broadcaster_id: &str) -> ThirdPartySets {
    (
        crate::emotes::cached_set(&format!("ffz_room_{broadcaster_id}.json")),
        crate::emotes::cached_set(&format!("bttv_user_{broadcaster_id}.json")),
        crate::emotes::cached_set(&format!("7tv_user_{broadcaster_id}.json")),
    )
}

/// (FFZ, BTTV, 7TV) emote lists, lowest priority first.
type ThirdPartySets = (
    Vec<crate::emotes::Emote>,
    Vec<crate::emotes::Emote>,
    Vec<crate::emotes::Emote>,
);

/// Inserts third-party sets into `registry` in the priority order (FFZ, BTTV,
/// 7TV), each set list being its global list followed by its channel list.
fn insert_sets(registry: &mut EmoteRegistry, sets: &ThirdPartySets) {
    registry.insert_third_party(sets.0.clone());
    registry.insert_third_party(sets.1.clone());
    registry.insert_third_party(sets.2.clone());
}

fn registry_from_third_party(sets: &ThirdPartySets) -> EmoteRegistry {
    let mut registry = EmoteRegistry::default();
    insert_sets(&mut registry, sets);
    registry
}

/// Inserts the cached Twitch badge sets (global and, when known, the
/// channel's) into `registry` so badges render before the badge API call
/// finishes.
fn insert_cached_badges(registry: &mut EmoteRegistry, broadcaster_id: Option<&str>) {
    registry.insert_badges(crate::emotes::cached_badges("global"));
    if let Some(id) = broadcaster_id {
        registry.insert_badges(crate::emotes::cached_badges(id));
    }
}

/// The third-party (7TV / BTTV / FFZ) emote sets for `channel` as far as they
/// are cached on disk: the global sets always, and the channel-scoped sets when
/// `broadcaster_id` is known. Order: lowest priority first (FFZ, BTTV, 7TV),
/// matching the fresh load.
fn cached_third_party(broadcaster_id: Option<&str>) -> ThirdPartySets {
    let mut sets: ThirdPartySets = (
        crate::emotes::cached_set("ffz_global.json"),
        crate::emotes::cached_set("bttv_global.json"),
        crate::emotes::cached_set("7tv_global.json"),
    );
    if let Some(id) = broadcaster_id {
        let ch = cached_channel_third_party(id);
        sets.0.extend(ch.0);
        sets.1.extend(ch.1);
        sets.2.extend(ch.2);
    }
    sets
}

/// Spawn the IRC connection and API loading for a tab. Returns a task that
/// feeds events into the entity.
pub fn start(
    tab: &Entity<ChatTab>,
    cx: &mut App,
    http: Arc<dyn HttpClient>,
    client_id: String,
    tokens: Option<Tokens>,
    login: Option<String>,
) {
    tab.update(cx, |tab, cx| {
        let channel = tab.login.clone();
        let token = tokens.as_ref().map(|t| t.access_token.clone());
        let irc = IrcClient::connect(channel.clone(), token.clone(), login.clone());
        let events = irc.events.clone();
        let recent_http = http.clone();
        tab.irc = Some(irc);
        tab.status = "connecting…".into();
        tab.me = login.as_ref().map(|l| l.to_lowercase());
        // Install the disk-cached third-party emote sets and badges right
        // away, so recent messages render with emotes and emote autocomplete
        // works before any network call finishes. Reading the cached JSON
        // sets is done on a background thread so it does not block the first
        // frame (the sets can total several megabytes). The channel-scoped
        // sets need the broadcaster id; it is remembered from the previous
        // run so they load from cache before the user-by-login call returns.
        if !tab.cached_third_party.2.is_empty() {
            let mut cached = registry_from_third_party(&tab.cached_third_party);
            insert_cached_badges(&mut cached, tab.broadcaster_id.as_deref());
            tab.set_registry(cached, cx);
        } else {
            let broadcaster_id = tab
                .broadcaster_id
                .clone()
                .or_else(|| crate::config::channel_id(&tab.login));
            cx.spawn(async move |weak, cx| {
                let sets = smol::unblock(move || {
                    let sets = cached_third_party(broadcaster_id.as_deref());
                    let mut registry = registry_from_third_party(&sets);
                    insert_cached_badges(&mut registry, broadcaster_id.as_deref());
                    (sets, registry)
                })
                .await;
                cx.update(|cx| {
                    if let Some(tab) = weak.upgrade() {
                        tab.update(cx, |tab, cx| {
                            if tab.cached_third_party.2.is_empty() {
                                tab.cached_third_party = sets.0;
                                tab.set_registry(sets.1, cx);
                            }
                        });
                    }
                });
            })
            .detach();
        }

        // Re-install cached emote/badge sets when a background refresh lands
        // (the startup check for new emotes), so they appear without a restart.
        if tab.refresh_task.is_none() {
            let refreshed = crate::emotes::on_cache_refreshed();
            let task = cx.spawn(async move |weak, cx| {
                while let Ok(file) = refreshed.recv().await {
                    let Some(tab) = weak.upgrade() else { break };
                    let broadcaster_id = tab.read_with(cx, |t, _| {
                        t.broadcaster_id
                            .clone()
                            .or_else(|| crate::config::channel_id(&t.login))
                    });
                    // Only the sets relevant to this tab need re-applying.
                    let relevant = matches!(
                        file.as_str(),
                        "ffz_global.json" | "bttv_global.json" | "7tv_global.json"
                            | "global.badges.json"
                    ) || broadcaster_id.as_deref().is_some_and(|id| {
                        file == format!("ffz_room_{id}.json")
                            || file == format!("bttv_user_{id}.json")
                            || file == format!("7tv_user_{id}.json")
                            || file == format!("{id}.badges.json")
                    });
                    if !relevant {
                        continue;
                    }
                    tab.update(cx, |tab, cx| {
                        tab.refresh_cached_sets(broadcaster_id.as_deref(), cx)
                    });
                }
            });
            tab.refresh_task = Some(task);
        }

        // Load channel id, emotes and badges in the background once connected.
        if let Some(token) = token.clone()
            && !client_id.is_empty()
        {
            let helix = Helix::new(client_id.clone(), token.clone(), http.clone());
            cx.spawn(async move |weak, cx| {
                let Ok(user) = helix.user_by_login(&channel).await else {
                    return;
                };
                let Some(user) = user else { return };
                let broadcaster_id = user.id.clone();

                // Twitch native emotes and badges for this channel, plus
                // the signed-in user's own channel emotes (usable in every
                // channel). All requests run concurrently.
                let user_id = [user.id.clone()];
                let (twitch_emotes, badges) = futures::join!(
                    async {
                        let (global, channel_e, own, sets) = futures::join!(
                            helix.global_emotes(),
                            helix.channel_emotes(&broadcaster_id),
                            async {
                                // Our own sub emotes are usable anywhere, and
                                // our locally echoed messages are matched by name.
                                match helix.current_user().await {
                                    Ok(Some(me)) if me.id != broadcaster_id => {
                                        helix.channel_emotes(&me.id).await.unwrap_or_default()
                                    }
                                    _ => Vec::new(),
                                }
                            },
                            helix.emote_sets(&user_id),
                        );
                        [
                            global.unwrap_or_default(),
                            channel_e.unwrap_or_default(),
                            own,
                            sets.unwrap_or_default(),
                        ]
                    },
                    async {
                        let channel_id = broadcaster_id.clone();
                        let helix_g = helix.clone();
                        let helix_c = helix.clone();
                        let bc = broadcaster_id.clone();
                        let (global, channel_b) = futures::join!(
                            crate::emotes::load_badges("global", move || async move {
                                helix_g.global_badges().await
                            }),
                            crate::emotes::load_badges(&channel_id, move || async move {
                                helix_c.channel_badges(&bc).await
                            }),
                        );
                        [global.unwrap_or_default(), channel_b.unwrap_or_default()]
                    },
                );

                // Global and channel-scoped third-party fetches all run
                // concurrently; fresh cache hits return at once.
                let (ch_ffz, ch_bttv, ch_seven, g_ffz, g_bttv, g_seven) = futures::join!(
                    crate::ffz::channel_emotes(&http, &broadcaster_id),
                    crate::bttv::channel_emotes(&http, &broadcaster_id),
                    crate::seventv::channel_emotes(&http, &broadcaster_id),
                    crate::ffz::global_emotes(&http),
                    crate::bttv::global_emotes(&http),
                    crate::seventv::global_emotes(&http),
                );
                let mut sets = (
                    g_ffz.unwrap_or_default(),
                    g_bttv.unwrap_or_default(),
                    g_seven.unwrap_or_default(),
                );
                sets.0.extend(ch_ffz.unwrap_or_default());
                sets.1.extend(ch_bttv.unwrap_or_default());
                sets.2.extend(ch_seven.unwrap_or_default());

                // 7TV emote set ids to subscribe to for live updates:
                // the global set and this channel's set.
                // set id -> emote-set cache file (for persisting live updates)
                let (global_id, channel_id) = futures::join!(
                    crate::seventv::global_set_id(&http),
                    crate::seventv::channel_set_id(&http, &broadcaster_id),
                );
                let mut seven_sets: Vec<(String, String)> = Vec::new();
                if let Ok(id) = global_id {
                    seven_sets.push((id, "7tv_global.json".to_string()));
                }
                if let Ok(id) = channel_id {
                    seven_sets.push((id, format!("7tv_user_{broadcaster_id}.json")));
                }

                cx.update(|cx| {
                    if let Some(tab) = weak.upgrade() {
                        tab.update(cx, |tab, cx| {
                            let mut registry = EmoteRegistry::default();
                            insert_sets(&mut registry, &sets);
                            for chunk in twitch_emotes {
                                registry.insert_emotes(chunk);
                            }
                            for chunk in badges {
                                registry.insert_badges(chunk);
                            }
                            tab.set_registry(registry, cx);
                            tab.cached_third_party = sets;
                            tab.broadcaster_id = Some(broadcaster_id.clone());
                            let changed =
                                crate::config::channel_id(&tab.login).as_deref()
                                    != Some(broadcaster_id.as_str());
                            crate::config::remember_channel_id(&tab.login, &broadcaster_id);
                            if changed {
                                // Persist the remembered id (so the next start
                                // can load the channel's cached sets offline).
                                let mut config = crate::config::Config::read_file();
                                config.channel_ids.insert(
                                    tab.login.clone(),
                                    broadcaster_id.clone(),
                                );
                                config.save();
                            }
                            cx.emit(ChatTabEvent::ChannelLoaded);
                            if !seven_sets.is_empty() && tab.seventv_task.is_none() {
                                let set_ids: Vec<String> =
                                    seven_sets.iter().map(|(id, _)| id.clone()).collect();
                                let updates = crate::seventv::connect_events(set_ids);
                                tab.seventv_task = Some(cx.spawn(async move |weak, cx| {
                                    while let Ok(update) = updates.recv().await {
                                        let cache_file = crate::seventv::cache_file_for_set(
                                            &seven_sets,
                                            &update.set_id,
                                        )
                                        .map(str::to_string);
                                        cx.update(|cx| {
                                            if let Some(tab) = weak.upgrade() {
                                                tab.update(cx, |tab, cx| {
                                                    tab.apply_seventv_update(
                                                        &update,
                                                        cache_file.as_deref(),
                                                        cx,
                                                    )
                                                });
                                            }
                                        });
                                    }
                                }));
                            }
                        });
                    }
                });
            })
            .detach();
        }

        cx.spawn(async move |weak, cx| {
            while let Ok(ev) = events.recv().await {
                cx.update(|cx| {
                    if let Some(tab) = weak.upgrade() {
                        tab.update(cx, |tab, cx| match ev {
                            IrcEvent::Connected => {
                                // Clear the status: "connecting…" disappears
                                // once connected.
                                tab.status = String::new();
                                // Prepopulate the transcript with recent
                                // messages (and catch up after a reconnect).
                                if !tab.recent_loading {
                                    tab.recent_loading = true;
                                    let channel = tab.login.clone();
                                    let http = recent_http.clone();
                                    cx.spawn(async move |weak_tab, cx| {
                                        let lines = crate::recent::fetch(&http, &channel, 50)
                                            .await
                                            .unwrap_or_default();
                                        cx.update(|cx| {
                                            if let Some(tab) = weak_tab.upgrade() {
                                                tab.update(cx, |tab, cx| {
                                                    tab.recent_loading = false;
                                                    tab.merge_recent(&lines, cx);
                                                });
                                            }
                                        });
                                    })
                                    .detach();
                                }
                                cx.notify();
                            }
                            IrcEvent::SelfState { color, badges } => {
                                if let Some(color) = color {
                                    tab.my_color = Some(color.clone());
                                    if let Some(me) = tab.me.clone() {
                                        tab.user_colors.insert(me, color);
                                    }
                                    tab.version = tab.version.wrapping_add(1);
                                }
                                // Only USERSTATE carries the channel badges
                                // (the write connection's GLOBALUSERSTATE has
                                // the account's global badges and would wipe
                                // them).
                                if let Some(badges) = badges {
                                    if !badges.is_empty() {
                                        tab.my_badges = badges;
                                    }
                                    if !tab.role_known {
                                        tab.role_known = true;
                                        cx.emit(ChatTabEvent::RoleKnown);
                                    }
                                }
                            }
                            IrcEvent::Disconnected(reason) => {
                                tab.status = format!("disconnected: {reason}, reconnecting…");
                                cx.notify();
                            }
                            IrcEvent::Message(msg) => {
                                if !msg.id.is_empty() && tab.announcement_ids.contains(&msg.id) {
                                    // Already rendered from EventSub.
                                    return;
                                }
                                if !msg.display_name.is_empty()
                                    && !tab.nicknames.contains(&msg.display_name)
                                {
                                    tab.nicknames.insert(0, msg.display_name.clone());
                                    tab.nicknames.truncate(500);
                                }
                                tab.push_message(&msg, cx);
                            }
                            IrcEvent::Announcement(a) => {
                                if !tab.announcement_seen(&a.id) {
                                    if !a.id.is_empty() {
                                        tab.announcement_ids.insert(a.id.clone());
                                    }
                                    if !a.display_name.is_empty()
                                        && !tab.nicknames.contains(&a.display_name)
                                    {
                                        tab.nicknames.insert(0, a.display_name.clone());
                                        tab.nicknames.truncate(500);
                                    }
                                    tab.record_badges_and_color(
                                        &a.login,
                                        &a.display_name,
                                        a.color.as_deref(),
                                    );
                                    let mut msg = ChatTab::announcement_message(
                                        &a.id,
                                        a.ts,
                                        &a.login,
                                        &a.display_name,
                                        a.color.clone(),
                                        a.badges.clone(),
                                    );
                                    msg.text = a.text.clone();
                                    msg.emotes = a.emotes.clone();
                                    let line = tab.announcement_line(&msg, &a.announcement_color);
                                    tab.push_line(line, cx);
                                }
                            }
                            IrcEvent::ClearMsg { msg_id, .. } => {
                                tab.mark_deleted(&msg_id, cx);
                            }
                            IrcEvent::ClearChat {
                                login,
                                user_id,
                                duration,
                                ..
                            } => {
                                tab.mark_user_deleted(&login, &user_id, duration, cx);
                            }
                            IrcEvent::Notice(text) => {
                                // Twitch answers a bad/expired token with this
                                // notice: the tab is stuck reconnecting with
                                // a dead token, so tell the app to refresh or
                                // prompt for sign-in instead of just showing
                                // the raw line.
                                if text.to_lowercase().contains("login authentication failed") {
                                    cx.emit(ChatTabEvent::AuthFailed);
                                }
                                tab.push_system(text, now_millis(), cx);
                            }
                        });
                    }
                });
            }
        })
        .detach();
    });
}

#[cfg(test)]
mod tests {
    use super::format_time;

    #[test]
    fn format_time_is_hh_mm_with_leading_zeros() {
        assert_eq!(format_time(0), "");
        // Any real timestamp formats as two-digit hours and minutes.
        let s = format_time(1_700_000_000_000);
        assert_eq!(s.len(), 5);
        assert_eq!(&s[2..3], ":");
        assert!(s[..2].chars().all(|c| c.is_ascii_digit()));
        assert!(s[3..].chars().all(|c| c.is_ascii_digit()));
    }
}
