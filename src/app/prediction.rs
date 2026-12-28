//! The channel's prediction, a card over the top of the chat. It can only be
//! watched: Twitch lets no other app bet, so a button opens its own page for that.

use gpui_kit::assets::IconName;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::*;

use super::App;
use super::chat_view::ChatRenderArgs;
use super::round_card::{RoundCard, Row, minutes, short_number};
use crate::time::now_ms;
use crate::twitch::predictions::{Outcome, Prediction, Status};

/// The question with its state, and when expanded the outcomes.
pub(super) fn render_prediction(
    args: &ChatRenderArgs,
    cx: &mut Context<App>,
) -> Option<AnyElement> {
    let prediction = args.tab.read(cx).shown_prediction(cx)?;
    let colors = cx.theme().colors;
    let resolved = prediction.status == Status::Resolved;
    let row = |outcome: &Outcome| {
        let won = prediction.winner.as_ref() == Some(&outcome.id);
        let people = if outcome.users == 1 {
            "viewer"
        } else {
            "viewers"
        };
        Row {
            title: outcome.title.clone(),
            details: format!(
                "{} points · {} {people}",
                short_number(outcome.points),
                short_number(outcome.users)
            ),
            amount: outcome.points,
            color: if outcome.pink {
                colors.magenta
            } else {
                colors.blue
            },
            won,
            lost: resolved && !won,
        }
    };
    let card = RoundCard {
        name: "prediction",
        icon: IconName::Trophy,
        id: prediction.id.clone(),
        state: state_label(prediction, now_ms()),
        title: prediction.title.clone(),
        rows: prediction.outcomes.iter().map(row).collect(),
        take_part: (prediction.status == Status::Active).then_some("Bet on Twitch"),
        is_over: prediction.status.is_over(),
    };
    Some(card.render(&args.tab, cx))
}

/// Says how long viewers can bet, or what won.
fn state_label(prediction: &Prediction, now: u64) -> String {
    if prediction.status == Status::Active {
        let left = prediction.closes_at.saturating_sub(now);
        return format!("Prediction · closes in {}", minutes(left));
    }
    let won = |outcome: &&Outcome| prediction.winner.as_ref() == Some(&outcome.id);
    match prediction.outcomes.iter().find(won) {
        Some(outcome) => format!("Prediction · {} won", outcome.title.trim()),
        None => "Prediction · result".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::state_label;
    use crate::twitch::predictions::{Outcome, Prediction, Status};

    fn prediction(status: Status, points: &[u64]) -> Prediction {
        let outcomes = points.iter().enumerate().map(|(ix, points)| Outcome {
            id: ix.to_string(),
            title: String::new(),
            pink: false,
            points: *points,
            users: 1,
        });
        Prediction {
            id: "p".into(),
            title: String::new(),
            status,
            created_at: 0,
            closes_at: 90_000,
            ended_at: None,
            outcomes: outcomes.collect(),
            winner: None,
        }
    }

    #[test]
    fn tells_the_time_left_to_bet() {
        let active = prediction(Status::Active, &[]);
        assert_eq!(state_label(&active, 0), "Prediction · closes in 1:30");
        assert_eq!(state_label(&active, 85_500), "Prediction · closes in 0:05");
    }

    #[test]
    fn tells_what_won() {
        let mut resolved = prediction(Status::Resolved, &[5, 1]);
        assert_eq!(state_label(&resolved, 0), "Prediction · result");
        resolved.outcomes[1].title = "Lee ".into();
        resolved.winner = Some("1".into());
        assert_eq!(state_label(&resolved, 0), "Prediction · Lee won");
    }
}
