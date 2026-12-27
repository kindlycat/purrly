//! What the apps show for a line of the chat.

use std::collections::HashMap;

use purrly_core::chat::fragments::Fragment;
use purrly_core::chat::line::{Line, parse_color};
use purrly_core::chat::names::NameStyle;
use purrly_core::emotes::effects::Effects;
use purrly_core::emotes::emoji;
use purrly_core::images::files::image_dims;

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
    /// The sender's colour as `0xrrggbb`, if they chose one.
    pub color: Option<u32>,
    /// The images of the sender's badges.
    pub badges: Vec<String>,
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
}

#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum RowKind {
    Message,
    /// A message written with `/me`: in the sender's colour, without a colon.
    Action,
    /// From Purrly or Twitch, without a sender.
    Notice,
    /// `color` is Twitch's name for it, such as `PRIMARY` or `BLUE`.
    Announcement {
        color: String,
    },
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
    },
    /// `color` is the mentioned user's, as `0xrrggbb`, if they were seen here.
    Mention {
        text: String,
        login: String,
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
        effects: Vec<Effect>,
        /// Where it comes from, such as `7TV`.
        origin: String,
    },
}

/// How an emote is to be changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum Effect {
    FlipX,
    FlipY,
    /// Twice as wide.
    Wide,
    /// Four times as wide as high.
    ExtraWide,
    TurnLeft,
    TurnRight,
    Cursed,
    Red,
    Party,
    Rainbow,
    Shake,
    /// Five times as fast.
    FastShake,
    Spin,
    Slide,
    Arrive,
    Leave,
    Jam,
    Bounce,
    /// Without a gap to the emote before.
    Joined,
}

fn effects(effects: Effects) -> Vec<Effect> {
    const ALL: [(Effects, Effect); 19] = [
        (Effects::FLIP_X, Effect::FlipX),
        (Effects::FLIP_Y, Effect::FlipY),
        (Effects::WIDE, Effect::Wide),
        (Effects::EXTRA_WIDE, Effect::ExtraWide),
        (Effects::TURN_LEFT, Effect::TurnLeft),
        (Effects::TURN_RIGHT, Effect::TurnRight),
        (Effects::CURSED, Effect::Cursed),
        (Effects::RED, Effect::Red),
        (Effects::PARTY, Effect::Party),
        (Effects::RAINBOW, Effect::Rainbow),
        (Effects::SHAKE, Effect::Shake),
        (Effects::FAST_SHAKE, Effect::FastShake),
        (Effects::SPIN, Effect::Spin),
        (Effects::SLIDE, Effect::Slide),
        (Effects::ARRIVE, Effect::Arrive),
        (Effects::LEAVE, Effect::Leave),
        (Effects::JAM, Effect::Jam),
        (Effects::BOUNCE, Effect::Bounce),
        (Effects::JOINED, Effect::Joined),
    ];
    let known = ALL.into_iter().filter(|(flag, _)| effects.has(*flag));
    known.map(|(_, effect)| effect).collect()
}

/// `colors` are those of the users seen in the channel, by lowercase name.
pub fn row(key: u64, line: &Line, colors: &HashMap<String, String>) -> Row {
    let names = NameStyle::current();
    let kind = if line.system {
        RowKind::Notice
    } else if let Some(color) = &line.announcement {
        RowKind::Announcement {
            color: color.clone(),
        }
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
    Row {
        key,
        kind,
        id: line.id.clone(),
        time: line.ts,
        name: names.full(&line.display_name, &line.login),
        login: line.login.clone(),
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
    }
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
            },
            Fragment::Mention { text, login } => Part::Mention {
                text: text.clone(),
                login: login.clone(),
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
                let known = (*width > 0 && *height > 0).then_some((*width, *height));
                let (width, height) = known.or_else(|| image_dims(url)).unwrap_or((0, 0));
                Part::Emote {
                    name: name.clone(),
                    text: text.clone(),
                    url: url.clone(),
                    width,
                    height,
                    overlay: *zero_width,
                    effects: effects(*on_it),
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
