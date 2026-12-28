//! The look the main window and the image viewer share: colours derived from
//! the theme, round toolbars and buttons, and the popup panels.

use gpui::prelude::FluentBuilder as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::theme::ThemeColor;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::*;

/// A corner radius larger than any button, which rounds it into a pill.
pub const PILL: Pixels = px(999.0);

/// Space between the edges of the chat column and the panels and bars in it.
pub const EDGE: f32 = 12.0;

/// The corners of the blocks in the chat column: messages, the status bar and
/// the message box.
pub const BLOCK_RADIUS: Pixels = px(8.0);

/// Space between the left edge of these blocks and their text, so that all of
/// it lines up. (Compact and edge-to-edge messages have their own.)
pub const BLOCK_PADDING: f32 = 10.0;

/// Space between a toolbar button and the popover it opens.
pub const POPOVER_OFFSET: Pixels = px(10.0);

/// Catppuccin Crust, for what lies behind or over pictures and messages. The
/// kit has no such colour, but the themes' overlay is a transparent Crust.
pub fn crust(colors: &ThemeColor) -> Hsla {
    Hsla {
        a: 1.0,
        ..colors.overlay
    }
}

/// Background of the chat: slightly darker than the theme's background, which
/// the popups have.
pub fn content_bg(colors: &ThemeColor) -> Hsla {
    // As much on a light theme would be a dull grey that hides the cards.
    let shade = if colors.background.l > 0.5 {
        0.03
    } else {
        0.08
    };
    colors.background.blend(gpui::black().opacity(shade))
}

/// A surface that stands out a little from the chat: cards, tabs and the
/// toolbar next to them.
pub fn card_bg(colors: &ThemeColor) -> Hsla {
    colors.secondary.opacity(0.3)
}

/// A surface that stands out clearly: the message box and the cards in popups.
/// Always opaque, as it may cover messages.
pub fn raised_bg(colors: &ThemeColor) -> Hsla {
    content_bg(colors).blend(colors.secondary.opacity(0.67))
}

/// Background of the selected row in the autocomplete list, which has a
/// [`raised_bg`].
pub fn selected_row_bg(colors: &ThemeColor) -> Hsla {
    raised_bg(colors).blend(colors.accent)
}

/// Background of the selected entry in a sidebar.
pub fn selected_bg(colors: &ThemeColor) -> Hsla {
    colors.secondary.opacity(0.6)
}

/// Thin lines between things.
pub fn line(colors: &ThemeColor) -> Hsla {
    colors.border.opacity(0.8)
}

/// The rounded frame of toolbar buttons.
pub fn capsule(colors: &ThemeColor) -> Div {
    h_flex()
        .flex_shrink_0()
        .p(px(3.0))
        .gap(px(2.0))
        .items_center()
        .rounded_full()
        .bg(raised_bg(colors))
}

/// A [`capsule`] that floats over a picture.
pub fn floating_capsule(colors: &ThemeColor) -> Div {
    capsule(colors).bg(floating_bg(colors)).shadow_md()
}

/// Background of the things that float over a picture.
pub fn floating_bg(colors: &ThemeColor) -> Hsla {
    colors.background.opacity(0.94)
}

fn icon_variant(cx: &App) -> ButtonCustomVariant {
    let colors = cx.theme().colors;
    ButtonCustomVariant::new(cx)
        .foreground(colors.muted_foreground)
        .hover(colors.secondary_hover)
        .hover_foreground(colors.foreground)
        .active(colors.secondary_active)
}

/// A button in a [`capsule`].
pub fn toolbar_button(id: impl Into<ElementId>, icon: IconName, cx: &App) -> Button {
    Button::new(id)
        .custom(icon_variant(cx))
        // The icon takes three quarters of this.
        .with_size(px(20.0))
        .w(px(26.0))
        .h(px(24.0))
        .rounded(PILL)
        .icon(Icon::new(icon))
}

/// A button in a [`floating_capsule`].
pub fn floating_button(id: impl Into<ElementId>, icon: IconName, cx: &App) -> Button {
    let foreground = cx.theme().colors.foreground;
    toolbar_button(id, icon, cx).custom(icon_variant(cx).foreground(foreground))
}

/// A small round button with an X.
pub fn close_button(id: impl Into<ElementId>, cx: &App) -> Button {
    small_round_button(id, IconName::Close, cx)
}

/// A button like the [`close_button`] with another icon.
pub fn small_round_button(id: impl Into<ElementId>, icon: IconName, cx: &App) -> Button {
    let colors = cx.theme().colors;
    Button::new(id)
        .custom(icon_variant(cx).foreground(colors.foreground))
        .with_size(px(15.0))
        .size(px(18.0))
        .rounded(PILL)
        .bg(colors.secondary)
        .icon(Icon::new(icon))
}

