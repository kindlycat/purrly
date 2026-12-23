//! A single chat channel tab: IRC connection, message log, emote/badge data.

use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::message_scroller::MessageScrollerState;
use gpui_kit::http_client::HttpClient;
use gpui_kit::*;

use crate::twitch::irc::{ChatMessage, IrcClient, IrcEvent, ReplyInfo, UserNotice};
use crate::twitch::oauth::Tokens;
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

/// Maximum number of chat lines kept per tab (older lines are dropped):
/// the configured scrollback length.
fn max_lines() -> usize {
    crate::config::settings().scrollback_lines.max(1)
}

/// Estimated height of a chat row not laid out yet, so the scrollbar is sized
/// for the whole history instead of growing as rows are measured: one line of
/// text (GPUI's default line height), the row's padding and its separator.
fn estimated_row_height() -> gpui_kit::Pixels {
    let font_size = crate::config::settings().font_size;
    gpui_kit::px((font_size * 1.618).round() + 9.0)
}

/// How many of the oldest lines to drop from `len` lines with a scrollback
/// limit of `max`. While the reader is scrolled up, lines are kept until there
/// are twice the limit, then a quarter of the limit is dropped at once: every
/// trim above the view moves the scroll position, which shows the scrollbar.
fn excess_lines(len: usize, max: usize, scrolled_up: bool) -> usize {
    if !scrolled_up {
        return len.saturating_sub(max);
    }
    let hard_max = max.saturating_mul(2);
    if len <= hard_max {
        return 0;
    }
    len - (hard_max - (max / 4).max(1))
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
    /// Twitch's description of a subscription, gift, raid or watch streak.
    /// `text` is what the user wrote with it, often empty.
    pub event: Option<String>,
    /// The event is a raid, which has its own highlight colour.
    pub raid: bool,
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

/// State of the tab's chat connection, shown in the status bar.
#[derive(Clone, Debug, PartialEq)]
pub enum ConnectionState {
    Connecting,
    Connected,
    /// Just recovered from a drop; turns into `Connected` shortly after.
    Reconnected,
    Disconnected(String),
}

/// The recent-messages fetch, as far as the status bar cares.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RecentFetch {
    /// Nothing to report: loaded, or the first attempts are still running.
    Idle,
    /// Asked for again by the user after a failure.
    Retrying,
    Failed,
}

/// How long the "Reconnected" state is shown.
const RECONNECTED_NOTICE: std::time::Duration = std::time::Duration::from_secs(2);

pub struct ChatTab {
    pub login: String,
    pub broadcaster_id: Option<String>,
    pub connection: ConnectionState,
    /// The connection was lost and has not come back yet.
    dropped: bool,
    /// A message was refused because the connection was down.
    pub unsent: bool,
    pub recent: RecentFetch,
    /// Clears the "Reconnected" state; dropping it cancels the timer.
    reconnected_task: Option<Task<()>>,
    /// Shared with the render snapshots; changed through `Rc::make_mut`.
    pub lines: Vec<Rc<Line>>,
    /// Stream index of `lines[0]`: how many lines have been dropped from the
    /// front of the transcript so far. Keeps a line's position (and so the
    /// alternating row background derived from it) fixed while the scrollback
    /// limit trims older lines.
    pub line_base: usize,
    /// Display names seen in this channel's messages, most recent first.
    pub nicknames: Vec<String>,
    /// Chat colours of users seen in this channel (and our own), keyed by
    /// lowercase login or display name.
    pub user_colors: Rc<std::collections::HashMap<String, String>>,
    pub registry: EmoteRegistry,
    /// The third-party emote sets last loaded for this tab (cached on first
    /// `start`), so a reconnect does not wait for the disk cache again and
    /// keeps the channel-scoped sets once the broadcaster id is known.
    cached_third_party: ThirdPartySets,
    /// Message ids of announcements EventSub already rendered, so the IRC
    /// PRIVMSG for the same message is skipped (and vice versa).
    announcement_ids: std::collections::HashSet<String>,
    /// Mass gifts whose summary is shown, to leave out their single gifts.
    gift_batches: std::collections::HashSet<String>,
    /// The signed-in user's login (lowercase), used to detect mentions.
    me: Option<String>,
    /// Our own chat colour and badges, as Twitch reports them (USERSTATE /
    /// GLOBALUSERSTATE), used for messages we send ourselves.
    my_color: Option<String>,
    my_badges: Vec<(String, String)>,
    /// The last chat message actually sent in this tab, so an immediate
    /// repeat can be nudged past Twitch's unique-chat check. Only set for
    /// sent messages.
    last_sent_message: Option<String>,
    /// Our channel role became known (USERSTATE badges or an own message).
    role_known: bool,
    irc: Option<IrcClient>,
    /// Task forwarding live 7TV emote-set updates into the tab.
    seventv_task: Option<gpui_kit::Task<()>>,
    /// Task applying background emote/badge cache refreshes to the tab.
    refresh_task: Option<gpui_kit::Task<()>>,
    /// The recent-messages fetch of the current connection; replacing or
    /// dropping it cancels the previous one.
    recent_task: Option<Task<()>>,
    /// The connection came up while the first fetch was still running: fetch
    /// again once it is done, for what was sent in between.
    recent_catch_up: bool,
    /// The newest message of the recent messages fetched so far (unix ms): the
    /// next fetch only asks for what came after it.
    recent_newest: Option<u64>,
    /// The message the next sent message replies to, if any.
    pub reply_target: Option<ReplyTarget>,
    /// The scroller was not updated because auto-scrolling was suppressed;
    /// `flush_scroller` catches it up.
    scroller_stale: bool,
    /// A new message mentioning the signed-in user arrived; cleared when the
    /// tab becomes active (drives the dot on the tab).
    pub unread_mentions: bool,
    /// The channel is live (stream.online /`/streams`): drives the live dot
    /// badge in the tab's top-right corner.
    pub live: bool,
    pub scroller: Entity<MessageScrollerState>,
    /// [`crate::images::preview::layout_state`] the rows were last measured at.
    pub previews_seen: crate::images::preview::LayoutState,
    /// Bumped whenever `lines` or `user_colors` change, so views can cache
    /// their per-frame snapshots of them.
    pub version: u64,
    /// Bumped whenever the emote/badge registry changes (cached sets
    /// installed, live 7TV update), so views showing the emote set can
    /// reload it.
    pub registry_version: u64,
    /// Twitch's own emote lists for this tab, kept apart from the registry so
    /// the emote panel can group them by source (global, the channel's sub
    /// emotes, the signed-in user's own channel sub emotes).
    pub twitch_emotes: TwitchEmoteSets,
    /// Whether we are subscribed to this channel (USERSTATE `subscriber`),
    /// `None` until known.
    pub subscribed: Option<bool>,
    /// The emote set ids our account can use (USERSTATE / GLOBALUSERSTATE
    /// `emote-sets`): the emote sets of every channel we are subscribed to,
    /// our own channel's, and Twitch's global/legacy sets.
    pub my_emote_sets: Vec<String>,
}

