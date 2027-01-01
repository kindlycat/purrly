//! What is shown over the top of the chat: the pinned message, the prediction
//! and the poll.

use std::sync::Arc;

use purrly_core::chat::line::Line;
use purrly_core::chat::names::NameStyle;
use purrly_core::chat::state::ChatState;
use purrly_core::twitch::polls::Poll;
use purrly_core::twitch::predictions::Prediction;

use crate::row::{Row, row};

#[derive(Debug, Clone, Default, PartialEq, uniffi::Record)]
pub struct Cards {
    pub pin: Option<Pin>,
    pub prediction: Option<Round>,
    pub poll: Option<Round>,
}

/// The message pinned in the channel.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct Pin {
    /// The message, without its time. Its `key` means nothing.
    pub row: Row,
    /// Who pinned it, as names are shown. Empty when unknown.
    pub by: String,
    /// When it is unpinned by itself, in unix milliseconds; `None` for the end
    /// of the stream.
    pub ends_at: Option<u64>,
}

/// A prediction or a poll. It can only be watched: Twitch lets no other app take
/// part.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct Round {
    pub id: String,
    pub title: String,
    /// Until when viewers can take part, in unix milliseconds; `None` for a
    /// result.
    pub closes_at: Option<u64>,
    /// When it is to be hidden unless something new is told, in unix
    /// milliseconds.
    pub shown_until: Option<u64>,
    pub options: Vec<RoundOption>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RoundOption {
    pub title: String,
    /// Its points or votes.
    pub amount: u64,
    /// How many viewers bet on it; `None` in a poll.
    pub viewers: Option<u64>,
    /// Twitch shows it in pink, not in blue.
    pub pink: bool,
    /// Several can win a poll, or none if nobody voted.
    pub won: bool,
}

/// The row made for a pinned message, with the line it was made of. Holding the
/// line makes a change to it a copy, so the two can be told apart.
pub type PinnedRow = (Arc<Line>, Row);

impl Cards {
    /// What there is to see in the channel at the time `now`. The row of the
    /// pinned message is taken from `made` unless that message changed.
    pub fn of(state: &ChatState, now: u64, made: &mut Option<PinnedRow>) -> Self {
        let prediction = state.prediction.as_ref();
        let poll = state.poll.as_ref();
        if let Some(pin) = &state.pin
            && !matches!(made, Some((line, _)) if Arc::ptr_eq(line, &pin.line))
        {
            let new = row(0, &pin.line, &state.user_colors);
            *made = Some((pin.line.clone(), new));
        }
        Self {
            pin: state
                .pin
                .as_ref()
                .zip(made.as_ref())
                .map(|(pin, (_, row))| Pin {
                    row: row.clone(),
                    by: NameStyle::current().full(&pin.by_name, &pin.by_login),
                    ends_at: pin.ends_at,
                }),
            prediction: prediction.filter(|p| p.is_current(now)).map(Round::from),
            poll: poll.filter(|p| p.is_current(now)).map(Round::from),
        }
    }
}

impl From<&Prediction> for Round {
    fn from(prediction: &Prediction) -> Self {
        let options = prediction.outcomes.iter().map(|outcome| RoundOption {
            title: outcome.title.trim().to_string(),
            amount: outcome.points,
            viewers: Some(outcome.users),
            pink: outcome.pink,
            won: prediction.winner.as_ref() == Some(&outcome.id),
        });
        Self {
            id: prediction.id.clone(),
            title: prediction.title.clone(),
            closes_at: (!prediction.status.is_over()).then_some(prediction.closes_at),
            shown_until: prediction.shown_until(),
            options: options.collect(),
        }
    }
}

impl From<&Poll> for Round {
    fn from(poll: &Poll) -> Self {
        let best = poll.best().filter(|_| poll.status.is_over());
        let options = poll.choices.iter().map(|choice| RoundOption {
            title: choice.title.trim().to_string(),
            amount: choice.votes,
            viewers: None,
            pink: false,
            won: best == Some(choice.votes),
        });
        Self {
            id: poll.id.clone(),
            title: poll.title.clone(),
            closes_at: (!poll.status.is_over()).then_some(poll.closes_at),
            shown_until: poll.shown_until(),
            options: options.collect(),
        }
    }
}