/// A small button with a text.
pub fn pill_button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Button {
    Button::new(id)
        .secondary()
        .xsmall()
        .h(px(22.0))
        .px(px(11.0))
        .rounded(PILL)
        .label(label)
}

/// A round search field.
pub fn search_field(input: &Entity<InputState>, colors: &ThemeColor) -> Input {
    Input::new(input)
        .small()
        .cleanable(true)
        .prefix(
            Icon::new(IconName::Search)
                .small()
                .text_color(colors.muted_foreground),
        )
        .bordered(false)
        .rounded(PILL)
        .bg(raised_bg(colors))
}

/// The corners of a [`popup`].
pub const POPUP_RADIUS: Pixels = px(12.0);

/// The panel of a popup.
pub fn popup(colors: &ThemeColor) -> Div {
    v_flex()
        .occlude()
        .rounded(POPUP_RADIUS)
        .bg(colors.background)
        .border_1()
        .border_color(line(colors))
        .shadow_lg()
        .text_color(colors.foreground)
}

/// The panel of a notice over the chat. It appears by itself, so it has to
/// stand out more than a [`popup`] that the user opens.
pub fn notice(colors: &ThemeColor) -> Div {
    popup(colors)
        .bg(notice_bg(colors))
        .border_color(notice_bg(colors).blend(notice_tint(colors).opacity(0.6)))
}

/// The colour that tints a [`notice`]: the accent colour, or yellow on a warm
/// background, where a cold accent would give a dull grey.
fn notice_tint(colors: &ThemeColor) -> Hsla {
    let background = colors.background;
    let warm = background.s > 0.1 && (background.h < 0.17 || background.h > 0.92);
    if warm { colors.yellow } else { colors.primary }
}

/// Background of a [`notice`]: a popup's with a light tint.
pub fn notice_bg(colors: &ThemeColor) -> Hsla {
    let tint = if colors.background.l > 0.5 { 0.1 } else { 0.12 };
    colors.background.blend(notice_tint(colors).opacity(tint))
}

/// Background of the buttons and avatars in a [`notice`].
pub fn notice_control_bg(colors: &ThemeColor) -> Hsla {
    notice_bg(colors).blend(notice_tint(colors).opacity(0.16))
}

/// A [`pill_button`] in a [`notice`].
pub fn notice_button(id: impl Into<ElementId>, label: impl Into<SharedString>, cx: &App) -> Button {
    let colors = cx.theme().colors;
    let hover = notice_bg(&colors).blend(notice_tint(&colors).opacity(0.28));
    pill_button(id, label)
        .custom(
            ButtonCustomVariant::new(cx)
                .foreground(colors.foreground)
                .hover(hover)
                .hover_foreground(colors.foreground)
                .active(hover),
        )
        // The variant's own colour would be drawn almost transparent.
        .bg(notice_control_bg(&colors))
}

/// The [`close_button`] of a [`notice`].
pub fn notice_close_button(id: impl Into<ElementId>, cx: &App) -> Button {
    close_button(id, cx).bg(notice_control_bg(&cx.theme().colors))
}

/// The title row of a popup, with its close button if it has one.
pub fn popup_heading(title: impl Into<SharedString>, close: Option<Button>) -> Div {
    h_flex()
        .w_full()
        .flex_shrink_0()
        .justify_between()
        .items_center()
        .gap_2()
        .pt(px(10.0))
        .pb(px(8.0))
        .pl(px(14.0))
        .pr(px(10.0))
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .child(title.into()),
        )
        .when_some(close, |el, close| el.child(close))
}

/// The card in a popup that holds its content.
pub fn popup_card(colors: &ThemeColor) -> Div {
    v_flex()
        .mx(px(10.0))
        .mb(px(10.0))
        .rounded(px(10.0))
        .bg(raised_bg(colors))
}

/// Rows of a [`popup_card`] with thin lines between them.
pub fn separated(rows: Vec<AnyElement>, colors: &ThemeColor) -> Vec<AnyElement> {
    let mut children = Vec::with_capacity(rows.len() * 2);
    for row in rows {
        if !children.is_empty() {
            children.push(
                div()
                    .mx(px(10.0))
                    .h(px(1.0))
                    .bg(line(colors))
                    .into_any_element(),
            );
        }
        children.push(row);
    }
    children
}

/// Background of a clickable row in a [`popup_card`] under the pointer.
pub fn popup_row_hover(colors: &ThemeColor) -> Hsla {
    colors.secondary_hover.opacity(0.5)
}