/// The Twitch emotes available to the signed-in account, loaded once per
/// login and shared by every tab (Helix `/chat/emotes/global` +
/// `/chat/emotes/user`).
#[derive(Debug, Clone, Default)]
pub struct AccountEmotes {
    /// Twitch's global emotes (includes the legacy smiley emotes that
    /// `/chat/emotes/user` does not return).
    pub global: Vec<crate::twitch::Emote>,
    /// Every emote available to the account across all channels
    /// (`/chat/emotes/user`): globals, own channel, and the sub emotes of
    /// every channel they are subscribed to, filtered by tier.
    pub mine: Vec<crate::twitch::Emote>,
    /// Owner id -> channel login, for the emotes in `mine` (tooltips and
    /// per-channel grouping in the emote panel).
    pub mine_logins: std::collections::HashMap<String, String>,
}

impl AccountEmotes {
    /// The channel login for an emote owner id, when known.
    pub fn owner_login(&self, owner_id: &str) -> Option<&str> {
        self.mine_logins.get(owner_id).map(String::as_str)
    }

    /// Inserts the account's Twitch emotes into `registry`: globals scoped
    /// `Global`, then the account-wide emotes scoped by their owner's channel
    /// login (empty scope when the owner is unknown).
    pub fn apply_to(&self, registry: &mut crate::twitch::EmoteRegistry) {
        use crate::twitch::TwitchEmoteScope;
        registry.insert_emotes_scoped(self.global.clone(), TwitchEmoteScope::Global);
        for e in &self.mine {
            if e.emote_type == "globals"
                || matches!(
                    registry.twitch_scope_of(&e.name),
                    Some(TwitchEmoteScope::Global)
                )
            {
                continue;
            }
            let scope = match self.owner_login(&e.owner_id) {
                Some(login) => TwitchEmoteScope::Channel(login.to_string()),
                None => TwitchEmoteScope::Channel(String::new()),
            };
            registry.insert_emotes_scoped(vec![e.clone()], scope);
        }
    }
}

/// Shared handle to the signed-in account's Twitch emotes. Owned by `App`;
/// tabs clone the handle so their async loaders can read the latest store
/// when they finish (the account's emotes may arrive before or after the
/// channel's own emotes).
pub type AccountEmotesHandle =
    std::rc::Rc<std::cell::RefCell<Option<std::sync::Arc<AccountEmotes>>>>;

/// The active channel's own Twitch emotes (its sub emotes and follower set),
/// fetched per tab; the account-wide emotes live in [`AccountEmotes`].
#[derive(Debug, Clone, Default)]
pub struct TwitchEmoteSets {
    /// The channel's own emotes (its sub emotes and follower set).
    pub channel: Vec<crate::twitch::Emote>,
}

impl ChatTab {
    pub fn new(login: String, cx: &mut Context<Self>) -> Self {
        // Top alignment: a short transcript starts at the top of the view;
        // tail-following still scrolls to the newest message once it overflows.
        let scroller = cx.new(|cx| {
            MessageScrollerState::new(0, cx).with_uniform_item_height(estimated_row_height())
        });
        Self {
            login,
            broadcaster_id: None,
            connection: ConnectionState::Connecting,
            dropped: false,
            unsent: false,
            recent: RecentFetch::Idle,
            reconnected_task: None,
            lines: Vec::new(),
            line_base: 0,
            nicknames: Vec::new(),
            user_colors: Default::default(),
            registry: EmoteRegistry::default(),
            cached_third_party: Default::default(),
            announcement_ids: std::collections::HashSet::new(),
            gift_batches: std::collections::HashSet::new(),
            me: None,
            my_color: None,
            my_badges: Vec::new(),
            last_sent_message: None,
            role_known: false,
            irc: None,
            seventv_task: None,
            refresh_task: None,
            recent_task: None,
            recent_catch_up: false,
            recent_newest: None,
            reply_target: None,
            scroller_stale: false,
            unread_mentions: false,
            live: false,
            version: 0,
            registry_version: 0,
            twitch_emotes: TwitchEmoteSets::default(),
            subscribed: None,
            my_emote_sets: Vec::new(),
            scroller,
            previews_seen: Default::default(),
        }
    }

    /// Returns whether the message was sent; see [`Self::refuse_while_dropped`].
    pub fn send(&mut self, text: &str, cx: &mut Context<Self>) -> bool {
        if self.refuse_while_dropped(cx) {
            return false;
        }
        let text = self.prepare_outgoing(text);
        if let Some(irc) = &self.irc {
            irc.send(text.clone());
        }
        // Only real chat messages are remembered for the unique-chat nudge:
        // a moderation command (`/ban`, `/timeout`, `/delete`) is not a chat
        // message and must not become the one a later repeat is compared to.
        if Self::is_chat_message(&text) {
            self.last_sent_message = Some(text);
        }
        true
    }

    /// The IRC client drops messages sent while it waits to reconnect, so
    /// after a drop they are refused, and the status bar says so.
    fn refuse_while_dropped(&mut self, cx: &mut Context<Self>) -> bool {
        if self.dropped {
            self.unsent = true;
            cx.notify();
        }
        self.dropped
    }

    /// Nudges an immediate repeat of the last sent message so Twitch's
    /// unique-chat check does not drop it (see `irc::avoid_duplicate`).
    fn prepare_outgoing(&self, text: &str) -> String {
        let last = self.last_sent_message.as_deref().unwrap_or("");
        crate::twitch::irc::avoid_duplicate(
            text,
            last,
            crate::config::settings().allow_duplicate_messages,
        )
    }

