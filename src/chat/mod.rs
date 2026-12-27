//! A single chat channel tab: IRC connection, message log, emote/badge data.

mod session;

use purrly_core::chat::{emote_sets, fragments, line, names, recent, sent_history, timestamp};

pub use emote_sets::{
    AccountEmotes, AccountEmotesHandle, channel_emote_sets, global_registry, my_sub_emote_groups,
};
pub use fragments::{Fragment, build_fragments, emotes_with_codes, text_emotes};
pub use line::{AutoModInfo, AutoModStatus, Line, ReplyRef, ReplyTarget, plain_line};
pub use names::NameStyle;
pub use session::{fetch_global_sets, global_sets_refreshed, start};
pub use timestamp::{TimestampFormat, format_time_with};

use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::message_scroller::MessageScrollerState;
use gpui_kit::http_client::HttpClient;
use gpui_kit::*;

use crate::bounded::BoundedMap;
use crate::twitch::EmoteRegistry;
use crate::twitch::irc::{Announcement, ChatMessage, IrcClient, IrcEvent, UserNotice};
use emote_sets::{CachedSets, TwitchEmoteSets, replace_third_party};
use line::{
    dim_all, dim_message, dim_user, hidden_gift, is_deleted, live_notice, mark_lines_for,
    moderation_notice, notice_shown, own_or_mention, to_line,
};
use recent::RecentMessages;
use sent_history::SentHistory;

/// The colour a user chose; `None` when malformed.
pub fn parse_color(hex: &str) -> Option<Hsla> {
    line::parse_color(hex).map(|rgb| gpui_kit::rgb(rgb).into())
}

/// Maximum number of chat lines kept per tab (older lines are dropped):
/// the configured scrollback length.
fn max_lines() -> usize {
    crate::config::settings().scrollback_lines.max(1)
}

/// Estimated height of a chat row not laid out yet, so the scrollbar is sized
/// for the whole history instead of growing as rows are measured: one line of
/// text, the row's padding and the gap above it.
fn estimated_row_height() -> gpui_kit::Pixels {
    let settings = crate::config::settings();
    gpui_kit::px(settings.line_height() + 2.0 * settings.message_padding() + settings.message_gap())
}

/// Somebody who wrote in the channel.
pub struct Sender {
    pub display_name: String,
    pub login: String,
}

/// Puts the sender called `display_name` first in `senders`, which holds each
/// once and `max` at most.
fn move_to_front(senders: &mut Vec<Sender>, display_name: &str, login: &str, max: usize) {
    match senders.iter().position(|s| s.display_name == display_name) {
        Some(ix) => senders[..=ix].rotate_right(1),
        None => {
            let (display_name, login) = (display_name.to_string(), login.to_string());
            senders.insert(
                0,
                Sender {
                    display_name,
                    login,
                },
            );
            senders.truncate(max);
        }
    }
}

/// The login of the sender with the localized display name `name` (such as a
/// Japanese one), in any case. Other names are the login already.
fn login_of<'a>(senders: &'a [Sender], name: &str) -> Option<&'a str> {
    if name.is_ascii() {
        return None;
    }
    let name = name.to_lowercase();
    senders
        .iter()
        .find(|s| s.display_name.to_lowercase() == name)
        .map(|s| s.login.as_str())
        .filter(|login| !login.is_empty())
}

/// Adds a line inserted at `pos` to the positions of those inserted before it,
/// which it may have moved.
fn note_insertion(inserted: &mut Vec<usize>, pos: usize) {
    for earlier in inserted.iter_mut().filter(|earlier| **earlier >= pos) {
        *earlier += 1;
    }
    inserted.push(pos);
}

