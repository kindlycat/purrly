//! The pinned message, floating over the top of the chat.

use gpui::prelude::FluentBuilder as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::*;

use super::App;
use super::chat_view::{ChatHandlers, ChatRenderArgs, ChatRowStyles, LineRow};
use super::commands::Outcome;
use super::message_row::{line_items, name_click};
use crate::chat::{ChatTab, NameStyle};
use crate::command::parse_duration;
use crate::config;
use crate::time::now_ms;
use crate::ui::chatline::{ChatLine, cover_emotes_around};
use crate::ui::style;

/// How many lines of text it shows when expanded; the rest of a longer one is
/// scrolled to.
const MAX_LINES: f32 = 4.0;

/// Width of the part where a line that is too long fades out.
const FADE: Pixels = px(32.0);

/// Space above it.
const TOP: Pixels = px(2.0);

/// The times that Twitch takes, in seconds.
const TIME_RANGE: std::ops::RangeInclusive<u64> = 30..=1800;

/// The times to choose from, in minutes.
const TIMES: [[u64; 3]; 2] = [[1, 5, 10], [15, 20, 30]];

/// The popover to choose when the pinned message is unpinned.
pub(super) struct PinTimerPopup {
    /// The id of the message.
    id: String,
    /// The button that opened it, in window coordinates.
    position: Point<Pixels>,
    /// For another time than those to choose from.
    input: Entity<InputState>,
    /// What was typed is no time that Twitch takes.
    bad_input: bool,
}

impl App {
    /// Pins the message with this id for everyone.
    pub(super) fn pin_message(
        &mut self,
        tab: &Entity<ChatTab>,
        id: String,
        cx: &mut Context<Self>,
    ) {
        let Some(helix) = self.helix_or_notice("pin messages", tab, cx) else {
            return;
        };
        let failure = "Failed to pin the message".to_string();
        self.request(
            helix,
            tab,
            failure,
            None,
            cx,
            async move |helix, channel, me| {
                helix.pin_message(channel, me, &id).await?;
                Ok(Outcome::Pinned(id))
            },
        );
    }

