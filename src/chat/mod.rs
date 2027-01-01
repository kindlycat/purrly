//! A single chat channel tab: the state of the chat with its connection, its
//! loading and its scroller.

mod session;

use purrly_core::chat::{
    emote_sets, fragments, line, loading, names, recent, recent_emotes, sent_history, state,
    timestamp,
};

pub use emote_sets::{AccountEmotes, channel_emote_sets, global_registry, my_sub_emote_groups};
pub use fragments::{Fragment, build_fragments, emotes_with_codes, text_emotes};
pub use line::{AutoModInfo, AutoModStatus, Line, ReplyRef, ReplyTarget, plain_line};
pub use loading::{fetch_global_sets, global_sets_refreshed};
pub use names::NameStyle;
pub use session::start;
pub use state::{ChatState, ConnectionState, Pin};
pub use timestamp::{TimestampFormat, format_time_with};

use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::message_scroller::MessageScrollerState;
use gpui_kit::http_client::HttpClient;
use gpui_kit::*;

use crate::twitch::irc::{ChatMessage, IrcClient};
use crate::twitch::pins::{Moderator, PinnedMessage};
use crate::twitch::polls::Poll;
use crate::twitch::predictions::Prediction;
use emote_sets::CachedSets;
use recent::RecentMessages;
use sent_history::SentHistory;
use state::{Changes, ChatEvent};

/// Shared handle to the signed-in account's Twitch emotes. Owned by `App`;
/// tabs clone the handle so their async loaders can read the latest store
/// when they finish (the account's emotes may arrive before or after the
/// channel's own emotes).
pub type AccountEmotesHandle = std::rc::Rc<std::cell::RefCell<Option<Arc<AccountEmotes>>>>;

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
pub struct BlockedUsers(pub HashSet<String>);

impl Global for BlockedUsers {}

/// The ids of the pinned messages that the user hid. They stay hidden until the
/// app is restarted, also when a channel reconnects or is opened again.
#[derive(Default)]
struct HiddenPins(HashSet<String>);

impl Global for HiddenPins {}

/// The ids of the predictions and polls that the user hid, like [`HiddenPins`],
/// and whether it was the result: that is shown even if the rest was hidden before.
#[derive(Default)]
struct HiddenRounds(HashSet<(String, bool)>);

impl Global for HiddenRounds {}

fn is_round_hidden(id: &str, result: bool, cx: &gpui_kit::App) -> bool {
    cx.try_global::<HiddenRounds>()
        .is_some_and(|hidden| hidden.0.contains(&(id.to_string(), result)))
}

fn blocked_users(cx: &gpui_kit::App) -> &HashSet<String> {
    static NOBODY: std::sync::LazyLock<HashSet<String>> = std::sync::LazyLock::new(HashSet::new);
    cx.try_global::<BlockedUsers>()
        .map_or(&NOBODY, |blocked| &blocked.0)
}

pub fn is_blocked(user_id: &str, cx: &gpui_kit::App) -> bool {
    blocked_users(cx).contains(user_id)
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
    state: ChatState,
    pub recent: RecentFetch,
    /// Clears the "Reconnected" state; dropping it cancels the timer.
    reconnected_task: Option<Task<()>>,
    /// The third-party emote sets were loaded, from disk or fresh.
    sets_loaded: bool,
    /// Task reading those sets from disk; replacing it reads them again.
    sets_task: Option<Task<()>>,
    /// The account's Twitch emotes, shared by the tabs.
    account_emotes: AccountEmotesHandle,
    /// What was sent from the message box while this tab was active.
    pub sent_history: SentHistory,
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
    /// Task following the channel's pinned message, and the channel's id.
    pin_task: Option<(String, Task<()>)>,
    /// Set when the signed-in user moderates the channel.
    pin_moderator: Option<Moderator>,
    /// The id of the pinned message that is shown in full, not in one line.
    expanded_pin: Option<String>,
    /// Whether the pinned message is too long for one line, as last measured in
    /// one.
    pub pin_overflows: bool,
    /// Task following the channel's predictions, and the channel's id.
    prediction_task: Option<(String, Task<()>)>,
    /// Task following the channel's polls, and the channel's id.
    poll_task: Option<(String, Task<()>)>,
    /// The ids of the prediction and the poll whose options are shown.
    expanded_rounds: HashSet<String>,
    /// Space above the first message, which the cards over the top of the chat
    /// would cover: the pinned message, the prediction and the poll,
    /// while collapsed.
    pub top_space: gpui_kit::Pixels,
    /// The recent-messages fetch of the current connection; replacing or
    /// dropping it cancels the previous one.
    recent_task: Option<Task<()>>,
    /// The connection came up while the first fetch was still running: fetch
    /// again once it is done, for what was sent in between.
    recent_catch_up: bool,
    /// The scroller was not updated because auto-scrolling was suppressed;
    /// `flush_scroller` catches it up.
    scroller_stale: bool,
    pub scroller: Entity<MessageScrollerState>,
    /// [`crate::images::preview::layout_state`] the rows were last measured at.
    pub previews_seen: crate::images::preview::LayoutState,
    /// The settings the measured rows were laid out with.
    pub layout_seen: crate::config::RowLayout,
}

