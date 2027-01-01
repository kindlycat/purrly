//! One line of the chat log: a message or a notice, and marking lines deleted.

use std::sync::Arc;

use super::fragments::{Fragment, build_fragments, strip_reply_mention};
use super::names::NameStyle;
use crate::bounded::BoundedMap;
use crate::twitch::EmoteRegistry;
use crate::twitch::irc::{ChatMessage, UserNotice};

/// The replied-to message shown above a reply, and the thread it belongs to.
#[derive(Debug, Clone)]
pub struct ReplyRef {
    /// Id of the thread root (the parent itself when replying to the root).
    pub thread_id: String,
    pub display_name: String,
    pub login: String,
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
    pub source: ChatMessage,
}

/// What a moderator can do about a message and its sender.
impl Line {
    /// Whether the sender moderates the channel.
    pub fn sender_moderates(&self) -> bool {
        // Not from the images of the badges, which may not be loaded yet.
        self.source
            .badges
            .iter()
            .any(|(set, _)| matches!(set.as_str(), "moderator" | "lead_moderator" | "broadcaster"))
    }

    pub fn can_pin(&self) -> bool {
        !self.login.is_empty() && !self.id.is_empty() && !self.deleted
    }

    /// The messages of other moderators and the broadcaster can only be pinned.
    pub fn can_delete(&self) -> bool {
        self.can_pin() && (self.own || !self.sender_moderates())
    }

    /// Whether the sender can be timed out, banned or unbanned.
    pub fn can_ban(&self) -> bool {
        !self.login.is_empty() && !self.own && !self.sender_moderates()
    }
}

/// The review state of a message held by AutoMod.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoModStatus {
    /// Waiting for a moderator to allow or deny it.
    Pending,
    Allowed,
    Denied,
    /// Nobody reviewed it in time.
    Expired,
}