/// The ranges of lines inserted at `positions` that lie between the first
/// `shown` of the others, in order. Those after them are left out.
fn shown_runs(mut positions: Vec<usize>, mut shown: usize) -> Vec<std::ops::Range<usize>> {
    positions.sort_unstable();
    let mut runs: Vec<std::ops::Range<usize>> = Vec::new();
    for pos in positions {
        match runs.last_mut() {
            Some(run) if run.end == pos => run.end += 1,
            _ if pos < shown => runs.push(pos..pos + 1),
            _ => break,
        }
        shown += 1;
    }
    runs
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
    /// The chat connection is back after a drop.
    Reconnected,
    /// Our moderator/broadcaster status in this channel became known (from
    /// USERSTATE or our own echoed message), or we became a moderator: AutoMod
    /// can be subscribed to.
    RoleKnown,
    /// Chat can't be joined with this access token: it expired, or Twitch
    /// refused it. It must be refreshed or the user signed in again.
    AuthFailed(String),
    /// Chat's copy of a whisper, with its emotes. Every tab emits it.
    Whisper(Rc<ChatMessage>),
}

impl EventEmitter<ChatTabEvent> for ChatTab {}

/// The ids of the users the signed-in account blocked, whose messages no tab
/// shows.
#[derive(Default)]
pub struct BlockedUsers(pub std::collections::HashSet<String>);

impl Global for BlockedUsers {}

