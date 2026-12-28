//! The card of a prediction or a poll over the top of the chat.

use gpui::prelude::FluentBuilder as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::*;

use super::App;
use super::chat_view::top_card;
use crate::chat::ChatTab;
use crate::ui::style;

/// Height of the options when expanded; the rest is scrolled to.
const MAX_HEIGHT: Pixels = px(180.0);

/// An option that viewers can choose.
pub(super) struct Row {
    pub(super) title: String,
    pub(super) details: String,
    /// Its points or votes. Their share of all is the length of its bar.
    pub(super) amount: u64,
    pub(super) color: Hsla,
    pub(super) won: bool,
    pub(super) lost: bool,
}

pub(super) struct RoundCard {
    /// What it is, for the ids of its elements.
    pub(super) name: &'static str,
    pub(super) icon: IconName,
    pub(super) id: String,
    /// The small line above the question.
    pub(super) state: String,
    pub(super) title: String,
    pub(super) rows: Vec<Row>,
    /// The hint of the button that opens the channel on Twitch to take part, while
    /// that is possible.
    pub(super) take_part: Option<&'static str>,
    pub(super) is_over: bool,
}

impl RoundCard {
    /// The question with its state, and buttons to take part, to show the options
    /// and to hide it. It looks like a notice, as it appears by itself.
    pub(super) fn render(self, tab: &Entity<ChatTab>, cx: &mut Context<App>) -> AnyElement {
        let colors = cx.theme().colors;
        let expanded = tab.read(cx).is_round_expanded(&self.id);
        let element_id = |part: &str| ElementId::Name(format!("{}-{part}", self.name).into());
        let (chevron, action) = if expanded {
            (IconName::ChevronUp, "Collapse")
        } else {
            (IconName::ChevronDown, "Expand")
        };
        let page = format!("https://www.twitch.tv/{}", tab.read(cx).login);
        let take_part = self.take_part.map(|hint| {
            style::small_round_button(element_id("take-part"), IconName::ExternalLink, cx)
                .bg(style::notice_control_bg(&colors))
                .tooltip(hint)
                .on_click(move |_, _, cx| cx.open_url(&page))
        });
        let (entity, id) = (tab.clone(), self.id.clone());
        let toggle = style::small_round_button(element_id("expand"), chevron, cx)
            .bg(style::notice_control_bg(&colors))
            .tooltip(action)
            .on_click(move |_, _, cx| {
                entity.update(cx, |tab, cx| tab.toggle_round_expanded(id.clone(), cx))
            });
        let (entity, id, is_over) = (tab.clone(), self.id.clone(), self.is_over);
        let hide = style::notice_close_button(element_id("hide"), cx)
            .tooltip(if is_over {
                "Hide"
            } else {
                "Hide until the result"
            })
            .on_click(move |_, _, cx| {
                entity.update(cx, |tab, cx| tab.hide_round(id.clone(), is_over, cx))
            });
        // Named after the round, so that another one is not scrolled.
        let list_id = element_id(&self.id);
        let header = h_flex()
            .items_center()
            .gap(px(5.0))
            .text_xs()
            .text_color(colors.muted_foreground)
            .child(Icon::new(self.icon).xsmall())
            .child(div().flex_1().min_w_0().truncate().child(self.state))
            .children(take_part)
            .child(toggle)
            .child(hide);
        let title = div()
            .w_full()
            .text_sm()
            .font_weight(FontWeight::SEMIBOLD)
            .when(!expanded, |el| el.truncate())
            .child(self.title);
        let rows = expanded.then(|| {
            let total = self.rows.iter().map(|row| row.amount).sum();
            v_flex()
                .id(list_id)
                .w_full()
                .gap(px(4.0))
                .max_h(MAX_HEIGHT)
                .overflow_y_scroll()
                .children(self.rows.into_iter().map(|row| render_row(row, total, cx)))
        });
        let card = style::notice(&colors)
            .child(header)
            .child(title)
            .children(rows);
        top_card(card, style::POPUP_RADIUS).into_any_element()
    }
}

/// An option over a bar as long as its share.
fn render_row(row: Row, total: u64, cx: &gpui_kit::App) -> AnyElement {
    let colors = cx.theme().colors;
    let share = share(row.amount, total);
    h_flex()
        .w_full()
        .flex_none()
        .items_center()
        .gap(px(6.0))
        .px(px(7.0))
        .py(px(2.0))
        .rounded(px(5.0))
        .bg(bar(share, row.color, style::notice_control_bg(&colors)))
        .text_xs()
        .when(row.lost, |el| el.opacity(0.6))
        .when(row.won, |el| {
            el.font_weight(FontWeight::SEMIBOLD)
                .child(Icon::new(IconName::Check).xsmall())
        })
        .child(div().flex_1().min_w_0().truncate().child(row.title))
        .child(
            div()
                .flex_none()
                .text_color(colors.muted_foreground)
                .child(row.details),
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

/// The part of all points or votes, from 0 to 1.
fn share(amount: u64, total: u64) -> f32 {
    if total == 0 {
        return 0.0;
    }
    (amount as f64 / total as f64) as f32
}

/// This many milliseconds as minutes and seconds.
pub(super) fn minutes(ms: u64) -> String {
    let secs = ms.div_ceil(1000);
    format!("{}:{:02}", secs / 60, secs % 60)
}

/// A number in at most four digits, such as `12.3K`. Rounded down, so that it
/// never says more than there is.
pub(super) fn short_number(number: u64) -> String {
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
    use super::{share, short_number};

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