impl AutoModStatus {
    /// The status Twitch reports for a message that was held.
    pub fn from_update(status: &str) -> Option<Self> {
        [
            ("approved", Self::Allowed),
            ("denied", Self::Denied),
            ("expired", Self::Expired),
        ]
        .into_iter()
        .find_map(|(name, known)| status.eq_ignore_ascii_case(name).then_some(known))
    }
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

/// The colour `#rrggbb` as a number: `0xrrggbb`.
pub fn parse_color(c: &str) -> Option<u32> {
    let hex = c.trim_start_matches('#');
    // Only then can it be cut anywhere.
    if hex.len() != 6 || !hex.is_ascii() {
        return None;
    }
    let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some((r as u32) << 16 | (g as u32) << 8 | b as u32)
}

/// The colours Twitch's website picks from for users who never chose one.
const DEFAULT_COLORS: [&str; 15] = [
    "#FF0000", "#0000FF", "#008000", "#B22222", "#FF7F50", "#9ACD32", "#FF4500", "#2E8B57",
    "#DAA520", "#D2691E", "#5F9EA0", "#1E90FF", "#FF69B4", "#8A2BE2", "#00FF7F",
];

/// The colour of the sender's name. Without one of their own, it is always the
/// same of Twitch's. The website picks another each time it is loaded.
pub fn sender_color(msg: &ChatMessage) -> Option<String> {
    let own = msg.color.clone().filter(|color| !color.is_empty());
    own.or_else(|| {
        let id: usize = msg.user_id.parse().ok()?;
        Some(DEFAULT_COLORS[id % DEFAULT_COLORS.len()].to_string())
    })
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
        color: sender_color(msg),
        badges,
        fragments: build_fragments(msg, registry),
        mentions_me: false,
        own: false,
        reply: msg.reply.as_ref().map(|r| ReplyRef {
            thread_id: r.thread_parent_id.clone(),
            display_name: r.parent_display_name.clone(),
            login: r.parent_login.clone(),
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
pub fn hidden_gift(
    batches: &mut BoundedMap<String, ()>,
    notice: &UserNotice,
    me: Option<&str>,
) -> bool {
    let Some(batch) = &notice.community_gift_id else {
        return false;
    };
    match notice.msg_id.as_str() {
        "submysterygift" | "anonsubmysterygift" => {
            batches.insert(batch.clone(), ());
            false
        }
        "subgift" | "anonsubgift" => {
            let to_me = me
                .zip(notice.recipient.as_deref())
                .is_some_and(|(me, to)| me.eq_ignore_ascii_case(to));
            !to_me && batches.contains_key(batch)
        }
        _ => false,
    }
}

/// Dims the message `msg_id` and returns the text of its notice; `None` when it
/// is not among `lines`.
pub fn dim_message(lines: &mut [Arc<Line>], msg_id: &str) -> Option<String> {
    for line in lines.iter_mut() {
        if line.id == msg_id && !line.deleted {
            Arc::make_mut(line).deleted = true;
        }
    }
    deleted_notice(lines, msg_id)
}

/// Whether the message `msg_id` is among `lines` and was deleted.
pub fn is_deleted(lines: &[Arc<Line>], msg_id: &str) -> bool {
    lines.iter().any(|line| line.id == msg_id && line.deleted)
}

/// Dims the messages a user (by id, or login when the id is unknown) sent up to
/// `ts`, the time of their ban or timeout: the recent messages repeat old ones,
/// after which the user may have written again. Returns the name to show.
pub fn dim_user(lines: &mut [Arc<Line>], login: &str, user_id: &str, ts: u64) -> String {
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
            name = NameStyle::current().full(&line.display_name, &line.login);
        }
        if !line.deleted && (ts == 0 || line.ts <= ts) {
            Arc::make_mut(line).deleted = true;
        }
    }
    name
}

/// Dims every message sent up to `ts`, the time the chat was cleared. Notices
/// and messages held by AutoMod are not part of the chat.
pub fn dim_all(lines: &mut [Arc<Line>], ts: u64) {
    for line in lines {
        let sent = !line.system && line.automod.is_none() && (ts == 0 || line.ts <= ts);
        if sent && !line.deleted {
            Arc::make_mut(line).deleted = true;
        }
    }
}

/// The time of a live event: `ts`, or now when Twitch sent none.
pub fn or_now(ts: u64) -> u64 {
    if ts == 0 { crate::time::now_ms() } else { ts }
}

/// Whether the notice of an event sent at `ts` is already among `lines`: the
/// recent messages fetched after a reconnect repeat events seen live.
pub fn notice_shown(lines: &[Arc<Line>], text: &str, ts: u64) -> bool {
    ts != 0
        && lines
            .iter()
            .any(|l| l.system && l.ts == ts && l.text == text)
}

fn deleted_notice(lines: &[Arc<Line>], msg_id: &str) -> Option<String> {
    let line = lines.iter().find(|l| l.id == msg_id)?;
    let name = match NameStyle::current().full(&line.display_name, &line.login) {
        name if name.is_empty() => "unknown".to_string(),
        name => name,
    };
    Some(format!("A message from {name} was deleted: {}", line.text))
}

/// The notice text for a ban/timeout: `<name> has been timed out for 10m.`
/// or `<name> has been permanently banned.`
pub fn moderation_notice(name: &str, duration_secs: Option<u64>) -> String {
    match duration_secs {
        Some(secs) if secs > 0 => {
            format!("{name} has been timed out for {}.", format_duration(secs))
        }
        _ => format!("{name} has been permanently banned."),
    }
}

/// The notice text for a stream that started or ended; `None` when the channel
/// was already so, or `before` is unknown (the first check of a tab).
pub fn live_notice(login: &str, before: Option<bool>, live: bool) -> Option<String> {
    let state = if live { "live" } else { "offline" };
    (before? != live).then(|| format!("{login} is now {state}."))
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

/// Whether the message was sent by the signed-in account `me`, and whether it
/// mentions that account. Our own messages are the ones Twitch echoed back,
/// sent from this app or from another device.
pub fn own_or_mention(msg: &ChatMessage, me: Option<&str>) -> (bool, bool) {
    let Some(me) = me else {
        return (false, false);
    };
    let own = msg.login.eq_ignore_ascii_case(me);
    (own, !own && mentions(&msg.text, me))
}

/// Marks the messages of and mentions of `me`, who has just signed in, instead
/// of those of the account before.
pub fn mark_lines_for(lines: &mut [Arc<Line>], me: Option<&str>) {
    for line in lines {
        if line.system || line.automod.is_some() {
            continue;
        }
        let marks = own_or_mention(&line.source, me);
        if marks != (line.own, line.mentions_me) {
            let line = Arc::make_mut(line);
            (line.own, line.mentions_me) = marks;
        }
    }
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
    lower[start..] == me
}

#[cfg(test)]
mod tests {
    use crate::bounded::BoundedMap;

    fn line(id: &str, user_id: &str, ts: u64) -> std::sync::Arc<super::Line> {
        let mut line = super::plain_line(id, "Bob", "hi");
        line.user_id = user_id.into();
        line.ts = ts;
        line.into()
    }

    #[test]
    fn a_malformed_colour_is_none() {
        assert!(super::parse_color("#1e90ff").is_some());
        for malformed in ["", "#fff", "#éaaaa", "#aéaaa", "€€", "#gggggg"] {
            assert!(super::parse_color(malformed).is_none(), "{malformed}");
        }
    }

    #[test]
    fn users_without_a_colour_always_get_the_same() {
        let color = |id: &str, own: Option<&str>| {
            super::sender_color(&crate::twitch::irc::ChatMessage {
                user_id: id.into(),
                color: own.map(String::from),
                ..Default::default()
            })
        };
        assert_eq!(color("31", None).as_deref(), Some("#0000FF"));
        assert_eq!(color("31", None), color("46", None));
        assert_ne!(color("31", None), color("32", None));
        assert_eq!(color("31", Some("#123456")).as_deref(), Some("#123456"));
        assert_eq!(color("31", Some("")), color("31", None));
        assert_eq!(color("", None), None);
    }

    #[test]
    fn a_held_message_is_settled_by_any_known_status() {
        use super::AutoModStatus;
        for (status, expected) in [
            ("approved", Some(AutoModStatus::Allowed)),
            ("Denied", Some(AutoModStatus::Denied)),
            ("EXPIRED", Some(AutoModStatus::Expired)),
            ("held", None),
        ] {
            assert_eq!(AutoModStatus::from_update(status), expected);
        }
    }

    #[test]
    fn another_account_gets_its_own_highlights() {
        let mut lines: Vec<std::sync::Arc<super::Line>> = [("Ann", "hi @bob"), ("Bob", "hi ann")]
            .map(|(name, text)| super::plain_line("", name, text).into())
            .into();
        lines.push({
            let mut notice = super::plain_line("", "", "bob is now live.");
            notice.system = true;
            notice.into()
        });
        let mut marks = |me| {
            super::mark_lines_for(&mut lines, me);
            let marks = lines.iter().map(|l| (l.own, l.mentions_me));
            marks.collect::<Vec<_>>()
        };
        let none = (false, false);
        assert_eq!(marks(Some("ann")), [(true, false), (false, true), none]);
        assert_eq!(marks(Some("bob")), [(false, true), (true, false), none]);
        assert_eq!(marks(None), [none; 3]);
    }

    #[test]
    fn a_timeout_dims_only_earlier_messages() {
        let mut lines = vec![line("a", "1", 10), line("b", "2", 11), line("c", "1", 30)];
        assert_eq!(super::dim_user(&mut lines, "bob", "1", 20), "Bob");
        let dimmed: Vec<bool> = lines.iter().map(|l| l.deleted).collect();
        assert_eq!(dimmed, [true, false, false]);
    }

    #[test]
    fn clearing_the_chat_dims_only_earlier_messages() {
        let mut notice = super::Line::clone(&line("n", "", 5));
        notice.system = true;
        let mut lines = vec![line("a", "1", 10), notice.into(), line("b", "2", 30)];
        super::dim_all(&mut lines, 20);
        let dimmed: Vec<bool> = lines.iter().map(|l| l.deleted).collect();
        assert_eq!(dimmed, [true, false, false]);
    }

    #[test]
    fn only_dimmed_messages_count_as_deleted() {
        let mut lines = vec![line("a", "1", 10), line("b", "2", 11), line("c", "3", 12)];
        super::dim_message(&mut lines, "a");
        super::dim_user(&mut lines, "bob", "2", 20);
        let deleted = ["a", "b", "c", "unknown"].map(|id| super::is_deleted(&lines, id));
        assert_eq!(deleted, [true, true, false, false]);
    }

    #[test]
    fn only_a_change_of_the_live_state_is_announced() {
        let notice = |before, live| super::live_notice("bob", before, live);
        assert_eq!(notice(None, true), None);
        assert_eq!(notice(None, false), None);
        assert_eq!(notice(Some(true), true), None);
        assert_eq!(notice(Some(false), true).unwrap(), "bob is now live.");
        assert_eq!(notice(Some(true), false).unwrap(), "bob is now offline.");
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
        let mut batches = BoundedMap::new(10);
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
