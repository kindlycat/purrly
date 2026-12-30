//! What the apps show for a line of the chat.

use std::collections::HashMap;

use purrly_core::chat::fragments::Fragment;
use purrly_core::chat::line::{AutoModStatus, Line, parse_color};
use purrly_core::chat::names::NameStyle;
use purrly_core::emotes::effects::Effects;
use purrly_core::emotes::emoji;
use purrly_core::images::files::image_dims;
use purrly_core::images::preview::clip_slug;

/// A line of the chat.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct Row {
    /// Stays the same when the row changes; no other row of the channel has it.
    pub key: u64,
    pub kind: RowKind,
    /// Twitch's id of the message; empty for notices.
    pub id: String,
    /// When it was sent, in unix milliseconds; 0 when unknown.
    pub time: u64,
    /// The sender's name as it is to be shown.
    pub name: String,
    pub login: String,
    /// What to write after an `@` to mention the sender; `None` if they cannot be.
    pub mention_name: Option<String>,
    /// The sender's id; empty when unknown.
    pub user_id: String,
    /// The sender's colour as `0xrrggbb`, if they chose one.
    pub color: Option<u32>,
    /// The images of the sender's badges.
    pub badges: Vec<String>,
    /// The sender is the broadcaster or a moderator.
    pub moderates: bool,
    /// What a moderator of the channel can do: pin the message, delete it, and
    /// time out or ban its sender.
    pub can_pin: bool,
    pub can_delete: bool,
    pub can_ban: bool,
    pub parts: Vec<Part>,
    /// The message as plain text.
    pub text: String,
    pub reply: Option<Reply>,
    /// The message was deleted, or its sender banned.
    pub deleted: bool,
    pub mentions_me: bool,
    pub own: bool,
    /// The sender's first message in this channel.
    pub first: bool,
    /// Set when AutoMod held the message for a moderator to review.
    pub hold: Option<Hold>,
    /// Why the row stands out, if it does. The user may not want that for some.
    pub highlight: Option<Highlight>,
}

/// For `highlight_colors`.
#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum Highlight {
    /// `color` is Twitch's name for it, such as `PRIMARY` or `BLUE`.
    Announcement {
        color: String,
    },
    Raid,
    /// Such as a subscription.
    Event,
    /// By AutoMod.
    Held,
    Own,
    First,
    Mention,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct Hold {
    /// Why it was held, in English.
    pub reason: String,
    pub status: HoldStatus,
    /// The blocked terms or links in the message.
    pub blocked: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum HoldStatus {
    /// Waiting to be allowed or denied.
    Pending,
    Allowed,
    Denied,
    /// Nobody reviewed it in time.
    Expired,
}

#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum RowKind {
    Message,
    /// A message written with `/me`: in the sender's colour, without a colon.
    Action,
    /// From Purrly or Twitch, without a sender.
    Notice,
    Announcement,
    /// A subscription, gift, raid or watch streak, which `text` describes. The
    /// row's own text is what the user wrote with it, often nothing.
    Event {
        text: String,
        raid: bool,
    },
}

/// The message a message replies to.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct Reply {
    /// The id of the message that started the thread.
    pub thread: String,
    pub name: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum Part {
    Text {
        text: String,
    },
    Link {
        text: String,
        url: String,
        /// It leads to a Twitch clip.
        clip: bool,
    },
    /// `color` is the mentioned user's, as `0xrrggbb`, if they were seen here.
    Mention {
        text: String,
        /// See `Row::mention_name`.
        name: Option<String>,
        color: Option<u32>,
    },
    Emote {
        name: String,
        /// What it stands for in the message.
        text: String,
        /// See `Client.image`.
        url: String,
        /// The size of the image in pixels; 0 when not known yet.
        width: u32,
        height: u32,
        /// To be drawn over the emote before it.
        overlay: bool,
        /// For `emote_size` and `decode_image`; 0 for none.
        effects: u32,
        /// Where it comes from, such as `7TV`.
        origin: String,
    },
}

/// The size in pixels of the image at `url` if it is known, or else 0.
pub fn image_size(url: &str, width: u32, height: u32) -> (u32, u32) {
    let known = (width > 0 && height > 0).then_some((width, height));
    known.or_else(|| image_dims(url)).unwrap_or((0, 0))
}

/// The name `shown` for the user `login` if it is their login in another case, and
/// otherwise the login: only that can be mentioned.
fn mention_name(shown: &str, login: &str) -> Option<String> {
    let same = shown.to_lowercase() == login.to_lowercase();
    (!login.is_empty()).then(|| if same { shown } else { login }.to_string())
}