    fn open_pin_timer(
        &mut self,
        id: String,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Seconds"));
        cx.subscribe_in(
            &input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => this.apply_typed_pin_time(window, cx),
                InputEvent::Change => this.set_bad_pin_time(false, cx),
                _ => {}
            },
        )
        .detach();
        // Esc closes the popover from there, too.
        input.update(cx, |input, cx| input.focus(window, cx));
        self.popups.pin_timer = Some(PinTimerPopup {
            id,
            position,
            input,
            bad_input: false,
        });
        self.changed(cx);
    }

    /// Applies the time typed in the popover.
    fn apply_typed_pin_time(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(popup), Some(tab)) = (&self.popups.pin_timer, self.tabs.get(self.active)) else {
            return;
        };
        let typed = popup.input.read(cx).value().to_string();
        if typed.trim().is_empty() {
            return;
        }
        let Some(secs) = typed_time(&typed) else {
            self.set_bad_pin_time(true, cx);
            return;
        };
        let (tab, id) = (tab.clone(), popup.id.clone());
        self.set_pin_duration(&tab, id, Some(secs), cx);
        self.close_pin_timer(window, cx);
    }

    /// Shows or hides the note about which times can be typed.
    fn set_bad_pin_time(&mut self, bad: bool, cx: &mut Context<Self>) {
        if let Some(popup) = &mut self.popups.pin_timer
            && popup.bad_input != bad
        {
            popup.bad_input = bad;
            self.changed(cx);
        }
    }

    pub(super) fn close_pin_timer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.popups.pin_timer = None;
        self.focus_message_input(window, cx);
        self.changed(cx);
    }

    /// Unpins the pinned message with this id after `secs` from now, or when
    /// the stream ends.
    fn set_pin_duration(
        &mut self,
        tab: &Entity<ChatTab>,
        id: String,
        secs: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        let Some(helix) = self.helix_or_notice("change pinned messages", tab, cx) else {
            return;
        };
        let failure = "Failed to change when the message is unpinned".to_string();
        self.request(
            helix,
            tab,
            failure,
            None,
            cx,
            async move |helix, channel, me| {
                helix.set_pin_duration(channel, me, &id, secs).await?;
                let ends_at = secs.map(|secs| now_ms() + secs * 1000);
                Ok(Outcome::PinEnds(id, ends_at))
            },
        );
    }

    /// The popover to choose when the pinned message of `tab`, the active one,
    /// is unpinned, if it is open. It closes when that message is gone.
    pub(super) fn render_pin_timer(
        &mut self,
        tab: &Entity<ChatTab>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let popup = self.popups.pin_timer.as_ref()?;
        let pin = tab.read(cx).shown_pin(cx);
        let Some(pin) = pin.filter(|pin| pin.line.id == popup.id) else {
            self.popups.pin_timer = None;
            return None;
        };
        let colors = cx.theme().colors;
        let now = time_left(pin.ends_at, now_ms());
        let choice = |name: String, label: String, secs: Option<u64>| {
            let (tab, id) = (tab.clone(), popup.id.clone());
            style::pill_button(ElementId::Name(name.into()), label).on_click(cx.listener(
                move |this, _, window, cx| {
                    this.set_pin_duration(&tab, id.clone(), secs, cx);
                    this.close_pin_timer(window, cx);
                },
            ))
        };
        let times = TIMES.map(|row| {
            h_flex().w_full().gap(px(6.0)).children(row.map(|minutes| {
                let label = format!("{minutes} min");
                // All as wide, whatever their text.
                choice(format!("pin-time-{minutes}"), label, Some(minutes * 60))
                    .flex_1()
                    .min_w_0()
            }))
        });
        let stream_end = choice(
            "pin-time-stream".into(),
            "When the stream ends".into(),
            None,
        );
        let typed = h_flex()
            .w_full()
            .gap(px(6.0))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Input::new(&popup.input).xsmall()),
            )
            .child(style::pill_button("pin-time-typed", "Set").on_click(
                cx.listener(|this, _, window, cx| this.apply_typed_pin_time(window, cx)),
            ));
        let bad_input = popup.bad_input.then(|| {
            div()
                .px(px(4.0))
                .text_xs()
                .text_color(colors.danger)
                .child("Type 30 to 1800 seconds, or like 10m.")
        });
        let panel = style::popup(&colors)
            .id("pin-timer")
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    this.close_pin_timer(window, cx);
                    cx.stop_propagation();
                }
            }))
            .w(px(224.0))
            .child(style::popup_heading("Unpin after", None))
            .child(
                v_flex()
                    .px(px(10.0))
                    .pb(px(10.0))
                    .gap(px(6.0))
                    .children(times)
                    .child(typed)
                    .children(bad_input)
                    .child(stream_end.w_full())
                    .child(
                        div()
                            .px(px(4.0))
                            .text_xs()
                            .text_color(colors.muted_foreground)
                            .child(now),
                    ),
            );
        // Below the button, with the right corner at it.
        let position = popup.position + point(px(12.0), px(14.0));
        let anchored = anchored()
            .anchor(Anchor::TopRight)
            .position(position)
            .snap_to_window()
            .child(panel);
        Some(
            div()
                .absolute()
                .inset_0()
                .id("pin-timer-backdrop")
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| this.close_pin_timer(window, cx)),
                )
                .child(deferred(anchored).with_priority(gpui_kit::base::POPUP_PRIORITY))
                .into_any_element(),
        )
    }

    /// Unpins the message with this id for everyone.
    fn unpin_message(&mut self, tab: &Entity<ChatTab>, id: String, cx: &mut Context<Self>) {
        let Some(helix) = self.helix_or_notice("unpin messages", tab, cx) else {
            return;
        };
        let failure = "Failed to unpin the message".to_string();
        self.request(
            helix,
            tab,
            failure,
            None,
            cx,
            async move |helix, channel, me| {
                helix.unpin_message(channel, me, &id).await?;
                Ok(Outcome::Unpinned(id))
            },
        );
    }
}