    /// Whether `text` is an actual chat message (not a `/command` sent over
    /// IRC, like a moderation fallback): `/me` counts, `/ban` does not.
    fn is_chat_message(text: &str) -> bool {
        !text.starts_with('/')
            || text
                .strip_prefix('/')
                .is_some_and(|rest| rest == "me" || rest.starts_with("me "))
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
    pub fn send_reply(&mut self, text: &str, reply_to: &str, cx: &mut Context<Self>) -> bool {
        if self.refuse_while_dropped(cx) {
            return false;
        }
        let text = self.prepare_outgoing(text);
        if let Some(irc) = &self.irc {
            irc.send_reply(text.clone(), reply_to.to_string());
        }
        if Self::is_chat_message(&text) {
            self.last_sent_message = Some(text);
        }
        true
    }

    /// Remembers the chat colour a message's sender chose, so mentions of
    /// the user can be coloured with it.
    /// Remembers a user's chat colour (from an announcement) for mentions.
    /// Remembers a sender: their colour, and their name for autocomplete.
    fn record_sender(&mut self, login: &str, display_name: &str, color: Option<&str>) {
        if let Some(color) = color.filter(|c| !c.is_empty()) {
            for name in [login, display_name] {
                if !name.is_empty() {
                    self.set_user_color(name.to_lowercase(), color);
                }
            }
        }
        if !display_name.is_empty() && !self.nicknames.iter().any(|n| n == display_name) {
            self.nicknames.insert(0, display_name.to_string());
            self.nicknames.truncate(500);
        }
    }

    fn set_user_color(&mut self, name: String, color: &str) {
        if self.user_colors.get(&name).map(String::as_str) != Some(color) {
            Rc::make_mut(&mut self.user_colors).insert(name, color.to_string());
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
        self.registry_version = self.registry_version.wrapping_add(1);
        self.rerender_lines(cx);
    }

    /// Re-renders every line after the registry changed.
    fn rerender_lines(&mut self, cx: &mut Context<Self>) {
        for line in &mut self.lines {
            let line = Rc::make_mut(line);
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
        self.registry_version = self.registry_version.wrapping_add(1);
        self.rerender_lines(cx);
    }

    /// Rebuilds the tab's Twitch emotes in the registry from the account's
    /// shared emotes (`account`, `None` when signed out) and this channel's
    /// own set: the previous Twitch emotes are dropped, third-party emotes and
    /// badges stay. Re-renders the transcript when the registry changed.
    pub fn apply_account_emotes(
        &mut self,
        account: Option<&AccountEmotes>,
        cx: &mut Context<Self>,
    ) {
        use crate::twitch::TwitchEmoteScope;
        self.registry.remove_twitch_emotes();
        self.registry.insert_emotes_scoped(
            self.twitch_emotes.channel.clone(),
            TwitchEmoteScope::Channel(self.login.clone()),
        );
        if let Some(account) = account {
            account.apply_to(&mut self.registry);
        }
        self.registry_version = self.registry_version.wrapping_add(1);
        self.rerender_lines(cx);
    }

    /// Applies a live 7TV emote-set update: adds, removes or renames the
    /// emotes in the registry and in the set's on-disk cache (`cache_file`,
    /// when known), and re-renders the transcript.
    pub fn apply_seventv_update(
        &mut self,
        update: &crate::emotes::seventv::SetUpdate,
        cache_file: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        use crate::emotes::seventv::SetChange;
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
        self.rerender_lines(cx);
        self.registry_version = self.registry_version.wrapping_add(1);
        for notice in notices {
            self.push_system(notice, crate::time::now_ms(), cx);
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
        let insert_at = |lines: &mut Vec<Rc<Line>>, line: Line| {
            let pos = lines
                .iter()
                .rposition(|l| l.ts == 0 || l.ts <= line.ts)
                .map(|i| i + 1)
                .unwrap_or(0);
            lines.insert(pos, Rc::new(line));
        };
        let mut added = 0usize;
        let mut merged_ids = existing;
        for raw in raw_lines {
            match crate::twitch::irc::handle_line(raw) {
                Some(IrcEvent::Message(msg)) => {
                    if !msg.id.is_empty()
                        && (merged_ids.contains(&msg.id) || self.announcement_ids.contains(&msg.id))
                    {
                        continue;
                    }
                    if !msg.id.is_empty() {
                        merged_ids.insert(msg.id.clone());
                    }
                    self.record_sender(&msg.login, &msg.display_name, msg.color.as_deref());
                    let line = self.build_line(&msg);
                    insert_at(&mut self.lines, line);
                    added += 1;
                }
                Some(IrcEvent::Announcement(a)) => {
                    if let Some(line) = self.irc_announcement_line(&a) {
                        merged_ids.insert(a.id);
                        insert_at(&mut self.lines, line);
                        added += 1;
                    }
                }
                Some(IrcEvent::UserNotice(notice)) => {
                    if let Some(line) = self.user_notice_line(&notice) {
                        merged_ids.insert(line.id.clone());
                        insert_at(&mut self.lines, line);
                        added += 1;
                    }
                }
                Some(IrcEvent::ClearMsg { msg_id, ts }) => {
                    if let Some(line) = self.clear_message(&msg_id, ts) {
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
                    if let Some(line) = self.clear_user(&login, &user_id, duration, ts) {
                        insert_at(&mut self.lines, line);
                        added += 1;
                    }
                }
                _ => {}
            }
        }
        if added == 0 {
            return;
        }
        self.version = self.version.wrapping_add(1);
        // The scroller is reset below, back to the tail.
        self.trim_lines(false);
        self.sync_scroller(cx);
        cx.notify();
    }

    /// Marks the scroller as needing to catch up once the modifier is
    /// released.
    fn mark_scroller_stale(&mut self) {
        self.scroller_stale = true;
    }

    /// Brings the scroller's row count in line with `lines` (or marks it
    /// stale when auto-scrolling is suppressed).
    fn sync_scroller(&mut self, cx: &mut Context<Self>) {
        if autoscroll_suppressed() {
            self.mark_scroller_stale();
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

    /// Forgets the heights of the rows with links once more previews have
    /// loaded or the preview settings change. The list keeps the height a row had when last drawn, so
    /// scrolling up to a row that has gained a preview since would jump.
    pub fn remeasure_previews(
        &mut self,
        state: crate::images::preview::LayoutState,
        cx: &mut Context<Self>,
    ) {
        self.previews_seen = state;
        let lines = &self.lines;
        self.scroller.update(cx, |scroller, cx| {
            for (ix, line) in lines.iter().enumerate() {
                if line
                    .fragments
                    .iter()
                    .any(|fragment| matches!(fragment, Fragment::Link { .. }))
                {
                    scroller.remeasure_items(ix..ix + 1, cx);
                }
            }
        });
    }

    /// Whether the scroller update is being held back (auto-scroll
    /// suppressed).
    pub fn scroller_stale(&self) -> bool {
        self.scroller_stale
    }

    /// Applies the scroller update held back while auto-scrolling was
    /// suppressed: a list that was following the tail jumps to the latest
    /// message, one that the user had scrolled up keeps its position.
    pub fn flush_scroller(&mut self, cx: &mut Context<Self>) {
        if !self.scroller_stale {
            return;
        }
        self.scroller_stale = false;
        // Lines were kept past the scrollback limit while the scroller was
        // frozen (see `trim_lines`); bring the list in line with them now.
        let scrolled_up = self.scroller.read(cx).is_scrolled_up();
        let trimmed = self.trim_lines(scrolled_up);
        if trimmed > 0 {
            self.version = self.version.wrapping_add(1);
        }
        let count = self.lines.len();
        let scroller = self.scroller.clone();
        if scroller.read(cx).is_following_tail() {
            scroller.update(cx, |scroller, cx| scroller.reset(count, cx));
        } else {
            let old = scroller.read(cx).item_count();
            let removed = trimmed.min(old);
            scroller.update(cx, |scroller, cx| {
                // Drop the rows trimmed off the front (the anchor follows the
                // surviving rows, so the message being read stays put), then
                // add the lines that arrived meanwhile at the end.
                if removed > 0 {
                    let _ = scroller.splice(0..removed, 0, cx);
                }
                let shown = old - removed;
                if count > shown {
                    let _ = scroller.append(count - shown, cx);
                }
            });
        }
        cx.notify();
    }

    /// Drops the oldest lines beyond the scrollback limit, keeping the stream
    /// numbering of the survivors (`line_base`). Returns how many were removed.
    ///
    /// Nothing is trimmed while auto-scrolling is suppressed: the scroller is
    /// not told about the new lines then, so the rows it shows still address
    /// `lines` by their old positions. Dropping the front would shift every
    /// visible row and make the transcript slide upward as if it were still
    /// following. `flush_scroller` trims the excess once the modifier is
    /// released. Trimming is also held back while the reader is scrolled up
    /// (see `excess_lines`).
    fn trim_lines(&mut self, scrolled_up: bool) -> usize {
        if autoscroll_suppressed() {
            return 0;
        }
        let removed = excess_lines(self.lines.len(), max_lines(), scrolled_up);
        if removed == 0 {
            return 0;
        }
        self.lines.drain(..removed);
        self.line_base += removed;
        removed
    }

    /// Updates the virtual list for the line just appended to `lines`
    /// (`version` already bumped). While auto-scrolling is suppressed the
    /// scroller is left alone (marked stale): `flush_scroller` applies the
    /// pending lines, trimming included, once the modifier is released.
    fn scroller_added_line(&mut self, cx: &mut Context<Self>) {
        if autoscroll_suppressed() {
            self.mark_scroller_stale();
            return;
        }
        if self.scroller_stale {
            // Suppression ended without the app render flushing the backlog
            // (defensive): bring the scroller up to date, this line included.
            self.flush_scroller(cx);
            return;
        }
        let scrolled_up = self.scroller.read(cx).is_scrolled_up();
        let removed = self.trim_lines(scrolled_up);
        let scroller = self.scroller.clone();
        scroller.update(cx, |scroller, cx| {
            if removed > 0 {
                scroller.splice(0..removed, 0, cx);
            }
            scroller.append(1, cx);
        });
    }

    /// Appends a chat line and updates the virtual list accordingly.
    fn push_message(&mut self, msg: &ChatMessage, cx: &mut Context<Self>) {
        self.record_sender(&msg.login, &msg.display_name, msg.color.as_deref());
        let line = self.build_line(msg);
        self.notify_mention(&line, cx);
        if line.own && !self.role_known {
            self.role_known = true;
            cx.emit(ChatTabEvent::RoleKnown);
        }
        self.lines.push(Rc::new(line));
        self.version = self.version.wrapping_add(1);
        self.scroller_added_line(cx);
        cx.notify();
    }

    /// Marks the tab and raises the mention event for a new line naming us.
    fn notify_mention(&mut self, line: &Line, cx: &mut Context<Self>) {
        if line.mentions_me {
            self.unread_mentions = true;
            cx.emit(ChatTabEvent::Mention);
        }
    }

    /// The line for a subscription, gift, raid or watch streak; `None` when it
    /// is already shown or covered by the summary of a mass gift.
    fn user_notice_line(&mut self, notice: &UserNotice) -> Option<Line> {
        if hidden_gift(&mut self.gift_batches, notice, self.me.as_deref()) {
            return None;
        }
        let msg = &notice.message;
        if !msg.id.is_empty() && self.lines.iter().any(|l| l.id == msg.id) {
            return None;
        }
        self.record_sender(&msg.login, &msg.display_name, msg.color.as_deref());
        let mut line = self.build_line(msg);
        line.event = Some(notice.system_msg.clone());
        line.raid = notice.msg_id == "raid";
        Some(line)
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
        ann: &crate::twitch::eventsub::ChatAnnouncement,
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
        self.lines.push(Rc::new(line));
        self.version = self.version.wrapping_add(1);
        self.scroller_added_line(cx);
        cx.notify();
    }

    /// The line for an announcement received over IRC, live or from the recent
    /// messages; `None` when it is already shown.
    fn irc_announcement_line(&mut self, a: &crate::twitch::irc::Announcement) -> Option<Line> {
        if self.announcement_seen(&a.id) {
            return None;
        }
        if !a.id.is_empty() {
            self.announcement_ids.insert(a.id.clone());
        }
        self.record_sender(&a.login, &a.display_name, a.color.as_deref());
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
        Some(self.announcement_line(&msg, &a.announcement_color))
    }

    /// Dims a deleted message and returns the notice line to add; `None` when
    /// the message is not loaded or the notice is already shown.
    fn clear_message(&mut self, msg_id: &str, ts: u64) -> Option<Line> {
        let text = dim_message(&mut self.lines, msg_id)?;
        (!notice_shown(&self.lines, &text, ts)).then(|| self.system_line(text, ts))
    }

    /// Dims the messages of a banned or timed-out user and returns the notice
    /// line to add; `None` when it is already shown.
    fn clear_user(
        &mut self,
        login: &str,
        user_id: &str,
        duration_secs: Option<u64>,
        ts: u64,
    ) -> Option<Line> {
        let name = dim_user(&mut self.lines, login, user_id, ts);
        let text = moderation_notice(&name, duration_secs);
        (!notice_shown(&self.lines, &text, ts)).then(|| self.system_line(text, ts))
    }

    /// Appends a system notice line (e.g. the result of a chat command).
    pub fn add_notice(&mut self, text: String, cx: &mut Context<Self>) {
        self.push_system(text, crate::time::now_ms(), cx);
    }

    /// Appends a system notice line (moderation action) with timestamp `ts`.
    fn push_system(&mut self, text: String, ts: u64, cx: &mut Context<Self>) {
        let line = self.system_line(text, ts);
        self.push_line(line, cx);
    }

    /// Adds a line for a message AutoMod held for review: shown in chat with
    /// Allow/Deny buttons. A repeated hold for the same message is ignored.
    pub fn push_automod(
        &mut self,
        hold: &crate::twitch::eventsub::AutoModHold,
        cx: &mut Context<Self>,
    ) {
        if self.lines.iter().any(|l| {
            l.automod
                .as_ref()
                .is_some_and(|a| a.msg_id == hold.message_id)
        }) {
            return;
        }
        let msg = ChatMessage {
            id: hold.message_id.clone(),
            ts: crate::time::now_ms(),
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
        self.lines.push(Rc::new(line));
        self.version = self.version.wrapping_add(1);
        self.scroller_added_line(cx);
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
            if line
                .automod
                .as_ref()
                .is_some_and(|a| a.msg_id == msg_id && a.status != status)
                && let Some(a) = &mut Rc::make_mut(line).automod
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
    pub fn thread_lines(&self, thread_id: &str) -> Vec<Rc<Line>> {
        let root = self.lines.iter().find(|l| l.id == thread_id);
        let replies = self.lines.iter().filter(|l| {
            l.id != thread_id && l.reply.as_ref().is_some_and(|r| r.thread_id == thread_id)
        });
        root.into_iter().chain(replies).cloned().collect()
    }

    /// Marks the connection as up, announcing it for a moment when it comes
    /// back after a drop.
    fn set_connected(&mut self, cx: &mut Context<Self>) {
        self.unsent = false;
        if !std::mem::take(&mut self.dropped) {
            self.connection = ConnectionState::Connected;
            return;
        }
        self.connection = ConnectionState::Reconnected;
        self.reconnected_task = Some(cx.spawn(async move |weak, cx| {
            smol::Timer::after(RECONNECTED_NOTICE).await;
            cx.update(|cx| {
                if let Some(tab) = weak.upgrade() {
                    tab.update(cx, |tab, cx| {
                        tab.connection = ConnectionState::Connected;
                        cx.notify();
                    });
                }
            });
        }));
    }

    /// Retries a lost connection now instead of waiting out the backoff.
    pub fn reconnect_now(&mut self, cx: &mut Context<Self>) {
        if let Some(irc) = &self.irc {
            irc.reconnect();
            self.connection = ConnectionState::Connecting;
            cx.notify();
        }
    }

    /// The connection is up: fetches what the transcript is missing. A fetch
    /// still running on the first connection is left to finish, so that history
    /// shows as early as possible; after a drop it is replaced, since it may
    /// predate the drop.
    fn catch_up_recent(
        &mut self,
        after_drop: bool,
        http: Arc<dyn HttpClient>,
        cx: &mut Context<Self>,
    ) {
        if !after_drop && self.recent_task.is_some() {
            self.recent_catch_up = true;
            return;
        }
        self.recent = RecentFetch::Idle;
        self.fetch_recent(http, cx);
    }

    /// Starts loading the history of a tab that has none yet. It needs no
    /// token, so it does not wait for the connection. `login` is the signed-in
    /// account, to mark its messages and mentions of it.
    pub fn load_history(
        &mut self,
        login: Option<&str>,
        http: Arc<dyn HttpClient>,
        cx: &mut Context<Self>,
    ) {
        self.me = login.map(str::to_lowercase);
        if self.recent_task.is_none() && self.recent_newest.is_none() {
            self.recent = RecentFetch::Idle;
            self.fetch_recent(http, cx);
        }
    }

    /// Fetches the channel's recent messages and merges them in, replacing any
    /// fetch still running.
    fn fetch_recent(&mut self, http: Arc<dyn HttpClient>, cx: &mut Context<Self>) {
        let channel = self.login.clone();
        let newest = self.recent_newest;
        self.recent_catch_up = false;
        self.recent_task = Some(cx.spawn(async move |weak_tab, cx| {
            // Right after a reconnect the network may not be fully back, so
            // retry failures.
            let mut delays = RECENT_RETRY_DELAYS_SECS.iter();
            let lines = loop {
                match crate::twitch::recent::fetch(&http, &channel, newest).await {
                    Ok(lines) => break Some(lines),
                    Err(err) => {
                        eprintln!("recent messages #{channel}: {err:#}");
                        let Some(&secs) = delays.next() else {
                            break None;
                        };
                        smol::Timer::after(std::time::Duration::from_secs(secs)).await;
                    }
                }
            };
            cx.update(|cx| {
                if let Some(tab) = weak_tab.upgrade() {
                    tab.update(cx, |tab, cx| {
                        tab.recent_task = None;
                        match lines {
                            Some(lines) => {
                                tab.recent = RecentFetch::Idle;
                                tab.recent_newest = crate::twitch::recent::newest_time(&lines)
                                    .max(tab.recent_newest);
                                tab.merge_recent(&lines, cx);
                            }
                            None => tab.recent = RecentFetch::Failed,
                        }
                        if std::mem::take(&mut tab.recent_catch_up) {
                            tab.recent = RecentFetch::Idle;
                            tab.fetch_recent(http, cx);
                        }
                        cx.notify();
                    });
                }
            });
        }));
    }

    /// Loads the recent messages again after a failure.
    pub fn retry_recent(&mut self, http: Arc<dyn HttpClient>, cx: &mut Context<Self>) {
        self.recent = RecentFetch::Retrying;
        self.fetch_recent(http, cx);
        cx.notify();
    }

    pub fn close(&mut self) {
        self.reconnected_task = None;
        self.recent_task = None;
        self.recent_catch_up = false;
        self.recent = RecentFetch::Idle;
        self.seventv_task = None;
        self.irc = None;
    }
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

/// A selectable format for the timestamp shown before each message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TimestampFormat {
    /// No timestamp is shown.
    Disabled,
    /// 24-hour clock, zero-padded: `09:05` (the default).
    #[default]
    HhMm,
    /// 24-hour clock, no leading zero: `9:05`.
    HMm,
    /// 24-hour clock with seconds, zero-padded: `09:05:07`.
    HhMmSs,
    /// 24-hour clock with seconds, no leading zero: `9:05:07`.
    HMmSs,
    /// 12-hour clock, zero-padded: `09:05 AM`.
    HhMmAmpm,
    /// 12-hour clock, no leading zero: `9:05 AM`.
    HMmAmpm,
    /// 12-hour clock with seconds, zero-padded: `09:05:07 AM`.
    HhMmSsAmpm,
    /// 12-hour clock with seconds, no leading zero: `9:05:07 AM`.
    HMmSsAmpm,
}

impl TimestampFormat {
    pub const ALL: [TimestampFormat; 9] = [
        TimestampFormat::Disabled,
        TimestampFormat::HhMm,
        TimestampFormat::HMm,
        TimestampFormat::HhMmSs,
        TimestampFormat::HMmSs,
        TimestampFormat::HhMmAmpm,
        TimestampFormat::HMmAmpm,
        TimestampFormat::HhMmSsAmpm,
        TimestampFormat::HMmSsAmpm,
    ];

    /// The label shown in the settings dropdown (also an example of the
    /// output, where a clock is involved).
    pub fn label(self) -> &'static str {
        match self {
            TimestampFormat::Disabled => "Disabled",
            TimestampFormat::HhMm => "HH:MM",
            TimestampFormat::HMm => "H:MM",
            TimestampFormat::HhMmSs => "HH:MM:SS",
            TimestampFormat::HMmSs => "H:MM:SS",
            TimestampFormat::HhMmAmpm => "HH:MM AM/PM",
            TimestampFormat::HMmAmpm => "H:MM AM/PM",
            TimestampFormat::HhMmSsAmpm => "HH:MM:SS AM/PM",
            TimestampFormat::HMmSsAmpm => "H:MM:SS AM/PM",
        }
    }

    /// The setting value of this format.
    pub fn key(self) -> &'static str {
        match self {
            TimestampFormat::Disabled => "off",
            TimestampFormat::HhMm => "hh_mm",
            TimestampFormat::HMm => "h_mm",
            TimestampFormat::HhMmSs => "hh_mm_ss",
            TimestampFormat::HMmSs => "h_mm_ss",
            TimestampFormat::HhMmAmpm => "hh_mm_ampm",
            TimestampFormat::HMmAmpm => "h_mm_ampm",
            TimestampFormat::HhMmSsAmpm => "hh_mm_ss_ampm",
            TimestampFormat::HMmSsAmpm => "h_mm_ss_ampm",
        }
    }

    /// Parses a setting value; unknown values fall back to the default.
    pub fn from_key(key: &str) -> TimestampFormat {
        Self::ALL
            .into_iter()
            .find(|f| f.key() == key)
            .unwrap_or_default()
    }

    /// The strftime pattern for this format (`None` when disabled).
    pub fn pattern(self) -> Option<&'static str> {
        match self {
            TimestampFormat::Disabled => None,
            TimestampFormat::HhMm => Some("%H:%M"),
            TimestampFormat::HMm => Some("%-H:%M"),
            TimestampFormat::HhMmSs => Some("%H:%M:%S"),
            TimestampFormat::HMmSs => Some("%-H:%M:%S"),
            TimestampFormat::HhMmAmpm => Some("%I:%M %p"),
            TimestampFormat::HMmAmpm => Some("%-I:%M %p"),
            TimestampFormat::HhMmSsAmpm => Some("%I:%M:%S %p"),
            TimestampFormat::HMmSsAmpm => Some("%-I:%M:%S %p"),
        }
    }
}

/// Local wall-clock time of a unix-millisecond timestamp formatted with the
/// strftime `pattern` (empty string when the timestamp is unknown or the
/// pattern is invalid).
pub fn format_time(ts_ms: u64, pattern: &str) -> String {
    if ts_ms == 0 {
        return String::new();
    }
    let secs = (ts_ms / 1000) as i64;
    let Ok(ts) = jiff::Timestamp::from_second(secs) else {
        return String::new();
    };
    let zoned = ts.to_zoned_datetime(jiff::tz::TimeZone::system());
    jiff::fmt::strtime::format(pattern, &zoned).unwrap_or_default()
}

/// Local wall-clock time of a unix-millisecond timestamp in the given
/// format (empty string when unknown or disabled).
pub fn format_time_with(ts_ms: u64, format: TimestampFormat) -> String {
    match format.pattern() {
        Some(pattern) => format_time(ts_ms, pattern),
        None => String::new(),
    }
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
        event: None,
        raid: false,
        source: msg.clone(),
    }
}

/// A bare line with just a sender and text, for showing a message that is no
/// longer among a tab's lines.
pub fn plain_line(id: &str, display_name: &str, text: &str) -> Line {
    let msg = ChatMessage {
        id: id.to_string(),
        ts: 0,
        login: display_name.to_lowercase(),
        user_id: String::new(),
        display_name: display_name.to_string(),
        color: None,
        text: text.to_string(),
        badges: Vec::new(),
        emotes: Vec::new(),
        reply: None,
        first_msg: false,
        action: false,
    };
    let mut line = to_line(&msg, &EmoteRegistry::default());
    line.fragments = vec![Fragment::Text(text.to_string())];
    line
}

/// Whether `notice` is one gift of a mass gift whose summary was seen, and not
/// a gift to us. Records the summaries in `batches`.
fn hidden_gift(
    batches: &mut std::collections::HashSet<String>,
    notice: &UserNotice,
    me: Option<&str>,
) -> bool {
    let Some(batch) = &notice.community_gift_id else {
        return false;
    };
    match notice.msg_id.as_str() {
        "submysterygift" | "anonsubmysterygift" => {
            batches.insert(batch.clone());
            false
        }
        "subgift" | "anonsubgift" => {
            let to_me = me
                .zip(notice.recipient.as_deref())
                .is_some_and(|(me, to)| me.eq_ignore_ascii_case(to));
            !to_me && batches.contains(batch)
        }
        _ => false,
    }
}

/// Dims the message `msg_id` and returns the text of its notice; `None` when it
/// is not among `lines`.
fn dim_message(lines: &mut [Rc<Line>], msg_id: &str) -> Option<String> {
    for line in lines.iter_mut() {
        if line.id == msg_id && !line.deleted {
            Rc::make_mut(line).deleted = true;
        }
    }
    deleted_notice(lines, msg_id)
}

/// Dims the messages a user (by id, or login when the id is unknown) sent up to
/// `ts`, the time of their ban or timeout: the recent messages repeat old ones,
/// after which the user may have written again. Returns the name to show.
fn dim_user(lines: &mut [Rc<Line>], login: &str, user_id: &str, ts: u64) -> String {
    let mut name = login.to_string();
    for line in lines {
        let same_user = if user_id.is_empty() {
            line.login.eq_ignore_ascii_case(login)
        } else {
            line.user_id == user_id
        };
        if !same_user {
            continue;
        }
        if !line.display_name.is_empty() {
            name.clone_from(&line.display_name);
        }
        if !line.deleted && (ts == 0 || line.ts <= ts) {
            Rc::make_mut(line).deleted = true;
        }
    }
    name
}

/// The time of a live event: `ts`, or now when Twitch sent none.
fn or_now(ts: u64) -> u64 {
    if ts == 0 { crate::time::now_ms() } else { ts }
}

/// Whether the notice of an event sent at `ts` is already among `lines`: the
/// recent messages fetched after a reconnect repeat events seen live.
fn notice_shown(lines: &[Rc<Line>], text: &str, ts: u64) -> bool {
    ts != 0
        && lines
            .iter()
            .any(|l| l.system && l.ts == ts && l.text == text)
}

fn deleted_notice(lines: &[Rc<Line>], msg_id: &str) -> Option<String> {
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

/// Formats a duration in seconds compactly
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

/// Groups the account's usable subscription emotes (the `subscriptions`
/// entries of `mine`, from Helix `/chat/emotes/user`) by the login of the
/// channel that owns them (`owner_id` resolved through `logins`). Each group
/// is `(login, emotes)`; emotes whose owner unknown get a group keyed by the
/// owner id (or `""`). Used by the emote panel's "My emotes" tab.
pub fn my_sub_emote_groups(
    mine: &[crate::twitch::Emote],
    logins: &std::collections::HashMap<String, String>,
) -> Vec<(String, Vec<crate::twitch::Emote>)> {
    let mut groups: Vec<(String, Vec<crate::twitch::Emote>)> = Vec::new();
    let mut index: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for e in mine.iter().filter(|e| e.emote_type == "subscriptions") {
        let login = logins
            .get(&e.owner_id)
            .cloned()
            .unwrap_or_else(|| e.owner_id.clone());
        match index.get(&login) {
            Some(&ix) => groups[ix].1.push(e.clone()),
            None => {
                index.insert(login.clone(), groups.len());
                groups.push((login, vec![e.clone()]));
            }
        }
    }
    // A stable order (the caller may reorder, e.g. putting the active
    // channel first).
    groups.sort_by_key(|(login, _)| login.to_lowercase());
    groups
}

/// The channel-scoped third-party emote sets (FFZ, BTTV, 7TV) cached on
/// disk for `broadcaster_id`: the channel's own emotes as used by chat.
pub fn channel_emote_sets(
    broadcaster_id: &str,
) -> (
    Vec<crate::emotes::Emote>,
    Vec<crate::emotes::Emote>,
    Vec<crate::emotes::Emote>,
) {
    cached_channel_third_party(broadcaster_id)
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

impl AccountEmotes {
    /// Fetches the account's Twitch emotes: `/chat/emotes/global` (which
    /// includes the legacy smiley emotes `/chat/emotes/user` omits) and
    /// `/chat/emotes/user` (every emote the account can use across all
    /// channels), then resolves the emote owners' ids to channel logins for
    /// tooltips and grouping.
    pub async fn load(helix: &Helix, user_id: &str) -> anyhow::Result<Self> {
        let (global, mine) =
            futures::join!(helix.global_emotes(), helix.user_emotes(user_id, None),);
        let mine = mine.unwrap_or_default();
        let owner_ids: Vec<String> = {
            let mut ids: Vec<String> = mine
                .iter()
                .filter(|e| e.emote_type != "globals")
                .map(|e| e.owner_id.clone())
                .filter(|id| !id.is_empty())
                .collect();
            ids.sort_unstable();
            ids.dedup();
            ids
        };
        let mine_logins = match helix.users_by_ids(&owner_ids).await {
            Ok(users) => users.into_iter().map(|(id, u)| (id, u.login)).collect(),
            Err(_) => std::collections::HashMap::new(),
        };
        Ok(Self {
            global: global.unwrap_or_default(),
            mine,
            mine_logins,
        })
    }
}

/// Waits between attempts to fetch recent messages after a failure.
const RECENT_RETRY_DELAYS_SECS: [u64; 4] = [1, 2, 4, 8];

/// Spawn the IRC connection and API loading for a tab. Returns a task that
/// feeds events into the entity.
pub fn start(
    tab: &Entity<ChatTab>,
    cx: &mut App,
    http: Arc<dyn HttpClient>,
    client_id: String,
    tokens: Option<Tokens>,
    login: Option<String>,
    account_emotes: AccountEmotesHandle,
) {
    tab.update(cx, |tab, cx| {
        let channel = tab.login.clone();
        let token = tokens.as_ref().map(|t| t.access_token.clone());
        let irc = IrcClient::connect(channel.clone(), token.clone(), login.clone());
        let events = irc.events.clone();
        let recent_http = http.clone();
        tab.irc = Some(irc);
        tab.connection = ConnectionState::Connecting;
        tab.reconnected_task = None;
        // Unless already under way. What is sent from now until the connection
        // is up is fetched then.
        tab.load_history(login.as_deref(), recent_http.clone(), cx);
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
            if let Some(account) = account_emotes.borrow().as_deref() {
                account.apply_to(&mut cached);
            }
            tab.set_registry(cached, cx);
        } else {
            let broadcaster_id = tab
                .broadcaster_id
                .clone()
                .or_else(|| crate::config::channel_id(&tab.login));
            let account_emotes = account_emotes.clone();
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
                                let account = account_emotes.borrow().clone();
                                tab.apply_account_emotes(account.as_deref(), cx);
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
                        "ffz_global.json"
                            | "bttv_global.json"
                            | "7tv_global.json"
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

                // Twitch native emotes for this channel and its badges. The
                // account-wide Twitch emotes come from the shared
                // `account_emotes` store instead of being fetched per tab.
                let (twitch_emotes, badges) = futures::join!(
                    async {
                        TwitchEmoteSets {
                            channel: helix
                                .channel_emotes(&broadcaster_id)
                                .await
                                .unwrap_or_default(),
                        }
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
                    crate::emotes::ffz::channel_emotes(&http, &broadcaster_id),
                    crate::emotes::bttv::channel_emotes(&http, &broadcaster_id),
                    crate::emotes::seventv::channel_emotes(&http, &broadcaster_id),
                    crate::emotes::ffz::global_emotes(&http),
                    crate::emotes::bttv::global_emotes(&http),
                    crate::emotes::seventv::global_emotes(&http),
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
                    crate::emotes::seventv::global_set_id(&http),
                    crate::emotes::seventv::channel_set_id(&http, &broadcaster_id),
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
                            use crate::twitch::TwitchEmoteScope;
                            registry.insert_emotes_scoped(
                                twitch_emotes.channel.clone(),
                                TwitchEmoteScope::Channel(channel.clone()),
                            );
                            // The account-wide Twitch emotes (globals and every
                            // emote the account can use across all channels) come
                            // from the shared store, not from a per-tab fetch.
                            // Read the latest store (it may have loaded while
                            // this channel's request was in flight).
                            let account = account_emotes.borrow().clone();
                            if let Some(account) = account.as_deref() {
                                account.apply_to(&mut registry);
                            }
                            tab.twitch_emotes = twitch_emotes;
                            for chunk in badges {
                                registry.insert_badges(chunk);
                            }
                            tab.set_registry(registry, cx);
                            tab.cached_third_party = sets;
                            tab.broadcaster_id = Some(broadcaster_id.clone());
                            let changed = crate::config::channel_id(&tab.login).as_deref()
                                != Some(broadcaster_id.as_str());
                            crate::config::remember_channel_id(&tab.login, &broadcaster_id);
                            if changed {
                                // Persist the remembered id (so the next start
                                // can load the channel's cached sets offline).
                                let mut config = crate::config::Config::read_file();
                                config
                                    .channel_ids
                                    .insert(tab.login.clone(), broadcaster_id.clone());
                                config.save();
                            }
                            cx.emit(ChatTabEvent::ChannelLoaded);
                            if !seven_sets.is_empty() && tab.seventv_task.is_none() {
                                let set_ids: Vec<String> =
                                    seven_sets.iter().map(|(id, _)| id.clone()).collect();
                                let updates = crate::emotes::seventv::connect_events(set_ids);
                                tab.seventv_task = Some(cx.spawn(async move |weak, cx| {
                                    while let Ok(update) = updates.recv().await {
                                        let cache_file =
                                            crate::emotes::seventv::cache_file_for_set(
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
                                let after_drop = tab.dropped;
                                tab.set_connected(cx);
                                tab.catch_up_recent(after_drop, recent_http.clone(), cx);
                                cx.notify();
                            }
                            IrcEvent::SelfState {
                                color,
                                badges,
                                subscriber,
                                emote_sets,
                            } => {
                                if let Some(subscriber) = subscriber {
                                    tab.subscribed = Some(subscriber);
                                }
                                if let Some(sets) = emote_sets
                                    && tab.my_emote_sets != sets
                                {
                                    tab.my_emote_sets = sets;
                                    tab.registry_version = tab.registry_version.wrapping_add(1);
                                }
                                if let Some(color) = color {
                                    tab.my_color = Some(color.clone());
                                    if let Some(me) = tab.me.clone() {
                                        tab.set_user_color(me, &color);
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
                                tab.dropped = true;
                                tab.reconnected_task = None;
                                tab.connection = ConnectionState::Disconnected(reason);
                                cx.notify();
                            }
                            IrcEvent::Message(msg) => {
                                if !msg.id.is_empty() && tab.announcement_ids.contains(&msg.id) {
                                    // Already rendered from EventSub.
                                    return;
                                }
                                tab.push_message(&msg, cx);
                            }
                            IrcEvent::Announcement(a) => {
                                if let Some(line) = tab.irc_announcement_line(&a) {
                                    tab.push_line(line, cx);
                                }
                            }
                            IrcEvent::UserNotice(notice) => {
                                if let Some(line) = tab.user_notice_line(&notice) {
                                    tab.notify_mention(&line, cx);
                                    tab.push_line(line, cx);
                                }
                            }
                            IrcEvent::ClearMsg { msg_id, ts } => {
                                if let Some(line) = tab.clear_message(&msg_id, or_now(ts)) {
                                    tab.push_line(line, cx);
                                }
                            }
                            IrcEvent::ClearChat {
                                login,
                                user_id,
                                duration,
                                ts,
                            } => {
                                if let Some(line) =
                                    tab.clear_user(&login, &user_id, duration, or_now(ts))
                                {
                                    tab.push_line(line, cx);
                                }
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
                                tab.push_system(text, crate::time::now_ms(), cx);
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
    use super::{
        Fragment, TimestampFormat, excess_lines, format_time, format_time_with, split_text_emotes,
    };
    use crate::twitch::EmoteRegistry;

    #[test]
    fn trims_to_the_limit_at_the_tail() {
        assert_eq!(excess_lines(100, 100, false), 0);
        assert_eq!(excess_lines(101, 100, false), 1);
        assert_eq!(excess_lines(200, 100, false), 100);
    }

    #[test]
    fn trims_in_chunks_while_scrolled_up() {
        assert_eq!(excess_lines(101, 100, true), 0);
        assert_eq!(excess_lines(200, 100, true), 0);
        assert_eq!(excess_lines(201, 100, true), 26);
        assert_eq!(excess_lines(3, 1, true), 2);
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
    fn format_time_is_hh_mm_with_leading_zeros() {
        assert_eq!(format_time(0, "%H:%M"), "");
        let s = format_time(1_700_000_000_000, "%H:%M");
        assert_eq!(s.len(), 5);
        assert_eq!(&s[2..3], ":");
        assert!(s[..2].chars().all(|c| c.is_ascii_digit()));
        assert!(s[3..].chars().all(|c| c.is_ascii_digit()));
    }

    #[test]
    fn timestamp_format_shapes() {
        // A timestamp at a known local wall-clock time is hard to pin down
        // across zones; instead check the shape produced by each pattern.
        let ts = 1_700_000_000_000;
        let hh_mm = format_time(ts, "%H:%M");
        assert_eq!(hh_mm.len(), 5);
        // Seconds appended for the `:ss` variants.
        let ss = format_time(ts, "%H:%M:%S");
        assert_eq!(ss.len(), 8);
        assert!(ss.starts_with(&hh_mm));
        // 12-hour variants end in AM or PM and have the same minutes.
        let ampm = format_time(ts, "%I:%M %p");
        assert!(ampm.ends_with(" AM") || ampm.ends_with(" PM"));
        assert_eq!(&ampm[3..5], &hh_mm[3..5]);
        // No-leading-zero variants drop the first digit when the hour is
        // single-digit; otherwise they match the padded ones.
        let h_mm = format_time(ts, "%-H:%M");
        assert!(h_mm == hh_mm || h_mm.len() == hh_mm.len() - 1);
        let h_ampm = format_time(ts, "%-I:%M %p");
        assert!(h_ampm == ampm || h_ampm.len() == ampm.len() - 1);
    }

    #[test]
    fn disabled_format_outputs_nothing() {
        assert!(format_time_with(1_700_000_000_000, TimestampFormat::Disabled).is_empty());
        assert!(format_time_with(0, TimestampFormat::HhMm).is_empty());
        assert!(!format_time_with(1_700_000_000_000, TimestampFormat::HhMm).is_empty());
    }

    #[test]
    fn format_keys_round_trip() {
        for f in TimestampFormat::ALL {
            assert_eq!(TimestampFormat::from_key(f.key()), f);
        }
        assert_eq!(TimestampFormat::from_key("bogus"), TimestampFormat::HhMm);
        assert_eq!(TimestampFormat::from_key("off"), TimestampFormat::Disabled);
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
            vec![crate::twitch::Emote {
                id: "25".into(),
                name: "Kappa".into(),
                images: crate::twitch::EmoteImages {
                    url_2x: "https://static-cdn.jtvnw.net/emoticons/v2/25/default/dark/2.0".into(),
                },
                emote_type: String::new(),
                owner_id: String::new(),
            }],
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
            vec![crate::twitch::Emote {
                id: "25".into(),
                name: "Kappa".into(),
                images: crate::twitch::EmoteImages {
                    url_2x: "https://static-cdn.jtvnw.net/emoticons/v2/25/default/dark/2.0".into(),
                },
                emote_type: String::new(),
                owner_id: String::new(),
            }],
            TwitchEmoteScope::Global,
        );
        registry.insert_emotes_scoped(
            vec![crate::twitch::Emote {
                id: "99".into(),
                name: "subhype".into(),
                images: crate::twitch::EmoteImages {
                    url_2x: "https://static-cdn.jtvnw.net/emoticons/v2/99/default/dark/2.0".into(),
                },
                emote_type: "subscriptions".into(),
                owner_id: String::new(),
            }],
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

    #[test]
    fn my_sub_emote_groups_groups_by_owner_login() {
        fn emote(name: &str, kind: &str, owner: &str) -> crate::twitch::Emote {
            crate::twitch::Emote {
                id: name.into(),
                name: name.into(),
                images: crate::twitch::EmoteImages {
                    url_2x: String::new(),
                },
                emote_type: kind.into(),
                owner_id: owner.into(),
            }
        }
        let mine = vec![
            emote("subA", "subscriptions", "100"),
            emote("subB", "subscriptions", "200"),
            emote("subC", "subscriptions", "100"),
            emote("global", "globals", ""),
            emote("follower", "follower", "200"),
        ];
        let logins: std::collections::HashMap<String, String> = [
            ("100".to_string(), "alpha".to_string()),
            ("200".to_string(), "beta".to_string()),
        ]
        .into_iter()
        .collect();
        let groups = super::my_sub_emote_groups(&mine, &logins);
        let summary: Vec<(String, Vec<String>)> = groups
            .into_iter()
            .map(|(login, es)| (login, es.into_iter().map(|e| e.name).collect()))
            .collect();
        assert_eq!(
            summary,
            vec![
                (
                    "alpha".to_string(),
                    vec!["subA".to_string(), "subC".to_string()]
                ),
                ("beta".to_string(), vec!["subB".to_string()]),
            ]
        );
    }

    fn line(id: &str, user_id: &str, ts: u64) -> std::rc::Rc<super::Line> {
        let mut line = super::plain_line(id, "Bob", "hi");
        line.user_id = user_id.into();
        line.ts = ts;
        line.into()
    }

    #[test]
    fn a_timeout_dims_only_earlier_messages() {
        let mut lines = vec![line("a", "1", 10), line("b", "2", 11), line("c", "1", 30)];
        assert_eq!(super::dim_user(&mut lines, "bob", "1", 20), "Bob");
        let dimmed: Vec<bool> = lines.iter().map(|l| l.deleted).collect();
        assert_eq!(dimmed, [true, false, false]);
    }

    #[test]
    fn a_mass_gift_shows_its_summary_and_our_gift() {
        let notice = |msg_id: &str, batch: &str, to: &str| {
            let raw = format!(
                "@msg-id={msg_id};login=bob;msg-param-community-gift-id={batch};msg-param-recipient-user-name={to};system-msg=gift :tmi.twitch.tv USERNOTICE #chan"
            );
            match crate::twitch::irc::handle_line(&raw) {
                Some(crate::twitch::irc::IrcEvent::UserNotice(notice)) => notice,
                other => panic!("unexpected: {other:?}"),
            }
        };
        let mut batches = std::collections::HashSet::new();
        let mut hidden = |msg_id, batch, to| {
            super::hidden_gift(&mut batches, &notice(msg_id, batch, to), Some("me"))
        };
        assert!(!hidden("submysterygift", "1", ""));
        assert!(hidden("subgift", "1", "amy"));
        assert!(!hidden("subgift", "1", "me"));
        // A single gift: no summary was seen for its id.
        assert!(!hidden("subgift", "2", "amy"));
    }

    #[test]
    fn a_repeated_notice_is_recognised() {
        let mut lines = vec![line("a", "1", 10)];
        let text = super::dim_message(&mut lines, "a").unwrap();
        assert!(lines[0].deleted);
        assert!(!super::notice_shown(&lines, &text, 20));
        let mut notice = super::plain_line("", "", &text);
        (notice.system, notice.ts) = (true, 20);
        lines.push(notice.into());
        assert!(super::notice_shown(&lines, &text, 20));
        assert!(!super::notice_shown(&lines, &text, 21));
        assert!(super::dim_message(&mut lines, "unknown").is_none());
    }
}