impl std::ops::Deref for ChatTab {
    type Target = ChatState;

    fn deref(&self) -> &ChatState {
        &self.state
    }
}

impl std::ops::DerefMut for ChatTab {
    fn deref_mut(&mut self) -> &mut ChatState {
        &mut self.state
    }
}

impl ChatTab {
    pub fn new(login: String, cx: &mut Context<Self>) -> Self {
        // Top alignment: a short transcript starts at the top of the view;
        // tail-following still scrolls to the newest message once it overflows.
        let scroller = cx.new(|cx| {
            MessageScrollerState::new(0, cx).with_uniform_item_height(estimated_row_height())
        });
        Self {
            state: ChatState::new(login),
            recent: RecentFetch::Idle,
            reconnected_task: None,
            sets_loaded: false,
            sets_task: None,
            account_emotes: Default::default(),
            sent_history: SentHistory::default(),
            irc: None,
            events_task: None,
            load_task: None,
            seventv_task: None,
            seven_topics: Vec::new(),
            refresh_task: None,
            pin_task: None,
            pin_moderator: None,
            expanded_pin: None,
            pin_overflows: false,
            prediction_task: None,
            poll_task: None,
            expanded_rounds: HashSet::new(),
            top_space: gpui_kit::px(0.0),
            recent_task: None,
            recent_catch_up: false,
            scroller_stale: false,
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
        let text = self.outgoing(text);
        if let Some(irc) = &self.irc {
            irc.send(text);
        }
        true
    }

    fn outgoing(&mut self, text: &str) -> String {
        let used = recent_emotes::emotes_in(text, &self.state.registry);
        if !used.is_empty() {
            crate::config::add_recent_emotes(&self.state.login, &used);
        }
        let allow_duplicate = crate::config::settings().allow_duplicate_messages;
        self.state.outgoing(text, allow_duplicate)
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

    /// Marks the channel live or offline, with a notice in chat when that
    /// changed since the last check. Returns whether it did.
    pub fn set_live(&mut self, live: bool, cx: &mut Context<Self>) -> bool {
        let changes = self.state.set_live(live);
        let changed = changes.appended > 0;
        self.show(changes, cx);
        changed
    }

    /// Forgets whether the channel is live: it can no longer be checked.
    pub fn clear_live(&mut self, cx: &mut Context<Self>) {
        if self.state.clear_live() {
            cx.notify();
        }
    }

    /// Shows what changed in the state, and tells the app what happened.
    fn show(&mut self, changes: Changes, cx: &mut Context<Self>) {
        if !changes.inserted.is_empty() {
            self.scroller_inserted_lines(changes.inserted, cx);
        }
        if changes.appended > 0 {
            self.scroller_added_lines(cx);
        }
        if changes.redraw {
            cx.notify();
        }
        for event in changes.events {
            match event {
                ChatEvent::Mention => cx.emit(ChatTabEvent::Mention),
                ChatEvent::Connected { after_drop } => self.connected(after_drop, cx),
                ChatEvent::Disconnected => self.reconnected_task = None,
                ChatEvent::RoleKnown => cx.emit(ChatTabEvent::RoleKnown),
                ChatEvent::Unhidden => self.catch_up_recent(true, cx.http_client(), cx),
                ChatEvent::AuthFailed(token) => cx.emit(ChatTabEvent::AuthFailed(token)),
                // For the rest it is loaded with the channel, or remembered.
                ChatEvent::ChannelId(id) => {
                    self.follow_prediction(id.clone(), cx);
                    self.follow_poll(id.clone(), cx);
                    self.follow_pin(id, cx);
                }
                ChatEvent::Whisper(whisper) => cx.emit(ChatTabEvent::Whisper(Rc::new(*whisper))),
            }
        }
    }

    /// Sends `text` as a reply to the message with id `reply_to`.
    pub fn send_reply(&mut self, text: &str, reply_to: &str, cx: &mut Context<Self>) -> bool {
        if self.refuse_unless_connected(cx) {
            return false;
        }
        let text = self.outgoing(text);
        if let Some(irc) = &self.irc {
            irc.send_reply(text, reply_to.to_string());
        }
        true
    }

    /// See [`ChatState::emoji_loaded`].
    pub fn emoji_loaded(&mut self, cx: &mut Context<Self>) {
        let changes = self.state.emoji_loaded();
        self.show(changes, cx);
    }

    /// See [`ChatState::install_sets`].
    fn install_sets(&mut self, sets: CachedSets, cx: &mut Context<Self>) {
        self.sets_loaded = true;
        let account = self.account_emotes.borrow().clone();
        let changes = self.state.install_sets(sets, account.as_deref());
        self.show(changes, cx);
    }

    /// See [`ChatState::apply_account_emotes`].
    pub fn apply_account_emotes(
        &mut self,
        account: Option<&AccountEmotes>,
        cx: &mut Context<Self>,
    ) {
        let changes = self.state.apply_account_emotes(account);
        self.show(changes, cx);
    }

    /// See [`ChatState::apply_seventv_update`].
    pub fn apply_seventv_update(
        &mut self,
        update: &crate::emotes::seventv::SetUpdate,
        cx: &mut Context<Self>,
    ) {
        // The sets being read may be from before the update.
        if update.removes_any() || self.sets_task.is_some() {
            self.reload_sets(cx);
        }
        let changes = self.state.apply_seventv_update(update);
        self.show(changes, cx);
    }

    /// See [`ChatState::merge_recent`].
    fn merge_recent(&mut self, recent: RecentMessages, cx: &mut Context<Self>) {
        let changes = self.state.merge_recent(recent, blocked_users(cx));
        self.show(changes, cx);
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
        if self.scroller.read(cx).is_following_tail() {
            let count = self.lines.len();
            self.scroller
                .update(cx, |scroller, cx| scroller.reset(count, cx));
        } else {
            self.scroller_catch_up(trimmed, cx);
        }
        cx.notify();
    }

    /// Drops the oldest lines beyond the scrollback limit; returns how many.
    ///
    /// Nothing is trimmed while auto-scrolling is suppressed: the scroller is
    /// not told about the new lines then, so the rows it shows still address
    /// `lines` by their old positions. Dropping the front would shift every
    /// visible row and make the transcript slide upward as if it were still
    /// following. `flush_scroller` trims the excess once the modifier is
    /// released.
    fn trim_lines(&mut self, scrolled_up: bool) -> usize {
        if autoscroll_suppressed() {
            return 0;
        }
        self.state.trim_lines(max_lines(), scrolled_up)
    }

    /// Updates the virtual list after `trimmed` lines were dropped at the front
    /// of `lines` and others were added at the end.
    fn scroller_catch_up(&mut self, trimmed: usize, cx: &mut Context<Self>) {
        let count = self.lines.len();
        self.scroller.update(cx, |scroller, cx| {
            // Drop the rows trimmed off the front (the anchor follows the
            // surviving rows, so the message being read stays put), then
            // add the lines that arrived meanwhile at the end.
            let old = scroller.item_count();
            let removed = trimmed.min(old);
            if removed > 0 {
                let _ = scroller.splice(0..removed, 0, cx);
            }
            let shown = old - removed;
            if count > shown {
                let _ = scroller.append(count - shown, cx);
            }
        });
    }

    /// Updates the virtual list for the lines just appended to `lines`. While
    /// auto-scrolling is suppressed the scroller is left alone (marked stale):
    /// `flush_scroller` applies the pending lines, trimming included, once the
    /// modifier is released.
    fn scroller_added_lines(&mut self, cx: &mut Context<Self>) {
        if autoscroll_suppressed() {
            self.mark_scroller_stale();
            return;
        }
        if self.scroller_stale {
            // Suppression ended without the app render flushing the backlog
            // (defensive): bring the scroller up to date, these lines included.
            self.flush_scroller(cx);
            return;
        }
        let scrolled_up = self.scroller.read(cx).is_scrolled_up();
        let trimmed = self.trim_lines(scrolled_up);
        self.scroller_catch_up(trimmed, cx);
    }

    /// See [`ChatState::hide_blocked_users`].
    pub fn hide_blocked_users(&mut self, cx: &mut Context<Self>) {
        let hidden = self.state.hide_blocked_users(blocked_users(cx));
        if hidden.is_empty() {
            return;
        }
        self.scroller.update(cx, |scroller, cx| {
            // Back to front, so that the positions stay right.
            for &ix in hidden.iter().rev() {
                // Lines that arrived while it was held back are not in it yet.
                if ix < scroller.item_count() {
                    scroller.splice(ix..ix + 1, 0, cx);
                }
            }
        });
        cx.notify();
    }

    /// The pinned message, unless the user hid it, or blocked its sender and does
    /// not moderate the channel.
    pub fn shown_pin(&self, cx: &gpui_kit::App) -> Option<&Pin> {
        let hidden = cx.try_global::<HiddenPins>();
        self.pin.as_ref().filter(|pin| {
            !hidden.is_some_and(|hidden| hidden.0.contains(&pin.line.id))
                && !(self.state.hides_blocked() && is_blocked(&pin.line.user_id, cx))
        })
    }

    pub fn set_pin_overflows(&mut self, overflows: bool, cx: &mut Context<Self>) {
        if self.pin_overflows != overflows {
            self.pin_overflows = overflows;
            cx.notify();
        }
    }

    /// Sets the space the cards take at the top of the chat.
    pub fn set_top_space(&mut self, space: gpui_kit::Pixels, cx: &mut Context<Self>) {
        if self.top_space == space {
            return;
        }
        self.top_space = space;
        self.scroller
            .update(cx, |scroller, cx| scroller.remeasure_items(0..1, cx));
        cx.notify();
    }

    /// Whether the pinned message with this id is shown in full. Another one
    /// starts as one line again.
    pub fn is_pin_expanded(&self, id: &str) -> bool {
        self.expanded_pin.as_deref() == Some(id)
    }

    pub fn toggle_pin_expanded(&mut self, id: String, cx: &mut Context<Self>) {
        let expanded = self.is_pin_expanded(&id);
        self.expanded_pin = (!expanded).then_some(id);
        cx.notify();
    }

    /// Shows the message with this id, which the user has just pinned, without
    /// waiting until Twitch tells about it; also if they hid it before.
    pub fn show_pinned(&mut self, id: &str, cx: &mut Context<Self>) {
        cx.default_global::<HiddenPins>().0.remove(id);
        let line = self.lines.iter().find(|line| line.id == id);
        if let Some(line) = line
            && self.pin.as_ref().is_none_or(|pin| pin.line.id != id)
        {
            let me = self.me().unwrap_or_default().to_string();
            let pin = PinnedMessage {
                pin_id: None,
                message: ChatMessage {
                    ts: 0,
                    ..line.source.clone()
                },
                by_login: me.clone(),
                by_name: me,
                ends_at: None,
            };
            self.state.set_pin(Some(pin));
        }
        cx.notify();
    }

    /// Sets when the pinned message is unpinned, if it is still the one with
    /// this id.
    pub fn set_pin_end(&mut self, id: &str, ends_at: Option<u64>, cx: &mut Context<Self>) {
        if let Some(pin) = self.state.pin.as_mut().filter(|pin| pin.line.id == id) {
            pin.ends_at = ends_at;
            cx.notify();
        }
    }

    /// Removes the pinned message if it is still the one with this id, without
    /// waiting until Twitch tells that it was unpinned.
    pub fn remove_pin(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.pin.as_ref().is_some_and(|pin| pin.line.id == id) {
            self.state.set_pin(None);
            cx.notify();
        }
    }

    /// Hides the pinned message with this id, see [`HiddenPins`].
    pub fn hide_pin(&mut self, id: String, cx: &mut Context<Self>) {
        cx.default_global::<HiddenPins>().0.insert(id);
        cx.notify();
    }

    /// The prediction while viewers can bet, and then its result, unless the user
    /// hid it.
    pub fn shown_prediction(&self, cx: &gpui_kit::App) -> Option<&Prediction> {
        self.prediction
            .as_ref()
            .filter(|shown| shown.is_current(crate::time::now_ms()))
            .filter(|shown| !is_round_hidden(&shown.id, shown.status.is_over(), cx))
    }

    /// The poll, and then its result, unless the user hid it.
    pub fn shown_poll(&self, cx: &gpui_kit::App) -> Option<&Poll> {
        self.poll
            .as_ref()
            .filter(|shown| shown.is_current(crate::time::now_ms()))
            .filter(|shown| !is_round_hidden(&shown.id, shown.status.is_over(), cx))
    }

    /// Hides the prediction or poll with this id, or its result, see
    /// [`HiddenRounds`].
    pub fn hide_round(&mut self, id: String, result: bool, cx: &mut Context<Self>) {
        cx.default_global::<HiddenRounds>().0.insert((id, result));
        cx.notify();
    }

    pub fn is_round_expanded(&self, id: &str) -> bool {
        self.expanded_rounds.contains(id)
    }

    pub fn toggle_round_expanded(&mut self, id: String, cx: &mut Context<Self>) {
        if !self.expanded_rounds.remove(&id) {
            self.expanded_rounds.insert(id);
        }
        cx.notify();
    }

    /// Whether one of the cards at the top of the chat is shown in full.
    pub fn is_top_card_expanded(&self, cx: &gpui_kit::App) -> bool {
        let rounds = [
            self.shown_prediction(cx).map(|shown| &shown.id),
            self.shown_poll(cx).map(|shown| &shown.id),
        ];
        self.shown_pin(cx)
            .is_some_and(|pin| self.is_pin_expanded(&pin.line.id))
            || rounds.iter().flatten().any(|id| self.is_round_expanded(id))
    }

    /// Appends a system notice line (e.g. the result of a chat command).
    pub fn add_notice(&mut self, text: String, cx: &mut Context<Self>) {
        let changes = self.state.add_notice(text);
        self.show(changes, cx);
    }

    /// See [`ChatState::push_automod`].
    pub fn push_automod(
        &mut self,
        hold: &crate::twitch::eventsub::AutoModHold,
        cx: &mut Context<Self>,
    ) {
        let changes = self.state.push_automod(hold);
        self.show(changes, cx);
    }

    /// Updates the review state of a held AutoMod message (allowed/denied).
    pub fn set_automod_status(
        &mut self,
        msg_id: &str,
        status: AutoModStatus,
        cx: &mut Context<Self>,
    ) {
        if self.state.set_automod_status(msg_id, status) {
            cx.notify();
        }
    }

    /// The connection is up: fetches what is missing, and announces for a moment
    /// that it is back after a drop.
    fn connected(&mut self, after_drop: bool, cx: &mut Context<Self>) {
        self.catch_up_recent(after_drop, cx.http_client(), cx);
        if !after_drop {
            return;
        }
        cx.emit(ChatTabEvent::Reconnected);
        self.reconnected_task = Some(cx.spawn(async move |weak, cx| {
            smol::Timer::after(RECONNECTED_NOTICE).await;
            let _ = weak.update(cx, |tab, cx| {
                tab.connection = ConnectionState::Connected;
                cx.notify();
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
        if self.state.set_me(login) {
            self.pin_moderator = None;
            cx.notify();
        }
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
            let lines = loading::fetch_recent(&http, &channel, newest, max_lines()).await;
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
        self.pin_task = None;
        self.prediction_task = None;
        self.poll_task = None;
        self.irc = None;
        self.events_task = None;
    }
}

#[cfg(test)]
mod tests {
    use super::shown_runs;

    #[test]
    fn lines_after_the_shown_ones_are_no_insertion() {
        assert_eq!(shown_runs(vec![4, 1, 0], 3), [0..2, 4..5]);
        // The last one goes after all the others.
        assert_eq!(shown_runs(vec![0, 2, 5], 3), [0..1, 2..3]);
        assert!(shown_runs(vec![0, 1], 0).is_empty());
    }
}