/// The seconds typed as a number or like `10m`, if Twitch takes that time.
fn typed_time(typed: &str) -> Option<u64> {
    parse_duration(typed.trim()).filter(|secs| TIME_RANGE.contains(secs))
}

/// Says when a message that is pinned until `ends_at` is unpinned.
fn time_left(ends_at: Option<u64>, now: u64) -> String {
    let Some(ends_at) = ends_at else {
        return "Now pinned until the stream ends".to_string();
    };
    match ends_at.saturating_sub(now) {
        ..60_000 => "Now unpins in less than 1 min".to_string(),
        left => format!("Now unpins in {} min", left.div_ceil(60_000)),
    }
}

/// The message with who pinned it, and buttons to unpin it now or later (for
/// moderators and the broadcaster), to expand it if it is too long for one line,
/// and to hide it. Until expanded it is a single line.
pub(super) fn render_pinned_message(
    args: &ChatRenderArgs,
    handlers: &ChatHandlers,
    styles: ChatRowStyles,
    cx: &mut Context<App>,
) -> Option<AnyElement> {
    let tab = args.tab.read(cx);
    let pin = tab.shown_pin(cx)?;
    let row = LineRow::from(pin.line.clone());
    let label = if pin.by_name.is_empty() {
        "Pinned".to_string()
    } else {
        let name = NameStyle::current().full(&pin.by_name, &pin.by_login);
        format!("Pinned by {name}")
    };
    let expanded = tab.is_pin_expanded(&row.id);
    let overflows = tab.pin_overflows;
    let can_unpin = args.authorized && tab.can_moderate();
    let user_colors = tab.user_colors.clone();
    let colors = cx.theme().colors;
    let background = style::raised_bg(&colors);
    let items = line_items(&row, background, &user_colors, styles.link, cx);
    let settings = config::settings();
    let (tab, id) = (args.tab.clone(), row.id.clone());
    let (chevron, action) = if expanded {
        (IconName::ChevronUp, "Collapse")
    } else {
        (IconName::ChevronDown, "Expand")
    };
    // Nothing to expand if all of it is shown.
    let toggle = (expanded || overflows).then(|| {
        let (tab, id) = (tab.clone(), id.clone());
        style::small_round_button("pinned-expand", chevron, cx)
            .tooltip(action)
            .on_click(move |_, _, cx| {
                tab.update(cx, |tab, cx| tab.toggle_pin_expanded(id.clone(), cx))
            })
    });
    let unpin = can_unpin.then(|| {
        let (tab, id) = (tab.clone(), id.clone());
        style::small_round_button("pinned-unpin", IconName::PinOff, cx)
            .tooltip("Unpin for everyone")
            .on_click(cx.listener(move |this, _, _, cx| this.unpin_message(&tab, id.clone(), cx)))
    });
    let timer = can_unpin.then(|| {
        let id = id.clone();
        style::small_round_button("pinned-timer", IconName::Clock, cx)
            .tooltip("Choose when to unpin")
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                this.open_pin_timer(id.clone(), event.position(), window, cx)
            }))
    });
    let header = h_flex()
        .items_center()
        .gap(px(5.0))
        .text_xs()
        .text_color(colors.muted_foreground)
        .child(Icon::new(IconName::Pin).xsmall())
        .child(div().flex_1().min_w_0().truncate().child(label))
        .children(unpin)
        .children(timer)
        .children(toggle)
        .child(
            style::close_button("pinned-hide", cx)
                .tooltip("Hide until Purrly is restarted")
                .on_click(move |_, _, cx| tab.update(cx, |tab, cx| tab.hide_pin(id.clone(), cx))),
        );
    let line = if expanded {
        ChatLine::new("pinned-line", items)
    } else {
        ChatLine::single_line("pinned-line", items)
    };
    let line = line
        .external_emotes(true)
        .scrolling(args.scrolling)
        .on_tag_click(name_click(handlers, row.deleted));
    let message = div().w_full().text_size(px(settings.font_size));
    let message = if expanded {
        // Named after the message, so that another one is not scrolled down.
        message
            .id(ElementId::Name(format!("pinned-{}", row.id).into()))
            .max_h(px(styles.line_height * MAX_LINES))
            .overflow_y_scroll()
            .child(line)
            .into_any_element()
    } else {
        // A line that is too long fades out at the end.
        let fade = linear_gradient(
            90.0,
            linear_color_stop(background.opacity(0.0), 0.0),
            linear_color_stop(background, 1.0),
        );
        let tab = args.tab.clone();
        let measure = canvas(
            move |line, window, cx| {
                // The mask is the visible part. Sizes are rounded to pixels.
                let visible = window.content_mask().bounds;
                let overflows = line.right() > visible.right() + px(1.0);
                if tab.read(cx).pin_overflows != overflows {
                    // Changes made while drawing would not be drawn.
                    cx.defer(move |cx| {
                        tab.update(cx, |tab, cx| tab.set_pin_overflows(overflows, cx))
                    });
                }
            },
            |_, (), _, _| {},
        )
        .absolute()
        .inset_0();
        message
            .relative()
            .flex()
            .overflow_hidden()
            // As wide as the whole line, not as the card.
            .child(div().relative().flex_none().child(line).child(measure))
            .when(overflows, |el| {
                el.child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .right_0()
                        .w(FADE)
                        .bg(fade),
                )
            })
            .into_any_element()
    };
    let tab = args.tab.clone();
    // First in the card: the emotes of the chat are registered by now, and
    // those of the pinned message, which are not to be covered, are not yet.
    let cover = canvas(
        move |bounds, _, cx| {
            let space = bounds.size.height + TOP;
            if tab.read(cx).pin_space != space {
                // Changes made while drawing would not be drawn.
                cx.defer(move |cx| tab.update(cx, |tab, cx| tab.set_pin_space(space, cx)));
            }
        },
        |bounds, (), _, _| cover_emotes_around(bounds, style::BLOCK_RADIUS),
    )
    .absolute()
    .inset_0();
    Some(
        v_flex()
            .absolute()
            .top(TOP)
            .left(px(style::EDGE))
            .right(px(style::EDGE))
            .occlude()
            .px(px(style::BLOCK_PADDING))
            .py(px(6.0))
            .gap(px(3.0))
            .rounded(style::BLOCK_RADIUS)
            .bg(background)
            .shadow_md()
            .child(cover)
            .child(header)
            .child(message)
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::{time_left, typed_time};

    #[test]
    fn takes_only_times_that_twitch_takes() {
        assert_eq!(typed_time(" 90 "), Some(90));
        assert_eq!(typed_time("10m"), Some(600));
        assert_eq!(typed_time("30"), Some(30));
        assert_eq!(typed_time("1800"), Some(1800));
        for bad in ["29", "1801", "0", "1h", "soon"] {
            assert_eq!(typed_time(bad), None, "{bad}");
        }
    }

    #[test]
    fn tells_when_a_message_is_unpinned() {
        assert_eq!(time_left(None, 0), "Now pinned until the stream ends");
        assert_eq!(time_left(Some(300_000), 0), "Now unpins in 5 min");
        assert_eq!(time_left(Some(300_000), 1_000), "Now unpins in 5 min");
        assert_eq!(time_left(Some(300_000), 240_000), "Now unpins in 1 min");
        assert_eq!(
            time_left(Some(300_000), 299_000),
            "Now unpins in less than 1 min"
        );
    }
}
