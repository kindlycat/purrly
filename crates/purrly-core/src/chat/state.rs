//! The state of a channel's chat, without connections or a UI: takes in what
//! happens and tells what changed.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::emote_sets::{AccountEmotes, CachedSets, TwitchEmoteSets, replace_third_party};
use super::line::{
    AutoModInfo, AutoModStatus, Line, ReplyTarget, dim_all, dim_message, dim_user, hidden_gift,
    is_deleted, live_notice, mark_lines_for, moderation_notice, notice_shown, or_now,
    own_or_mention, sender_color, to_line,
};
use super::recent::RecentMessages;
use crate::bounded::BoundedMap;
use crate::twitch::EmoteRegistry;
use crate::twitch::irc::{Announcement, ChatMessage, IrcEvent, UserNotice};
use crate::twitch::pins::PinnedMessage;
use crate::twitch::polls::Poll;
use crate::twitch::predictions::Prediction;

/// Somebody who wrote in the channel.
#[derive(Clone, Debug)]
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

/// State of the channel's chat connection.
#[derive(Clone, Debug, PartialEq)]
pub enum ConnectionState {
    Connecting,
    Connected,
    /// Just recovered from a drop; turns into `Connected` shortly after.
    Reconnected,
    Disconnected(String),
}

impl ConnectionState {
    pub fn is_up(&self) -> bool {
        matches!(self, Self::Connected | Self::Reconnected)
    }
}

/// How many ids of mass gifts are remembered.
const MAX_REMEMBERED_IDS: usize = 500;

/// How many user colours are kept at least.
const MIN_USER_COLORS: usize = 2000;

/// What a change of the [`ChatState`] means for the app.
#[derive(Debug, Default)]
#[must_use]
pub struct Changes {
    /// So many lines were added at the end.
    pub appended: usize,
    /// Lines were inserted, and are now at these positions.
    pub inserted: Vec<usize>,
    /// Something that is shown changed.
    pub redraw: bool,
    pub events: Vec<ChatEvent>,
}

/// Something that happened in a channel, for the app to act on.
#[derive(Debug)]
pub enum ChatEvent {
    /// A new message mentioned the signed-in user.
    Mention,
    /// The chat connection is up: for the first time, or back after a drop. What
    /// was sent until now is to be fetched.
    Connected { after_drop: bool },
    /// The chat connection was lost.
    Disconnected,
    /// See [`ChatState::role_known`]; or we became a moderator.
    RoleKnown,
    /// We turned out to moderate the channel, after messages of blocked users may
    /// have been left out: the recent messages are to be fetched again.
    Unhidden,
    /// Chat can't be joined with this access token.
    AuthFailed(String),
    /// Chat told the channel's Twitch id. It does so more than once.
    ChannelId(String),
    /// Chat's copy of a whisper, with its emotes. Every channel gets it.
    Whisper(Box<ChatMessage>),
}

/// The message pinned in the channel.
pub struct Pin {
    pub line: Arc<Line>,
    /// Who pinned it.
    pub by_login: String,
    pub by_name: String,
    /// When it is unpinned by itself, in unix milliseconds; `None` for the end
    /// of the stream.
    pub ends_at: Option<u64>,
}

