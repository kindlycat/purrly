//! The channel's poll, a card over the top of the chat. It can only be watched:
//! Twitch lets no other app vote, so a button opens its own page for that.

use gpui_kit::assets::IconName;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::*;

use super::App;
use super::chat_view::ChatRenderArgs;
use super::round_card::{RoundCard, Row, minutes, short_number};
use crate::time::now_ms;
use crate::twitch::polls::{Choice, Poll};

/// The question with its state, and when expanded the choices.
pub(super) fn render_poll(args: &ChatRenderArgs, cx: &mut Context<App>) -> Option<AnyElement> {
    let poll = args.tab.read(cx).shown_poll(cx)?;
    let color = cx.theme().colors.blue;
    let is_over = poll.status.is_over();
    let best = poll.best();
    let row = |choice: &Choice| {
        let won = is_over && best == Some(choice.votes);
        let votes = if choice.votes == 1 { "vote" } else { "votes" };
        Row {
            title: choice.title.clone(),
            details: format!("{} {votes}", short_number(choice.votes)),
            amount: choice.votes,
            color,
            won,
            lost: is_over && !won,
        }
    };
    let card = RoundCard {
        name: "poll",
        icon: IconName::Vote,
        id: poll.id.clone(),
        state: state_label(poll, now_ms()),
        title: poll.title.clone(),
        rows: poll.choices.iter().map(row).collect(),
        take_part: (!is_over).then_some("Vote on Twitch"),
        is_over,
    };
    Some(card.render(&args.tab, cx))
}

/// Says how long viewers can vote, or what won.
fn state_label(poll: &Poll, now: u64) -> String {
    if !poll.status.is_over() {
        return match poll.closes_at.saturating_sub(now) {
            0 => "Poll · closing".to_string(),
            left => format!("Poll · closes in {}", minutes(left)),
        };
    }
    let Some(best) = poll.best() else {
        return "Poll · no votes".to_string();
    };
    let mut winners = poll.choices.iter().filter(|choice| choice.votes == best);
    match (winners.next(), winners.next()) {
        (Some(winner), None) => format!("Poll · {} won", winner.title.trim()),
        _ => "Poll · tie".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::state_label;
    use crate::twitch::polls::{Choice, Poll, Status};

    #[test]
    fn tells_the_time_left_and_the_result() {
        let label = |status, votes: [u64; 3], now| {
            let choices = votes.iter().zip(["Cats ", "Dogs", "Both"]);
            let poll = Poll {
                id: "p".into(),
                title: String::new(),
                status,
                started_at: 0,
                closes_at: 90_000,
                ended_at: None,
                choices: choices
                    .map(|(votes, title)| Choice {
                        title: title.into(),
                        votes: *votes,
                    })
                    .collect(),
            };
            state_label(&poll, now)
        };
        assert_eq!(label(Status::Active, [1, 0, 0], 0), "Poll · closes in 1:30");
        assert_eq!(label(Status::Active, [1, 0, 0], 90_001), "Poll · closing");
        assert_eq!(label(Status::Ended, [5, 1, 2], 0), "Poll · Cats won");
        assert_eq!(label(Status::Ended, [5, 1, 5], 0), "Poll · tie");
        assert_eq!(label(Status::Ended, [0, 0, 0], 0), "Poll · no votes");
    }
}