pub fn is_blocked(user_id: &str, cx: &gpui_kit::App) -> bool {
    cx.try_global::<BlockedUsers>()
        .is_some_and(|blocked| blocked.0.contains(user_id))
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

impl ConnectionState {
    fn is_up(&self) -> bool {
        matches!(self, Self::Connected | Self::Reconnected)
    }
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

/// How many ids of mass gifts are remembered.
const MAX_REMEMBERED_IDS: usize = 500;

/// How many user colours are kept at least.
const MIN_USER_COLORS: usize = 2000;

/// How long the "Reconnected" state is shown.
const RECONNECTED_NOTICE: std::time::Duration = std::time::Duration::from_secs(2);

pub struct ChatTab {
    pub login: String,
    pub broadcaster_id: Option<String>,
    /// Twitch answered that it has no user with this login. It says the same of
    /// a suspended one.
    pub user_missing: bool,
    pub connection: ConnectionState,
    /// The connection was lost and has not come back yet.
    dropped: bool,
    /// A message was not sent because the connection was down.
    pub unsent: bool,
    pub recent: RecentFetch,
    /// Clears the "Reconnected" state; dropping it cancels the timer.
    reconnected_task: Option<Task<()>>,
    /// Shared with what is being drawn; changed through `Rc::make_mut`.
    pub lines: Vec<Rc<Line>>,
    /// Stream index of `lines[0]`: how many lines have been dropped from the
    /// front of the transcript so far. Keeps a line's position (and so the
    /// alternating row background derived from it) fixed while the scrollback
    /// limit trims older lines.
    pub line_base: usize,
    /// Who wrote in this channel, most recent first.
    pub senders: Vec<Sender>,
    /// Chat colours of users seen in this channel (and our own), keyed by
    /// lowercase login or display name.
    pub user_colors: Rc<std::collections::HashMap<String, String>>,
    /// The number of colours at which those no longer needed are dropped.
    max_user_colors: usize,
    pub registry: Arc<EmoteRegistry>,
    /// The third-party emote sets were loaded, from disk or fresh.
    sets_loaded: bool,
    /// Task reading those sets from disk; replacing it reads them again.
    sets_task: Option<Task<()>>,
    /// The account's Twitch emotes, shared by the tabs.
    account_emotes: AccountEmotesHandle,
    /// Mass gifts whose summary is shown, to leave out their single gifts.
    gift_batches: BoundedMap<String, ()>,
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
    /// What was sent from the message box while this tab was active.
    pub sent_history: SentHistory,
    /// Our channel role became known (USERSTATE badges or an own message).
    role_known: bool,
    irc: Option<IrcClient>,
    /// Task applying the events of `irc`; dropped with it, so that nothing of
    /// an earlier connection is applied after a reconnect.
    events_task: Option<Task<()>>,
    /// Task loading the channel's id, emotes and badges, retried until it
    /// succeeds; replacing or dropping it cancels the previous one.
    load_task: Option<Task<()>>,
    /// Task forwarding live 7TV emote-set updates into the tab.
    seventv_task: Option<gpui_kit::Task<()>>,
    /// What it follows, each with the file of its emotes.
    seven_topics: Vec<(crate::emotes::seventv::Topic, String)>,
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
    /// Whether the channel is live (Helix `/streams`), `None` until known.
    live: Option<bool>,
    pub scroller: Entity<MessageScrollerState>,
    /// [`crate::images::preview::layout_state`] the rows were last measured at.
    pub previews_seen: crate::images::preview::LayoutState,
    /// The settings the measured rows were laid out with.
    pub layout_seen: crate::config::RowLayout,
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
            user_missing: false,
            connection: ConnectionState::Connecting,
            dropped: false,
            unsent: false,
            recent: RecentFetch::Idle,
            reconnected_task: None,
            lines: Vec::new(),
            line_base: 0,
            senders: Vec::new(),
            user_colors: Default::default(),
            max_user_colors: MIN_USER_COLORS,
            registry: Arc::default(),
            sets_loaded: false,
            sets_task: None,
            account_emotes: Default::default(),
            gift_batches: BoundedMap::new(MAX_REMEMBERED_IDS),
            me: None,
            my_color: None,
            my_badges: Vec::new(),
            last_sent_message: None,
            sent_history: SentHistory::default(),
            role_known: false,
            irc: None,
            events_task: None,
            load_task: None,
            seventv_task: None,
            seven_topics: Vec::new(),
            refresh_task: None,
            recent_task: None,
            recent_catch_up: false,
            recent_newest: None,
            reply_target: None,
            scroller_stale: false,
            unread_mentions: false,
            live: None,
            version: 0,
            registry_version: 0,
            twitch_emotes: TwitchEmoteSets::default(),
            subscribed: None,
            my_emote_sets: Vec::new(),
            scroller,
            previews_seen: Default::default(),
            layout_seen: crate::config::settings().row_layout(),
        }
    }

    /// Whether messages can be sent now: the channel's connection is up.
    pub fn is_connected(&self) -> bool {
        self.irc.is_some() && self.connection.is_up()
    }

    /// Returns whether the message was sent; see [`Self::refuse_unless_connected`].
    pub fn send(&mut self, text: &str, cx: &mut Context<Self>) -> bool {
        if self.refuse_unless_connected(cx) {
            return false;
        }
        let text = self.prepare_outgoing(text);
        if let Some(irc) = &self.irc {
            irc.send(text.clone());
        }
        // Only real chat messages are remembered for the unique-chat nudge:
        // a moderation command (`/ban`, `/timeout`) is not a chat message and
        // must not become the one a later repeat is compared to.
        if Self::is_chat_message(&text) {
            self.last_sent_message = Some(text);
        }
        true
    }

    /// Without a connection a message would be lost, so it is refused, and the
    /// status bar says so.
    fn refuse_unless_connected(&mut self, cx: &mut Context<Self>) -> bool {
        let refused = !self.is_connected();
        if refused {
            self.unsent = true;
            cx.notify();
        }
        refused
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
    /// IRC): `/me` counts, `/ban` does not.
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

    /// Whether this is the signed-in user's own channel.
    pub fn is_broadcaster(&self) -> bool {
        self.my_badges.iter().any(|(set, _)| set == "broadcaster")
    }

    /// Whether our channel role (moderator / broadcaster or not) is known:
    /// our badges arrived via USERSTATE, or a message of ours (sent from
    /// anywhere, including another device) came back with its badges.
    pub fn role_known(&self) -> bool {
        self.role_known
    }

    /// Whether the channel is known to be live: drives the tab's live dot.
    pub fn is_live(&self) -> bool {
        self.live == Some(true)
    }

    /// Marks the channel live or offline, with a notice in chat when that
    /// changed since the last check. Returns whether it did.
    pub fn set_live(&mut self, live: bool, cx: &mut Context<Self>) -> bool {
        let before = self.live.replace(live);
        if before == Some(live) {
            return false;
        }
        cx.notify();
        let notice = live_notice(&self.login, before, live);
        let changed = notice.is_some();
        if let Some(notice) = notice {
            self.add_notice(notice, cx);
        }
        changed
    }

    /// Forgets whether the channel is live: it can no longer be checked.
    pub fn clear_live(&mut self, cx: &mut Context<Self>) {
        if self.live.take().is_some() {
            cx.notify();
        }
    }

    /// Whether the message being replied to was deleted. Twitch drops such a
    /// reply without reporting an error, so it must not be sent.
    pub fn reply_target_deleted(&self) -> bool {
        self.reply_target
            .as_ref()
            .is_some_and(|target| is_deleted(&self.lines, &target.id))
    }

    /// Sends `text` as a reply to the message with id `reply_to`.
    pub fn send_reply(&mut self, text: &str, reply_to: &str, cx: &mut Context<Self>) -> bool {
        if self.refuse_unless_connected(cx) {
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

    /// Remembers a sender: their colour for mentions of them, and their name
    /// for autocomplete, which offers who wrote last first.
    fn record_sender(&mut self, login: &str, display_name: &str, color: Option<&str>) {
        if let Some(color) = color.filter(|c| !c.is_empty()) {
            for name in [login, display_name] {
                if !name.is_empty() {
                    self.set_user_color(name.to_lowercase(), color);
                }
            }
        }
        if !display_name.is_empty() {
            move_to_front(&mut self.senders, display_name, login, 500);
        }
    }

    /// See [`login_of`].
    pub fn login_of(&self, name: &str) -> Option<&str> {
        login_of(&self.senders, name)
    }

    fn set_user_color(&mut self, name: String, color: &str) {
        if self.user_colors.get(&name).map(String::as_str) != Some(color) {
            if self.user_colors.len() >= self.max_user_colors {
                self.drop_unused_colors();
            }
            Rc::make_mut(&mut self.user_colors).insert(name, color.to_string());
        }
    }

    /// Drops the colours of users no longer seen in the chat: not in the loaded
    /// messages, nor among the names offered while typing.
    fn drop_unused_colors(&mut self) {
        let mut used: std::collections::HashSet<String> = self.me.iter().cloned().collect();
        for sender in &self.senders {
            used.insert(sender.login.to_lowercase());
            used.insert(sender.display_name.to_lowercase());
        }
        for line in &self.lines {
            used.insert(line.source.login.to_lowercase());
            used.insert(line.source.display_name.to_lowercase());
        }
        Rc::make_mut(&mut self.user_colors).retain(|name, _| used.contains(name));
        // Not again until as many more were added.
        self.max_user_colors = (self.user_colors.len() * 2).max(MIN_USER_COLORS);
    }

    /// Builds a display line for a message, with own/mention flags set.
    fn build_line(&mut self, msg: &ChatMessage) -> Line {
        let mut line = to_line(msg, &self.registry);
        (line.own, line.mentions_me) = own_or_mention(msg, self.me.as_deref());
        line
    }

    /// Renders the lines again that look different since the registry was
    /// `before`.
    fn registry_changed(&mut self, before: &EmoteRegistry, cx: &mut Context<Self>) {
        self.registry_version = self.registry_version.wrapping_add(1);
        let changes = self.registry.changes_since(before);
        self.render_again(|line| changes.affect(&line.source), cx);
    }

    /// Renders all messages again, after the emoji list was loaded: those built
    /// before it show emoji as plain text.
    pub fn emoji_loaded(&mut self, cx: &mut Context<Self>) {
        self.render_again(|line| !line.system, cx);
    }

    fn render_again(&mut self, changed: impl Fn(&Line) -> bool, cx: &mut Context<Self>) {
        let mut rendered_any = false;
        for line in &mut self.lines {
            if !changed(line) {
                continue;
            }
            let line = Rc::make_mut(line);
            let rendered = to_line(&line.source, &self.registry);
            line.badges = rendered.badges;
            line.fragments = rendered.fragments;
            rendered_any = true;
        }
        if rendered_any {
            self.version = self.version.wrapping_add(1);
        }
        cx.notify();
    }

    /// Replaces the third-party emotes with those of `sets`, so that emotes
    /// missing from them stop working, and adds the badges. The Twitch emotes come from this
    /// channel's own set and the account's shared emotes.
    fn install_sets(&mut self, sets: CachedSets, cx: &mut Context<Self>) {
        let before = self.registry.clone();
        let registry = Arc::make_mut(&mut self.registry);
        replace_third_party(registry, sets.emotes);
        registry.set_subscribers(sets.subscribers);
        registry.insert_badges(sets.badges);
        self.sets_loaded = true;
        let account = self.account_emotes.borrow().clone();
        self.replace_twitch_emotes(account.as_deref());
        self.registry_changed(&before, cx);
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
        let before = self.registry.clone();
        self.replace_twitch_emotes(account);
        self.registry_changed(&before, cx);
    }

    fn replace_twitch_emotes(&mut self, account: Option<&AccountEmotes>) {
        use crate::twitch::TwitchEmoteScope;
        let registry = Arc::make_mut(&mut self.registry);
        registry.remove_twitch_emotes();
        registry.insert_emotes_scoped(
            self.twitch_emotes.channel.clone(),
            TwitchEmoteScope::Channel(self.login.clone()),
        );
        if let Some(account) = account {
            account.apply_to(registry);
        }
    }

    /// The Twitch emotes known here by a name in `names`, as (name, id): the
    /// channel's own, and any that somebody wrote in it.
    pub fn twitch_emote_ids(&self, names: &HashSet<&str>) -> Vec<(String, String)> {
        let own = self.twitch_emotes.channel.iter();
        let own = own.map(|emote| (emote.name.clone(), emote.id.clone()));
        let written = self.lines.iter().flat_map(|line| {
            let message = &line.source;
            message.emotes.iter().filter_map(|(id, ranges)| {
                let (start, end) = *ranges.first()?;
                let length = (end + 1).checked_sub(start)?;
                let name = message.text.chars().skip(start).take(length).collect();
                Some((name, id.clone()))
            })
        });
        own.chain(written)
            .filter(|(name, _)| names.contains(name.as_str()))
            .collect()
    }

    /// Applies a live 7TV emote-set update: adds, removes or renames the
    /// emotes in the registry, and re-renders the transcript.
    pub fn apply_seventv_update(
        &mut self,
        update: &crate::emotes::seventv::SetUpdate,
        cx: &mut Context<Self>,
    ) {
        use crate::emotes::seventv::SetChange;
        let before = self.registry.clone();
        let registry = Arc::make_mut(&mut self.registry);
        let mut notices = Vec::new();
        for change in &update.changes {
            match change {
                SetChange::Added(emote) => {
                    registry.upsert_third_party(emote.clone());
                    notices.push(format!("Emote \"{}\" added", emote.name));
                }
                SetChange::Removed { id, name } => {
                    registry.remove_third_party_emote(id, name);
                    notices.push(format!("Emote \"{name}\" removed"));
                }
                SetChange::Updated {
                    id,
                    old_name,
                    emote,
                } => {
                    registry.remove_third_party_emote(id, old_name);
                    registry.upsert_third_party(emote.clone());
                    notices.push(if *old_name == emote.name {
                        format!("Emote \"{old_name}\" changed")
                    } else {
                        format!("Emote \"{old_name}\" renamed to \"{}\"", emote.name)
                    });
                }
            }
        }
        // An emote that is gone may have hidden another one with its name. And
        // the sets being read may be from before the update.
        let hidden = update
            .changes
            .iter()
            .any(|change| !matches!(change, SetChange::Added(_)));
        if hidden || self.sets_task.is_some() {
            self.reload_sets(cx);
        }
        self.registry_changed(&before, cx);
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
    fn merge_recent(&mut self, recent: RecentMessages, cx: &mut Context<Self>) {
        let current = recent.is_current(&self.registry);
        let existing: std::collections::HashSet<String> = self
            .lines
            .iter()
            .map(|l| l.id.clone())
            .filter(|id| !id.is_empty())
            .collect();
        // Where the new lines are now, for the scroller.
        let mut inserted: Vec<usize> = Vec::new();
        // Insert a line in timestamp order (after the last line not newer).
        let mut insert_at = |lines: &mut Vec<Rc<Line>>, line: Line| {
            let pos = lines
                .iter()
                .rposition(|l| l.ts == 0 || l.ts <= line.ts)
                .map(|i| i + 1)
                .unwrap_or(0);
            lines.insert(pos, Rc::new(line));
            note_insertion(&mut inserted, pos);
        };
        let mut merged_ids = existing;
        for (event, prepared) in recent.events {
            match event {
                IrcEvent::Message(msg) if is_blocked(&msg.user_id, cx) => {}
                IrcEvent::Announcement(a) if is_blocked(&a.message.user_id, cx) => {}
                IrcEvent::UserNotice(notice) if is_blocked(&notice.message.user_id, cx) => {}
                IrcEvent::Message(msg) => {
                    if !msg.id.is_empty() && merged_ids.contains(&msg.id) {
                        continue;
                    }
                    if !msg.id.is_empty() {
                        merged_ids.insert(msg.id.clone());
                    }
                    self.record_sender(&msg.login, &msg.display_name, msg.color.as_deref());
                    let mut line = prepared
                        .filter(|_| current)
                        .unwrap_or_else(|| to_line(&msg, &self.registry));
                    (line.own, line.mentions_me) = own_or_mention(&msg, self.me.as_deref());
                    insert_at(&mut self.lines, line);
                }
                IrcEvent::Announcement(a) => {
                    if let Some(line) = self.announcement_line(&a) {
                        merged_ids.insert(a.message.id);
                        insert_at(&mut self.lines, line);
                    }
                }
                IrcEvent::UserNotice(notice) => {
                    if let Some(line) = self.user_notice_line(&notice) {
                        merged_ids.insert(line.id.clone());
                        insert_at(&mut self.lines, line);
                    }
                }
                IrcEvent::ClearMsg { msg_id, ts } => {
                    if let Some(line) = self.clear_message(&msg_id, ts) {
                        insert_at(&mut self.lines, line);
                    }
                }
                IrcEvent::ClearChat {
                    login,
                    user_id,
                    duration,
                    ts,
                } => {
                    if let Some(line) = self.clear_user(&login, &user_id, duration, ts) {
                        insert_at(&mut self.lines, line);
                    }
                }
                IrcEvent::ClearAll { ts } => {
                    if let Some(line) = self.clear_all(ts) {
                        insert_at(&mut self.lines, line);
                    }
                }
                _ => {}
            }
        }
        if inserted.is_empty() {
            return;
        }
        self.version = self.version.wrapping_add(1);
        self.scroller_inserted_lines(inserted, cx);
        cx.notify();
    }

    /// Updates the virtual list for lines inserted at `positions` of `lines`.
    /// One that follows the tail shows the newest message again; otherwise the
    /// message being read stays where it is.
    fn scroller_inserted_lines(&mut self, positions: Vec<usize>, cx: &mut Context<Self>) {
        let suppressed = autoscroll_suppressed();
        // The rows shown address `lines` by position, also while the update is
        // held back, so rows between them are added in any case.
        if suppressed || !self.scroller.read(cx).is_following_tail() {
            self.scroller.update(cx, |scroller, cx| {
                for run in shown_runs(positions, scroller.item_count()) {
                    scroller.splice(run.start..run.start, run.len(), cx);
                }
            });
        }
        // What is left goes to the end.
        self.mark_scroller_stale();
        if !suppressed {
            self.flush_scroller(cx);
        }
    }

    /// Marks the scroller as needing to catch up once the modifier is
    /// released.
    fn mark_scroller_stale(&mut self) {
        self.scroller_stale = true;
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

    /// Removes the messages of blocked users. Those held by AutoMod stay, for
    /// moderators to decide on.
    pub fn hide_blocked_users(&mut self, cx: &mut Context<Self>) {
        let hidden: Vec<usize> = (0..self.lines.len())
            .filter(|&ix| {
                let line = &self.lines[ix];
                line.automod.is_none() && is_blocked(&line.user_id, cx)
            })
            .collect();
        if hidden.is_empty() {
            return;
        }
        // Back to front, so that the positions stay right.
        for &ix in hidden.iter().rev() {
            self.lines.remove(ix);
        }
        self.scroller.update(cx, |scroller, cx| {
            for &ix in hidden.iter().rev() {
                // Lines that arrived while it was held back are not in it yet.
                if ix < scroller.item_count() {
                    scroller.splice(ix..ix + 1, 0, cx);
                }
            }
        });
        self.version = self.version.wrapping_add(1);
        cx.notify();
    }

    /// Appends a chat line and updates the virtual list accordingly.
    fn push_message(&mut self, msg: &ChatMessage, cx: &mut Context<Self>) {
        if is_blocked(&msg.user_id, cx) {
            return;
        }
        self.record_sender(&msg.login, &msg.display_name, msg.color.as_deref());
        let line = self.build_line(msg);
        self.notify_mention(&line, cx);
        if line.own && !self.role_known {
            self.role_known = true;
            cx.emit(ChatTabEvent::RoleKnown);
        }
        // Loaded with the recent messages before it arrived here. A message
        // held by AutoMod is shown again when it was allowed.
        let same = |l: &Rc<Line>| l.id == msg.id && l.automod.is_none();
        if !msg.id.is_empty() && self.lines.iter().rev().any(same) {
            cx.notify();
            return;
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

    /// Appends a built line, trimming the history and updating the scroller.
    fn push_line(&mut self, line: Line, cx: &mut Context<Self>) {
        self.lines.push(Rc::new(line));
        self.version = self.version.wrapping_add(1);
        self.scroller_added_line(cx);
        cx.notify();
    }

    /// The line for an announcement, live or from the recent messages; `None`
    /// when it is already shown.
    fn announcement_line(&mut self, announcement: &Announcement) -> Option<Line> {
        let msg = &announcement.message;
        if !msg.id.is_empty() && self.lines.iter().any(|l| l.id == msg.id) {
            return None;
        }
        self.record_sender(&msg.login, &msg.display_name, msg.color.as_deref());
        let mut line = self.build_line(msg);
        line.announcement = Some(announcement.color.clone());
        Some(line)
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

    /// Dims all messages after the chat was cleared and returns the notice line
    /// to add; `None` when it is already shown.
    fn clear_all(&mut self, ts: u64) -> Option<Line> {
        dim_all(&mut self.lines, ts);
        let text = "The chat was cleared by a moderator.";
        (!notice_shown(&self.lines, text, ts)).then(|| self.system_line(text.into(), ts))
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

    /// Whether the tab is connected, or connecting, with this access token.
    pub fn uses_token(&self, token: &str) -> bool {
        self.irc.as_ref().is_some_and(|irc| irc.uses_token(token))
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
        let me = login.map(str::to_lowercase);
        if self.me != me {
            // The role was that of the previous account.
            self.my_badges.clear();
            self.role_known = false;
            self.my_color = None;
            self.subscribed = None;
            self.my_emote_sets.clear();
            self.registry_version = self.registry_version.wrapping_add(1);
            self.unread_mentions = false;
            mark_lines_for(&mut self.lines, me.as_deref());
            self.version = self.version.wrapping_add(1);
            cx.notify();
        }
        self.me = me;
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
            let lines = try_a_few_times(
                || crate::twitch::recent::fetch(&http, &channel, newest),
                &RECENT_RETRY_DELAYS,
            )
            .await;
            let registry = cx.update(|cx| {
                let tab = weak_tab.upgrade()?;
                Some(tab.read(cx).registry.clone())
            });
            let Some(registry) = registry else { return };
            let recent = match lines {
                Some(lines) => {
                    let prepare = move || RecentMessages::prepare(&lines, registry);
                    Some(smol::unblock(prepare).await)
                }
                None => None,
            };
            cx.update(|cx| {
                if let Some(tab) = weak_tab.upgrade() {
                    tab.update(cx, |tab, cx| {
                        tab.recent_task = None;
                        match recent {
                            Some(recent) => {
                                tab.recent = RecentFetch::Idle;
                                tab.recent_newest = recent.newest.max(tab.recent_newest);
                                tab.merge_recent(recent, cx);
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
        self.load_task = None;
        self.sets_task = None;
        self.seventv_task = None;
        self.seven_topics.clear();
        self.irc = None;
        self.events_task = None;
    }
}

/// Waits between attempts to fetch recent messages after a failure.
const RECENT_RETRY_DELAYS: [std::time::Duration; 4] = [
    std::time::Duration::from_secs(1),
    std::time::Duration::from_secs(2),
    std::time::Duration::from_secs(4),
    std::time::Duration::from_secs(8),
];

/// Runs `attempt` until it succeeds, again after each of `delays`. `None` when
/// all attempts failed, or as soon as one failed in a way that would repeat.
async fn try_a_few_times<T, Fut>(
    mut attempt: impl FnMut() -> Fut,
    delays: &[std::time::Duration],
) -> Option<T>
where
    Fut: Future<Output = anyhow::Result<T>>,
{
    use crate::net::retry::Retryable as _;
    let mut delays = delays.iter();
    loop {
        match attempt().await {
            Ok(value) => return Some(value),
            Err(e) if !e.may_pass() => return None,
            Err(_) => smol::Timer::after(*delays.next()?).await,
        };
    }
}

#[cfg(test)]
mod tests {
    use super::{
        excess_lines, login_of, move_to_front, note_insertion, shown_runs, try_a_few_times,
    };

    #[test]
    fn messages_are_only_sent_over_a_connection_that_is_up() {
        use super::ConnectionState::*;
        assert!(Connected.is_up() && Reconnected.is_up());
        assert!(!Connecting.is_up() && !Disconnected("lost".into()).is_up());
    }

    #[test]
    fn only_errors_that_may_pass_are_tried_again() {
        use gpui_kit::http_client::http::StatusCode;
        let attempts = |error: fn() -> anyhow::Error, failures: usize| {
            let mut attempts = 0;
            let result = smol::block_on(try_a_few_times(
                || {
                    attempts += 1;
                    let failed = attempts <= failures;
                    std::future::ready(if failed { Err(error()) } else { Ok(()) })
                },
                &[std::time::Duration::ZERO; 4],
            ));
            (result, attempts)
        };
        let offline = || anyhow::anyhow!("no route to host");
        let missing = || {
            anyhow::Error::from(crate::net::retry::StatusError {
                status: StatusCode::NOT_FOUND,
                body: String::new(),
            })
        };
        assert_eq!(attempts(offline, 0), (Some(()), 1));
        assert_eq!(attempts(offline, 2), (Some(()), 3));
        assert_eq!(attempts(offline, 9), (None, 5));
        assert_eq!(attempts(missing, 9), (None, 1));
    }

    #[test]
    fn inserted_lines_are_found_again() {
        // Lines a b c d: x goes before b, y after d, z before x.
        let mut inserted = Vec::new();
        for pos in [1, 5, 1] {
            note_insertion(&mut inserted, pos);
        }
        // a z x b c d y
        inserted.sort_unstable();
        assert_eq!(inserted, [1, 2, 6]);
    }

    #[test]
    fn lines_after_the_shown_ones_are_no_insertion() {
        assert_eq!(shown_runs(vec![4, 1, 0], 3), [0..2, 4..5]);
        // The last one goes after all the others.
        assert_eq!(shown_runs(vec![0, 2, 5], 3), [0..1, 2..3]);
        assert!(shown_runs(vec![0, 1], 0).is_empty());
    }

    #[test]
    fn who_wrote_last_is_first() {
        let mut names = Vec::new();
        for name in ["ann", "bob", "cid", "ann", "ann", "bob", "dan"] {
            move_to_front(&mut names, name, name, 3);
        }
        let names: Vec<&str> = names.iter().map(|s| s.display_name.as_str()).collect();
        assert_eq!(names, ["dan", "bob", "ann"]);
    }

    #[test]
    fn a_localized_name_leads_to_its_login() {
        let mut senders = Vec::new();
        move_to_front(&mut senders, "Ann", "ann", 3);
        move_to_front(&mut senders, "太郎", "taro123", 3);
        assert_eq!(login_of(&senders, "太郎"), Some("taro123"));
        assert_eq!(login_of(&senders, "ann"), None);
        assert_eq!(login_of(&senders, "花子"), None);
    }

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
}