pub struct ChatState {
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
    /// Shared with what is being drawn; changed through `Arc::make_mut`.
    pub lines: Vec<Arc<Line>>,
    pub pin: Option<Pin>,
    /// The prediction that runs in the channel or has just ended.
    pub prediction: Option<Prediction>,
    /// The poll that runs in the channel or has just ended.
    pub poll: Option<Poll>,
    /// Stream index of `lines[0]`: how many lines have been dropped from the
    /// front of the transcript so far. Keeps a line's position (and so the
    /// alternating row background derived from it) fixed while the scrollback
    /// limit trims older lines.
    pub line_base: usize,
    /// Who wrote in this channel, most recent first.
    pub senders: Vec<Sender>,
    /// Chat colours of users seen in this channel (and our own), keyed by
    /// lowercase login or display name.
    pub user_colors: Arc<HashMap<String, String>>,
    /// The number of colours at which those no longer needed are dropped.
    max_user_colors: usize,
    pub registry: Arc<EmoteRegistry>,
    /// Mass gifts whose summary is shown, to leave out their single gifts.
    gift_batches: BoundedMap<String, ()>,
    /// The signed-in user's login (lowercase), used to detect mentions.
    me: Option<String>,
    /// Our own chat colour and badges, as Twitch reports them (USERSTATE /
    /// GLOBALUSERSTATE), used for messages we send ourselves.
    my_color: Option<String>,
    my_badges: Vec<(String, String)>,
    /// The last chat message actually sent here, so an immediate repeat can be
    /// nudged past Twitch's unique-chat check. Only set for sent messages.
    last_sent_message: Option<String>,
    /// Our channel role became known (USERSTATE badges or an own message).
    role_known: bool,
    /// The newest message of the recent messages fetched so far (unix ms): the
    /// next fetch only asks for what came after it.
    pub recent_newest: Option<u64>,
    /// The message the next sent message replies to, if any.
    pub reply_target: Option<ReplyTarget>,
    /// A new message mentioning the signed-in user arrived; cleared when the
    /// channel is looked at.
    pub unread_mentions: bool,
    /// Whether the channel is live (Helix `/streams`), `None` until known.
    live: Option<bool>,
    /// Bumped whenever `lines` or `user_colors` change, so views can cache
    /// their per-frame snapshots of them.
    pub version: u64,
    /// Bumped whenever the emote/badge registry changes (cached sets
    /// installed, live 7TV update), so views showing the emote set can
    /// reload it.
    pub registry_version: u64,
    /// Twitch's own emote lists for this channel, kept apart from the registry
    /// so the emote panel can group them by source (global, the channel's sub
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

impl ChatState {
    pub fn new(login: String) -> Self {
        Self {
            login,
            broadcaster_id: None,
            user_missing: false,
            connection: ConnectionState::Connecting,
            dropped: false,
            unsent: false,
            lines: Vec::new(),
            pin: None,
            prediction: None,
            poll: None,
            line_base: 0,
            senders: Vec::new(),
            user_colors: Default::default(),
            max_user_colors: MIN_USER_COLORS,
            registry: Arc::default(),
            gift_batches: BoundedMap::new(MAX_REMEMBERED_IDS),
            me: None,
            my_color: None,
            my_badges: Vec::new(),
            last_sent_message: None,
            role_known: false,
            recent_newest: None,
            reply_target: None,
            unread_mentions: false,
            live: None,
            version: 0,
            registry_version: 0,
            twitch_emotes: TwitchEmoteSets::default(),
            subscribed: None,
            my_emote_sets: Vec::new(),
        }
    }

    /// Whether the messages of blocked users are left out here. Those who
    /// moderate the channel see them, as they have to judge them.
    pub fn hides_blocked(&self) -> bool {
        !self.can_moderate() && self.me.as_deref() != Some(self.login.as_str())
    }

    /// Applies one event of the IRC connection. Messages of the users with an id
    /// in `blocked` are left out, if [`Self::hides_blocked`].
    pub fn apply(&mut self, event: IrcEvent, blocked: &HashSet<String>) -> Changes {
        let mut changes = Changes::default();
        let nobody = HashSet::new();
        let blocked = if self.hides_blocked() {
            blocked
        } else {
            &nobody
        };
        self.apply_event(event, blocked, &mut changes);
        changes
    }