/// `colors` are those of the users seen in the channel, by lowercase name.
pub fn row(key: u64, line: &Line, colors: &HashMap<String, String>) -> Row {
    let names = NameStyle::current();
    let kind = if line.system {
        RowKind::Notice
    } else if line.announcement.is_some() {
        RowKind::Announcement
    } else if let Some(text) = &line.event {
        RowKind::Event {
            text: text.clone(),
            raid: line.raid,
        }
    } else if line.action {
        RowKind::Action
    } else {
        RowKind::Message
    };
    let name = names.full(&line.display_name, &line.login);
    // Not from the images, which may not be loaded yet.
    let moderates = line
        .source
        .badges
        .iter()
        .any(|(set, _)| matches!(set.as_str(), "moderator" | "lead_moderator" | "broadcaster"));
    let known = !line.login.is_empty();
    let can_pin = known && !line.id.is_empty() && !line.deleted;
    // The messages of other moderators and the broadcaster can only be pinned.
    let spared = moderates && !line.own;
    Row {
        moderates,
        can_pin,
        can_delete: can_pin && !spared,
        can_ban: known && !line.own && !moderates,
        mention_name: mention_name(&name, &line.login),
        key,
        highlight: highlight(line),
        kind,
        id: line.id.clone(),
        time: line.ts,
        name,
        login: line.login.clone(),
        user_id: line.user_id.clone(),
        color: line.color.as_deref().and_then(parse_color),
        badges: line.badges.clone(),
        parts: parts(&line.fragments, colors),
        text: line.text.clone(),
        reply: line.reply.as_ref().map(|reply| Reply {
            thread: reply.thread_id.clone(),
            name: names.short(&reply.display_name, &reply.login).to_string(),
            text: reply.body.clone(),
        }),
        deleted: line.deleted,
        mentions_me: line.mentions_me,
        own: line.own,
        first: line.first_msg,
        hold: line.automod.as_ref().map(|hold| Hold {
            reason: hold.reason.replace('_', " "),
            status: match hold.status {
                AutoModStatus::Pending => HoldStatus::Pending,
                AutoModStatus::Allowed => HoldStatus::Allowed,
                AutoModStatus::Denied => HoldStatus::Denied,
                AutoModStatus::Expired => HoldStatus::Expired,
            },
            blocked: hold.blocked.clone(),
        }),
    }
}

/// The first reason counts, as in the desktop app.
fn highlight(line: &Line) -> Option<Highlight> {
    if !line.system {
        if let Some(color) = &line.announcement {
            let color = color.clone();
            return Some(Highlight::Announcement { color });
        }
        if line.event.is_some() {
            return Some(if line.raid {
                Highlight::Raid
            } else {
                Highlight::Event
            });
        }
    }
    let reasons = [
        (line.automod.is_some(), Highlight::Held),
        (line.own, Highlight::Own),
        (line.first_msg, Highlight::First),
        (line.mentions_me, Highlight::Mention),
    ];
    reasons
        .into_iter()
        .find_map(|(so, reason)| so.then_some(reason))
}

fn parts(fragments: &[Fragment], colors: &HashMap<String, String>) -> Vec<Part> {
    let mut parts: Vec<Part> = Vec::new();
    for fragment in fragments {
        let part = match fragment {
            Fragment::Text(text) => Part::Text { text: text.clone() },
            // Phones have their own pictures of emoji.
            Fragment::Emoji { code, tone } => Part::Text {
                text: match emoji::by_code(code) {
                    Some(emoji) => emoji::resolve_glyph(emoji, *tone),
                    None => emoji::glyph(code),
                },
            },
            Fragment::Link { url, text } => Part::Link {
                text: text.clone(),
                url: url.clone(),
                clip: clip_slug(url).is_some(),
            },
            Fragment::Mention { text, login } => Part::Mention {
                text: text.clone(),
                name: mention_name(text.strip_prefix('@').unwrap_or(text), login),
                color: colors.get(login).and_then(|color| parse_color(color)),
            },
            Fragment::Emote {
                name,
                text,
                url,
                width,
                height,
                zero_width,
                source,
                scope,
                effects: on_it,
                effect: _,
            } => {
                let (width, height) = image_size(url, *width, *height);
                Part::Emote {
                    name: name.clone(),
                    text: text.clone(),
                    url: url.clone(),
                    width,
                    height,
                    overlay: *zero_width,
                    effects: on_it.without(Effects::JOINED).bits(),
                    origin: source.label_with_scope(scope.as_ref()),
                }
            }
        };
        match (parts.last_mut(), part) {
            (Some(Part::Text { text: before }), Part::Text { text }) => before.push_str(&text),
            (_, part) => parts.push(part),
        }
    }
    parts
}

#[cfg(test)]
mod tests {
    use purrly_core::chat::line::plain_line;

    use super::{Highlight, highlight};

    #[test]
    fn the_first_reason_to_stand_out_counts() {
        let mut line = plain_line("1", "Someone", "hi");
        assert_eq!(highlight(&line), None);
        line.mentions_me = true;
        assert_eq!(highlight(&line), Some(Highlight::Mention));
        line.first_msg = true;
        assert_eq!(highlight(&line), Some(Highlight::First));
        line.own = true;
        assert_eq!(highlight(&line), Some(Highlight::Own));
        line.event = Some("raids".to_string());
        assert_eq!(highlight(&line), Some(Highlight::Event));
        line.raid = true;
        assert_eq!(highlight(&line), Some(Highlight::Raid));
        line.announcement = Some("BLUE".to_string());
        let color = "BLUE".to_string();
        assert_eq!(highlight(&line), Some(Highlight::Announcement { color }));
    }
}
