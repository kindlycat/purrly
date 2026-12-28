//! The channel's prediction, a card over the top of the chat. It can only be
//! watched: Twitch lets no other app bet, so a button opens its own page for that.

use gpui::prelude::FluentBuilder as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::*;

use super::App;
use super::chat_view::{ChatRenderArgs, top_card};
use crate::time::now_ms;
use crate::twitch::predictions::{Outcome, Prediction, Status};
use crate::ui::style;

/// Height of the outcomes when expanded; the rest is scrolled to.
const MAX_HEIGHT: Pixels = px(180.0);

/// The question with its state, and buttons to bet, to show the outcomes and to
/// hide it.
/// It looks like a notice, as it appears by itself.
pub(super) fn render_prediction(
    args: &ChatRenderArgs,
    cx: &mut Context<App>,
) -> Option<AnyElement> {
    let tab = args.tab.read(cx);
    let prediction = tab.shown_prediction(cx)?.clone();
    let expanded = tab.is_prediction_expanded(&prediction.id);
    let page = format!("https://www.twitch.tv/{}", tab.login);
    let colors = cx.theme().colors;
    let (chevron, action) = if expanded {
        (IconName::ChevronUp, "Collapse")
    } else {
        (IconName::ChevronDown, "Expand")
    };
    let bet = (prediction.status == Status::Active).then(|| {
        style::small_round_button("prediction-bet", IconName::ExternalLink, cx)
            .bg(style::notice_control_bg(&colors))
            .tooltip("Bet on Twitch")
            .on_click(move |_, _, cx| cx.open_url(&page))
    });
    let (tab, id) = (args.tab.clone(), prediction.id.clone());
    let toggle = style::small_round_button("prediction-expand", chevron, cx)
        .bg(style::notice_control_bg(&colors))
        .tooltip(action)
        .on_click(move |_, _, cx| {
            tab.update(cx, |tab, cx| tab.toggle_prediction_expanded(id.clone(), cx))
        });
    let (tab, id) = (args.tab.clone(), prediction.id.clone());
    let result = prediction.status.is_over();
    let hide = style::notice_close_button("prediction-hide", cx)
        .tooltip(if result {
            "Hide"
        } else {
            "Hide until the result"
        })
        .on_click(move |_, _, cx| {
            tab.update(cx, |tab, cx| tab.hide_prediction(id.clone(), result, cx))
        });
    let header = h_flex()
        .items_center()
        .gap(px(5.0))
        .text_xs()
        .text_color(colors.muted_foreground)
        .child(Icon::new(IconName::Trophy).xsmall())
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .child(state_label(&prediction, now_ms())),
        )
        .children(bet)
        .child(toggle)
        .child(hide);
    let title = div()
        .w_full()
        .text_sm()
        .font_weight(FontWeight::SEMIBOLD)
        .when(!expanded, |el| el.truncate())
        .child(prediction.title.clone());

    let outcomes = expanded.then(|| {
        let total = prediction.outcomes.iter().map(|o| o.points).sum();
        let render = |outcome: &Outcome| render_outcome(outcome, &prediction, total, cx);
        v_flex()
            // Named after the prediction, so that another one is not scrolled.
            .id(ElementId::Name(
                format!("prediction-{}", prediction.id).into(),
            ))
            .w_full()
            .gap(px(4.0))
            .max_h(MAX_HEIGHT)
            .overflow_y_scroll()
            .children(prediction.outcomes.iter().map(render))
    });
    let card = style::notice(&colors)
        .child(header)
        .child(title)
        .children(outcomes);
    Some(top_card(card, style::POPUP_RADIUS).into_any_element())
}

/// An outcome over a bar as long as its share of the points.
fn render_outcome(
    outcome: &Outcome,
    prediction: &Prediction,
    total: u64,
    cx: &gpui_kit::App,
) -> AnyElement {
    let colors = cx.theme().colors;
    let color = if outcome.pink {
        colors.magenta
    } else {
        colors.blue
    };
    let won = prediction.winner.as_ref() == Some(&outcome.id);
    let lost = prediction.status == Status::Resolved && !won;
    let share = share(outcome.points, total);
    let people = if outcome.users == 1 {
        "viewer"
    } else {
        "viewers"
    };
    h_flex()
        .w_full()
        .flex_none()
        .items_center()
        .gap(px(6.0))
        .px(px(7.0))
        .py(px(2.0))
        .rounded(px(5.0))
        .bg(bar(share, color, style::notice_control_bg(&colors)))
        .text_xs()
        .when(lost, |el| el.opacity(0.6))
        .when(won, |el| {
            el.font_weight(FontWeight::SEMIBOLD)
                .child(Icon::new(IconName::Check).xsmall())
        })
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .child(outcome.title.clone()),
        )
        .child(
            div()
                .flex_none()
                .text_color(colors.muted_foreground)
                .child(format!(
                    "{} points · {} {people}",
                    short_number(outcome.points),
                    short_number(outcome.users)
                )),
        )
        .child(div().flex_none().child(format!("{:.0}%", share * 100.0)))
        .into_any_element()
}

/// A background filled with `color` up to `share`. An element of its own for the
/// filled part would stick out of the rounded corners: they do not clip.
fn bar(share: f32, color: Hsla, empty: Hsla) -> Background {
    let filled = empty.blend(color.opacity(0.35));
    if share <= 0.0 {
        return empty.into();
    }
    if share >= 1.0 {
        return filled.into();
    }
    linear_gradient(
        90.0,
        linear_color_stop(filled, share),
        // A step, not a transition.
        linear_color_stop(empty, share + 0.001),
    )
}

/// The part of all points, from 0 to 1.
fn share(points: u64, total: u64) -> f32 {
    if total == 0 {
        return 0.0;
    }
    (points as f64 / total as f64) as f32
}

/// Says how long viewers can bet, or what won.
fn state_label(prediction: &Prediction, now: u64) -> String {
    if prediction.status == Status::Active {
        let left = prediction.closes_at.saturating_sub(now).div_ceil(1000);
        return format!("Prediction · closes in {}:{:02}", left / 60, left % 60);
    }
    let won = |outcome: &&Outcome| prediction.winner.as_ref() == Some(&outcome.id);
    match prediction.outcomes.iter().find(won) {
        Some(outcome) => format!("Prediction · {} won", outcome.title.trim()),
        None => "Prediction · result".to_string(),
    }
}

/// A number in at most four digits, such as `12.3K`. Rounded down, so that it
/// never says more than there is.
fn short_number(number: u64) -> String {
    let (unit, name) = match number {
        0..1_000 => return number.to_string(),
        1_000..1_000_000 => (1_000, "K"),
        1_000_000..1_000_000_000 => (1_000_000, "M"),
        _ => (1_000_000_000, "B"),
    };
    let tenths = number / (unit / 10);
    match (tenths / 10, tenths % 10) {
        (whole, tenth) if whole < 100 && tenth > 0 => format!("{whole}.{tenth}{name}"),
        (whole, _) => format!("{whole}{name}"),
    }
}

#[cfg(test)]
mod tests {
    use super::{share, short_number, state_label};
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

    #[test]
    fn shares_of_nothing_are_zero() {
        assert_eq!(share(0, 0), 0.0);
        assert_eq!(share(1, 4), 0.25);
    }

    #[test]
    fn numbers_are_short() {
        for (number, text) in [
            (999, "999"),
            (1_000, "1K"),
            (12_345, "12.3K"),
            (999_999, "999K"),
            (13_964_824, "13.9M"),
            (2_000_000_000, "2B"),
        ] {
            assert_eq!(short_number(number), text);
        }
    }
}