    fn apply_event(&mut self, event: IrcEvent, blocked: &HashSet<String>, changes: &mut Changes) {
        match event {
            IrcEvent::Connected => {
                self.unsent = false;
                let after_drop = std::mem::take(&mut self.dropped);
                self.connection = if after_drop {
                    ConnectionState::Reconnected
                } else {
                    ConnectionState::Connected
                };
                changes.events.push(ChatEvent::Connected { after_drop });
                changes.redraw = true;
            }
            IrcEvent::SelfState {
                color,
                badges,
                subscriber,
                emote_sets,
            } => {
                if let Some(subscriber) = subscriber {
                    self.subscribed = Some(subscriber);
                }
                if let Some(sets) = emote_sets
                    && self.my_emote_sets != sets
                {
                    self.my_emote_sets = sets;
                    self.registry_version = self.registry_version.wrapping_add(1);
                }
                if let Some(color) = color {
                    self.my_color = Some(color.clone());
                    if let Some(me) = self.me.clone() {
                        self.set_user_color(me, &color);
                    }
                    self.version = self.version.wrapping_add(1);
                }
                // Only USERSTATE carries the channel badges
                // (the write connection's GLOBALUSERSTATE has
                // the account's global badges and would wipe
                // them).
                if let Some(badges) = badges {
                    let could_moderate = self.can_moderate();
                    self.my_badges = badges;
                    // `blocked` is empty if they were not hidden so far.
                    if !could_moderate && self.can_moderate() && !blocked.is_empty() {
                        self.recent_newest = None;
                        changes.events.push(ChatEvent::Unhidden);
                    }
                    if !self.role_known || (!could_moderate && self.can_moderate()) {
                        self.role_known = true;
                        changes.events.push(ChatEvent::RoleKnown);
                    }
                }
            }
            IrcEvent::Disconnected(reason) => {
                self.dropped = true;
                self.connection = ConnectionState::Disconnected(reason);
                changes.events.push(ChatEvent::Disconnected);
                changes.redraw = true;
            }
            IrcEvent::Message(msg) if blocked.contains(&msg.user_id) => {}
            IrcEvent::Message(msg) => self.push_message(&msg, changes),
            IrcEvent::Announcement(a) if blocked.contains(&a.message.user_id) => {}
            IrcEvent::UserNotice(notice) if blocked.contains(&notice.message.user_id) => {}
            IrcEvent::Announcement(a) => {
                if let Some(line) = self.announcement_line(&a) {
                    self.notify_mention(&line, changes);
                    self.push_line(line, changes);
                }
            }
            IrcEvent::UserNotice(notice) => {
                if let Some(line) = self.user_notice_line(&notice) {
                    self.notify_mention(&line, changes);
                    self.push_line(line, changes);
                }
            }
            IrcEvent::ClearMsg { msg_id, ts } => {
                if let Some(line) = self.clear_message(&msg_id, or_now(ts)) {
                    self.push_line(line, changes);
                }
            }
            IrcEvent::ClearChat {
                login,
                user_id,
                duration,
                ts,
            } => {
                if let Some(line) = self.clear_user(&login, &user_id, duration, or_now(ts)) {
                    self.push_line(line, changes);
                }
            }
            IrcEvent::ClearAll { ts } => {
                if let Some(line) = self.clear_all(or_now(ts)) {
                    self.push_line(line, changes);
                }
            }
            IrcEvent::Notice(text) => {
                self.push_system(text, crate::time::now_ms(), changes);
            }
            IrcEvent::Unsent(text) => {
                self.unsent = true;
                self.push_system(format!("Not sent: {text}"), crate::time::now_ms(), changes);
            }
            IrcEvent::ChannelId(id) => changes.events.push(ChatEvent::ChannelId(id)),
            IrcEvent::Whisper(whisper) => {
                changes.events.push(ChatEvent::Whisper(Box::new(whisper)))
            }
            IrcEvent::TokenRejected(token) => changes.events.push(ChatEvent::AuthFailed(token)),
        }
    }

    /// Sets the signed-in account, to mark its messages and mentions of it.
    /// Returns whether it is another one than before.
    pub fn set_me(&mut self, login: Option<&str>) -> bool {
        let me = login.map(str::to_lowercase);
        if self.me == me {
            return false;
        }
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
        self.me = me;
        true
    }

    /// Turns `text` into what is to be sent now, and remembers it if it is a
    /// chat message. An immediate repeat of the last one is nudged so Twitch's
    /// unique-chat check does not drop it (see `irc::avoid_duplicate`), if
    /// `allow_duplicate`.
    pub fn outgoing(&mut self, text: &str, allow_duplicate: bool) -> String {
        let last = self.last_sent_message.as_deref().unwrap_or("");
        let text = crate::twitch::irc::avoid_duplicate(text, last, allow_duplicate);
        // Only real chat messages are remembered for the unique-chat nudge:
        // a moderation command (`/ban`, `/timeout`) is not a chat message and
        // must not become the one a later repeat is compared to.
        if Self::is_chat_message(&text) {
            self.last_sent_message = Some(text.clone());
        }
        text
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
    /// changed since the last check.
    pub fn set_live(&mut self, live: bool) -> Changes {
        let mut changes = Changes::default();
        let before = self.live.replace(live);
        changes.redraw = before != Some(live);
        if let Some(notice) = live_notice(&self.login, before, live) {
            self.push_system(notice, crate::time::now_ms(), &mut changes);
        }
        changes
    }

    /// Forgets whether the channel is live: it can no longer be checked.
    /// Returns whether it was known.
    pub fn clear_live(&mut self) -> bool {
        self.live.take().is_some()
    }

    /// The login of the signed-in user.
    pub fn me(&self) -> Option<&str> {
        self.me.as_deref()
    }

    /// Sets the message pinned in the channel.
    pub fn set_pin(&mut self, pin: Option<PinnedMessage>) {
        self.pin = pin.map(|pin| {
            let mut message = pin.message;
            // The official API leaves these out.
            if message.color.is_none() {
                message.color = self.user_colors.get(&message.login).cloned();
            }
            if message.badges.is_empty()
                && let Some(line) = self.lines.iter().find(|line| line.id == message.id)
            {
                message.badges = line.source.badges.clone();
            }
            Pin {
                line: Arc::new(self.build_line(&message)),
                by_login: pin.by_login,
                by_name: pin.by_name,
                ends_at: pin.ends_at,
            }
        });
    }

    /// Whether the message being replied to was deleted. Twitch drops such a
    /// reply without reporting an error, so it must not be sent.
    pub fn reply_target_deleted(&self) -> bool {
        self.reply_target
            .as_ref()
            .is_some_and(|target| is_deleted(&self.lines, &target.id))
    }

    /// Remembers a sender: their colour for mentions of them, and their name
    /// for autocomplete, which offers who wrote last first.
    fn record_sender(&mut self, msg: &ChatMessage) {
        let (login, display_name) = (&msg.login, &msg.display_name);
        if let Some(color) = sender_color(msg) {
            for name in [login, display_name] {
                if !name.is_empty() {
                    self.set_user_color(name.to_lowercase(), &color);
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
            Arc::make_mut(&mut self.user_colors).insert(name, color.to_string());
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
        Arc::make_mut(&mut self.user_colors).retain(|name, _| used.contains(name));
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
    fn registry_changed(&mut self, before: &EmoteRegistry) -> Changes {
        self.registry_version = self.registry_version.wrapping_add(1);
        let changes = self.registry.changes_since(before);
        self.render_again(|line| changes.affect(&line.source))
    }

    /// Renders all messages again, after the emoji list was loaded: those built
    /// before it show emoji as plain text.
    pub fn emoji_loaded(&mut self) -> Changes {
        self.render_again(|line| !line.system)
    }

    fn render_again(&mut self, changed: impl Fn(&Line) -> bool) -> Changes {
        let mut rendered_any = false;
        let pinned = self.pin.as_mut().map(|pin| &mut pin.line);
        for line in self.lines.iter_mut().chain(pinned) {
            if !changed(line) {
                continue;
            }
            let line = Arc::make_mut(line);
            let rendered = to_line(&line.source, &self.registry);
            line.badges = rendered.badges;
            line.fragments = rendered.fragments;
            rendered_any = true;
        }
        if rendered_any {
            self.version = self.version.wrapping_add(1);
        }
        Changes {
            redraw: true,
            ..Changes::default()
        }
    }

    /// Replaces the third-party emotes with those of `sets`, so that emotes
    /// missing from them stop working, and adds the badges. The Twitch emotes
    /// come from this channel's own set and `account`.
    pub fn install_sets(&mut self, sets: CachedSets, account: Option<&AccountEmotes>) -> Changes {
        let before = self.registry.clone();
        let registry = Arc::make_mut(&mut self.registry);
        replace_third_party(registry, sets.emotes);
        registry.set_subscribers(sets.subscribers);
        registry.insert_badges(sets.badges);
        self.replace_twitch_emotes(account);
        self.registry_changed(&before)
    }

    /// Rebuilds the channel's Twitch emotes in the registry from the account's
    /// emotes (`account`, `None` when signed out) and this channel's own set:
    /// the previous Twitch emotes are dropped, third-party emotes and badges
    /// stay. Re-renders the transcript when the registry changed.
    pub fn apply_account_emotes(&mut self, account: Option<&AccountEmotes>) -> Changes {
        let before = self.registry.clone();
        self.replace_twitch_emotes(account);
        self.registry_changed(&before)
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
    pub fn apply_seventv_update(&mut self, update: &crate::emotes::seventv::SetUpdate) -> Changes {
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
        let mut changes = self.registry_changed(&before);
        for notice in notices {
            self.push_system(notice, crate::time::now_ms(), &mut changes);
        }
        changes
    }

    /// Merges messages fetched from the recent-messages API into the
    /// transcript: messages already shown are skipped, new ones are inserted
    /// in timestamp order. Lines are parsed with the same parser as live
    /// IRC, so `CLEARCHAT`/`CLEARMSG` in the recent history dim messages
    /// and add the same notices.
    pub fn merge_recent(&mut self, recent: RecentMessages, blocked: &HashSet<String>) -> Changes {
        let nobody = HashSet::new();
        let blocked = if self.hides_blocked() {
            blocked
        } else {
            &nobody
        };
        self.recent_newest = recent.newest.max(self.recent_newest);
        let current = recent.is_current(&self.registry);
        let existing: HashSet<String> = self
            .lines
            .iter()
            .map(|l| l.id.clone())
            .filter(|id| !id.is_empty())
            .collect();
        // Where the new lines are now.
        let mut inserted: Vec<usize> = Vec::new();
        // Insert a line in timestamp order (after the last line not newer).
        let mut insert_at = |lines: &mut Vec<Arc<Line>>, line: Line| {
            let pos = lines
                .iter()
                .rposition(|l| l.ts == 0 || l.ts <= line.ts)
                .map(|i| i + 1)
                .unwrap_or(0);
            lines.insert(pos, Arc::new(line));
            note_insertion(&mut inserted, pos);
        };
        let mut merged_ids = existing;
        for (event, prepared) in recent.events {
            match event {
                IrcEvent::Message(msg) if blocked.contains(&msg.user_id) => {}
                IrcEvent::Announcement(a) if blocked.contains(&a.message.user_id) => {}
                IrcEvent::UserNotice(notice) if blocked.contains(&notice.message.user_id) => {}
                IrcEvent::Message(msg) => {
                    if !msg.id.is_empty() && merged_ids.contains(&msg.id) {
                        continue;
                    }
                    if !msg.id.is_empty() {
                        merged_ids.insert(msg.id.clone());
                    }
                    self.record_sender(&msg);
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
        let redraw = !inserted.is_empty();
        if redraw {
            self.version = self.version.wrapping_add(1);
        }
        Changes {
            inserted,
            redraw,
            ..Changes::default()
        }
    }

    /// Drops the oldest lines beyond the scrollback limit `max`, keeping the
    /// stream numbering of the survivors (`line_base`). Returns how many were
    /// removed. Fewer are while the reader is scrolled up (see `excess_lines`).
    pub fn trim_lines(&mut self, max: usize, scrolled_up: bool) -> usize {
        let removed = excess_lines(self.lines.len(), max, scrolled_up);
        if removed > 0 {
            self.lines.drain(..removed);
            self.line_base += removed;
            self.version = self.version.wrapping_add(1);
        }
        removed
    }

    /// Removes the messages of blocked users, if [`Self::hides_blocked`]. Those
    /// held by AutoMod stay, to be decided on. Returns where the removed ones
    /// were, in order.
    pub fn hide_blocked_users(&mut self, blocked: &HashSet<String>) -> Vec<usize> {
        if !self.hides_blocked() {
            return Vec::new();
        }
        let hidden: Vec<usize> = (0..self.lines.len())
            .filter(|&ix| {
                let line = &self.lines[ix];
                line.automod.is_none() && blocked.contains(&line.user_id)
            })
            .collect();
        // Back to front, so that the positions stay right.
        for &ix in hidden.iter().rev() {
            self.lines.remove(ix);
        }
        if !hidden.is_empty() {
            self.version = self.version.wrapping_add(1);
        }
        hidden
    }

    /// Appends a chat line.
    fn push_message(&mut self, msg: &ChatMessage, changes: &mut Changes) {
        self.record_sender(msg);
        let line = self.build_line(msg);
        self.notify_mention(&line, changes);
        if line.own && !self.role_known {
            self.role_known = true;
            changes.events.push(ChatEvent::RoleKnown);
        }
        // Loaded with the recent messages before it arrived here. A message
        // held by AutoMod is shown again when it was allowed.
        let same = |l: &Arc<Line>| l.id == msg.id && l.automod.is_none();
        if !msg.id.is_empty() && self.lines.iter().rev().any(same) {
            changes.redraw = true;
            return;
        }
        self.push_line(line, changes);
    }

    /// Marks the channel and raises the mention event for a new line naming us.
    fn notify_mention(&mut self, line: &Line, changes: &mut Changes) {
        if line.mentions_me {
            self.unread_mentions = true;
            changes.events.push(ChatEvent::Mention);
        }
    }

    /// Appends a built line.
    fn push_line(&mut self, line: Line, changes: &mut Changes) {
        self.lines.push(Arc::new(line));
        self.version = self.version.wrapping_add(1);
        changes.appended += 1;
        changes.redraw = true;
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
        self.record_sender(msg);
        let mut line = self.build_line(msg);
        line.event = Some(notice.system_msg.clone());
        line.raid = notice.msg_id == "raid";
        Some(line)
    }

    /// The line for an announcement, live or from the recent messages; `None`
    /// when it is already shown.
    fn announcement_line(&mut self, announcement: &Announcement) -> Option<Line> {
        let msg = &announcement.message;
        if !msg.id.is_empty() && self.lines.iter().any(|l| l.id == msg.id) {
            return None;
        }
        self.record_sender(msg);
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
    pub fn add_notice(&mut self, text: String) -> Changes {
        let mut changes = Changes::default();
        self.push_system(text, crate::time::now_ms(), &mut changes);
        changes
    }

    /// Appends a system notice line (moderation action) with timestamp `ts`.
    fn push_system(&mut self, text: String, ts: u64, changes: &mut Changes) {
        let line = self.system_line(text, ts);
        self.push_line(line, changes);
    }

    /// Adds a line for a message AutoMod held for review: shown in chat with
    /// Allow/Deny buttons. A repeated hold for the same message is ignored.
    pub fn push_automod(&mut self, hold: &crate::twitch::eventsub::AutoModHold) -> Changes {
        let mut changes = Changes::default();
        if self.lines.iter().any(|l| {
            l.automod
                .as_ref()
                .is_some_and(|a| a.msg_id == hold.message_id)
        }) {
            return changes;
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
        line.automod = Some(AutoModInfo {
            msg_id: hold.message_id.clone(),
            reason: hold.reason.clone(),
            blocked: hold.blocked_terms.clone(),
            status: AutoModStatus::Pending,
        });
        self.push_line(line, &mut changes);
        changes
    }

    /// Updates the review state of a held AutoMod message (allowed/denied).
    /// Returns whether it is another one now.
    pub fn set_automod_status(&mut self, msg_id: &str, status: AutoModStatus) -> bool {
        let mut changed = false;
        for line in &mut self.lines {
            if line
                .automod
                .as_ref()
                .is_some_and(|a| a.msg_id == msg_id && a.status != status)
                && let Some(a) = &mut Arc::make_mut(line).automod
            {
                a.status = status;
                changed = true;
            }
        }
        if changed {
            self.version = self.version.wrapping_add(1);
        }
        changed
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
    pub fn thread_lines(&self, thread_id: &str) -> Vec<Arc<Line>> {
        let root = self.lines.iter().find(|l| l.id == thread_id);
        let replies = self.lines.iter().filter(|l| {
            l.id != thread_id && l.reply.as_ref().is_some_and(|r| r.thread_id == thread_id)
        });
        root.into_iter().chain(replies).cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::fragments::Fragment;
    use crate::twitch::{Emote, EmoteImages};

    #[test]
    fn messages_are_only_sent_over_a_connection_that_is_up() {
        use super::ConnectionState::*;
        assert!(Connected.is_up() && Reconnected.is_up());
        assert!(!Connecting.is_up() && !Disconnected("lost".into()).is_up());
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

    #[test]
    fn mentions_of_users_without_a_colour_are_coloured_too() {
        let mut state = ChatState::new("chan".into());
        let message = ChatMessage {
            id: "1".into(),
            login: "amy".into(),
            display_name: "Amy".into(),
            user_id: "31".into(),
            ..Default::default()
        };
        state.push_message(&message, &mut Changes::default());
        assert_eq!(state.lines[0].color.as_deref(), Some("#0000FF"));
        assert_eq!(state.user_colors.get("amy"), state.lines[0].color.as_ref());
    }

    #[test]
    fn a_pin_shows_emotes_that_load_later() {
        let mut state = ChatState::new("chan".into());
        let message = ChatMessage {
            text: "hi Wave".into(),
            login: "amy".into(),
            ..Default::default()
        };
        state.set_user_color("amy".into(), "#ff0000");
        state.set_pin(Some(PinnedMessage {
            pin_id: None,
            message,
            by_login: "mod".into(),
            by_name: "Mod".into(),
            ends_at: None,
        }));
        let emotes = |state: &ChatState| {
            let line = &state.pin.as_ref().unwrap().line;
            let emote = |f: &&Fragment| matches!(f, Fragment::Emote { .. });
            line.fragments.iter().filter(emote).count()
        };
        assert_eq!(emotes(&state), 0);
        let color = state.pin.as_ref().unwrap().line.color.clone();
        assert_eq!(color.as_deref(), Some("#ff0000"));

        let emote = Emote {
            id: "1".into(),
            name: "Wave".into(),
            images: EmoteImages {
                url_2x: "https://example.com/1".into(),
            },
            emote_type: String::new(),
            owner_id: String::new(),
        };
        state.twitch_emotes.channel = vec![Arc::new(emote)];
        let _ = state.apply_account_emotes(None);
        assert_eq!(emotes(&state), 1);
        state.set_pin(None);
        assert!(state.pin.is_none());
    }

    #[test]
    fn changes_tell_what_happened() {
        let nobody = Default::default();
        let mut state = ChatState::new("chan".into());
        let mut apply = |raw: &str, blocked: &HashSet<String>| {
            state.apply(crate::twitch::irc::handle_line(raw).unwrap(), blocked)
        };
        let message = "@id=a;user-id=7;display-name=Bob :bob!bob@bob PRIVMSG #chan :hi";
        let blocked = apply(message, &HashSet::from(["7".to_string()]));
        assert_eq!((blocked.appended, blocked.redraw), (0, false));
        assert_eq!(apply(message, &nobody).appended, 1);
        // The same message again, as after a reconnect.
        assert_eq!(apply(message, &nobody).appended, 0);
        assert_eq!(state.lines.len(), 1);
    }

    #[test]
    fn moderators_see_blocked_users() {
        let blocked = HashSet::from(["7".to_string()]);
        let mut state = ChatState::new("chan".into());
        state.set_me(Some("ann"));
        let apply = |state: &mut ChatState, raw: &str| {
            state.apply(crate::twitch::irc::handle_line(raw).unwrap(), &blocked)
        };
        let message = "@id=a;user-id=7;display-name=Bob :bob!bob@bob PRIVMSG #chan :hi";
        assert_eq!(apply(&mut state, message).appended, 0);
        let role = "@badges=moderator/1 :tmi.twitch.tv USERSTATE #chan";
        let events = apply(&mut state, role).events;
        assert!(events.iter().any(|e| matches!(e, ChatEvent::Unhidden)));
        assert_eq!(apply(&mut state, message).appended, 1);
        assert!(state.hide_blocked_users(&blocked).is_empty());

        // In their own channel before the role is known.
        let mut own = ChatState::new("chan".into());
        own.set_me(Some("chan"));
        assert_eq!(apply(&mut own, message).appended, 1);
    }

    #[test]
    fn recent_messages_of_blocked_users_are_left_out() {
        let blocked = HashSet::from(["7".to_string()]);
        let lines = ["@id=a;user-id=7;display-name=Bob :bob!bob@bob PRIVMSG #chan :hi".to_string()];
        let mut state = ChatState::new("chan".into());
        state.set_me(Some("ann"));
        state.recent_newest = Some(1);
        let recent = |state: &ChatState| RecentMessages::prepare(&lines, state.registry.clone());
        let messages = recent(&state);
        assert!(state.merge_recent(messages, &blocked).inserted.is_empty());

        // Becoming known as a moderator fetches all of them again.
        let role = "@badges=moderator/1 :tmi.twitch.tv USERSTATE #chan";
        let role = crate::twitch::irc::handle_line(role).unwrap();
        let _ = state.apply(role, &blocked);
        assert_eq!(state.recent_newest, None);
        let messages = recent(&state);
        assert_eq!(state.merge_recent(messages, &blocked).inserted, [0]);
    }

    #[test]
    fn coming_back_after_a_drop_is_told_apart() {
        let nobody = Default::default();
        let mut state = ChatState::new("chan".into());
        let mut after_drop = || match state.apply(IrcEvent::Connected, &nobody).events[..] {
            [ChatEvent::Connected { after_drop }] => after_drop,
            ref other => panic!("unexpected: {other:?}"),
        };
        assert!(!after_drop());
        let _ = state.apply(IrcEvent::Disconnected("lost".into()), &nobody);
        assert!(!state.connection.is_up());
        let changes = state.apply(IrcEvent::Connected, &nobody);
        assert!(matches!(
            changes.events[..],
            [ChatEvent::Connected { after_drop: true }]
        ));
        assert_eq!(state.connection, ConnectionState::Reconnected);
    }
}
