//! The building blocks of the settings pages: cards of rows, with the label on
//! the left and the control on the right.

use gpui::prelude::FluentBuilder as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Icon;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::*;

use super::search::Query;
use super::{Field, SettingsWindow, reset_button};
use crate::app::contrast::readable_on;
use crate::config::{self, Settings};
use crate::ui::style::{self, PILL};

/// Space between the edge of a card and its rows. Headings and the page title
/// line up with the rows.
pub(super) const ROW_INSET: Pixels = px(10.0);

/// The cards of a page, one below the other.
pub(super) fn cards(cards: impl IntoIterator<Item = Card>) -> Div {
    v_flex().w_full().gap_8().children(cards)
}

/// A group of rows with thin lines between them.
#[derive(IntoElement)]
pub(super) struct Card {
    heading: Option<SharedString>,
    /// Each row with the text the search finds it by.
    rows: Vec<(String, AnyElement)>,
    note: Option<SharedString>,
}

impl Card {
    pub(super) fn new() -> Self {
        Self {
            heading: None,
            rows: Vec::new(),
            note: None,
        }
    }

    pub(super) fn titled(heading: impl Into<SharedString>) -> Self {
        Self {
            heading: Some(heading.into()),
            ..Self::new()
        }
    }

    pub(super) fn row(self, row: Row) -> Self {
        let text = row.search_text();
        self.custom_row(text, row)
    }

    pub(super) fn rows(self, rows: impl IntoIterator<Item = Row>) -> Self {
        rows.into_iter().fold(self, Self::row)
    }

    /// A row of its own kind, and the text the search finds it by.
    pub(super) fn custom_row(mut self, text: impl Into<String>, row: impl IntoElement) -> Self {
        self.rows.push((text.into(), row.into_any_element()));
        self
    }

    /// The card with only the rows that `query` finds, if there are any. Rows
    /// are found by the names of their page and card too. The heading says
    /// where the card is from.
    pub(super) fn search(mut self, page: &str, query: &Query) -> Option<Self> {
        let place = match self.heading.take() {
            Some(heading) if heading != page => format!("{page} › {heading}"),
            _ => page.to_string(),
        };
        self.rows
            .retain(|(text, _)| query.matches(&format!("{place} {text}")));
        self.heading = Some(place.into());
        (!self.rows.is_empty()).then_some(self)
    }

    /// A small explanation below the card.
    pub(super) fn note(mut self, note: impl Into<SharedString>) -> Self {
        self.note = Some(note.into());
        self
    }
}

impl RenderOnce for Card {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let colors = cx.theme().colors;
        v_flex()
            .w_full()
            .gap_2()
            .when_some(self.heading, |el, heading| {
                el.child(
                    div()
                        .px(ROW_INSET)
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(heading),
                )
            })
            .child(
                v_flex()
                    .w_full()
                    .px(ROW_INSET)
                    .rounded(px(10.0))
                    .bg(style::card_bg(&colors))
                    .children(self.rows.into_iter().enumerate().map(|(index, (_, row))| {
                        h_flex()
                            .w_full()
                            .min_h(px(40.0))
                            .py_1p5()
                            .items_center()
                            .when(index > 0, |el| {
                                el.border_t_1().border_color(style::line(&colors))
                            })
                            .child(row)
                    })),
            )
            .when_some(self.note, |el, note| {
                el.child(
                    div()
                        .px(ROW_INSET)
                        .text_xs()
                        .text_color(colors.muted_foreground)
                        .child(note),
                )
            })
    }
}

type ClickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// One setting: its label, and its control at the right edge.
#[derive(IntoElement)]
pub(super) struct Row {
    icon: Option<AnyElement>,
    label: SharedString,
    description: Option<SharedString>,
    keywords: SharedString,
    error: Option<SharedString>,
    reset: Option<Button>,
    control: AnyElement,
    on_label_click: Option<ClickHandler>,
}

impl Row {
    pub(super) fn new(label: impl Into<SharedString>, control: impl IntoElement) -> Self {
        Self {
            icon: None,
            label: label.into(),
            description: None,
            keywords: SharedString::default(),
            error: None,
            reset: None,
            control: control.into_any_element(),
            on_label_click: None,
        }
    }

    /// A picture left of the label.
    pub(super) fn icon(mut self, icon: impl IntoElement) -> Self {
        self.icon = Some(icon.into_any_element());
        self
    }

    pub(super) fn description(mut self, description: impl Into<SharedString>) -> Self {
        self.description = Some(description.into());
        self
    }

    /// Other words the search finds this row by.
    pub(super) fn keywords(mut self, keywords: impl Into<SharedString>) -> Self {
        self.keywords = keywords.into();
        self
    }

    fn search_text(&self) -> String {
        let description = self.description.as_deref().unwrap_or_default();
        format!("{} {description} {}", self.label, self.keywords)
    }

    pub(super) fn error(mut self, error: Option<impl Into<SharedString>>) -> Self {
        self.error = error.map(Into::into);
        self
    }

    /// The undo button. It goes left of the control, which then stays in
    /// place when the button appears.
    pub(super) fn reset(mut self, button: Option<Button>) -> Self {
        self.reset = button;
        self
    }

    fn on_label_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_label_click = Some(Box::new(handler));
        self
    }
}

impl RenderOnce for Row {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let colors = cx.theme().colors;
        let small = |text: SharedString, color: Hsla| div().text_xs().text_color(color).child(text);
        h_flex()
            .w_full()
            .gap_3()
            .items_center()
            .children(self.icon)
            .child(
                v_flex()
                    .id(ElementId::Name(format!("label-{}", self.label).into()))
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(div().text_sm().child(self.label))
                    .children(
                        self.description
                            .map(|text| small(text, colors.muted_foreground)),
                    )
                    .children(self.error.map(|text| {
                        let card = style::content_bg(&colors).blend(style::card_bg(&colors));
                        small(text, readable_on(colors.danger, card))
                    }))
                    .when_some(self.on_label_click, |el, handler| el.on_click(handler)),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .gap_2()
                    .items_center()
                    .children(self.reset)
                    .child(self.control),
            )
    }
}

/// The switch of an on/off setting.
pub(super) fn setting_switch(
    id: &'static str,
    label: &'static str,
    field: Field<bool>,
    cx: &Context<SettingsWindow>,
) -> Switch {
    Switch::new(id)
        .accessibility_label(label)
        .checked(*field(&mut (*config::settings()).clone()))
        .on_change(cx.listener(move |this, checked: &bool, _window, cx| {
            this.update_settings(cx, |s| *field(s) = *checked);
        }))
}

/// The row of an on/off setting. `control` holds its switch; clicking the
/// label toggles it too.
pub(super) fn toggle_row(
    label: &'static str,
    control: impl IntoElement,
    field: Field<bool>,
    cx: &Context<SettingsWindow>,
) -> Row {
    Row::new(label, control).on_label_click(cx.listener(move |this, _, _window, cx| {
        this.update_settings(cx, |s| {
            let value = field(s);
            *value = !*value;
        });
    }))
}

/// A [`toggle_row`] with just the switch and its undo button.
pub(super) fn switch_row(
    id: &'static str,
    label: &'static str,
    field: Field<bool>,
    cx: &Context<SettingsWindow>,
) -> Row {
    toggle_row(label, setting_switch(id, label, field, cx), field, cx)
        .reset(reset_button(id, field, cx))
}

/// A pill-shaped button.
pub(super) fn pill_button(id: impl Into<ElementId>) -> Button {
    Button::new(id).secondary().small().px_3().rounded(PILL)
}

/// A button that opens a menu of choices: the current one, and up and down
/// arrows in a circle.
pub(super) fn dropdown_button(
    id: &'static str,
    current: impl Into<SharedString>,
    cx: &App,
) -> Button {
    Button::new(id)
        .ghost()
        .small()
        .pl_2()
        .pr(px(2.0))
        .rounded(PILL)
        .label(current)
        .child(
            h_flex()
                .ml_1()
                .size(px(20.0))
                .flex_shrink_0()
                .justify_center()
                .rounded_full()
                .bg(cx.theme().colors.secondary)
                .child(Icon::new(IconName::ChevronsUpDown).size(px(12.0))),
        )
}

/// The frame of buttons that belong together.
pub(super) fn button_frame(cx: &App) -> Div {
    h_flex()
        .p(px(2.0))
        .gap(px(2.0))
        .items_center()
        .rounded_full()
        .bg(style::selected_bg(&cx.theme().colors))
}

/// Joined buttons to pick one of a few values: (value, label, selected).
pub(super) fn segmented<T: Copy + 'static>(
    id: &'static str,
    options: impl IntoIterator<Item = (T, SharedString, bool)>,
    set: fn(&mut Settings, T),
    cx: &Context<SettingsWindow>,
) -> Div {
    button_frame(cx).children(options.into_iter().enumerate().map(
        |(index, (value, label, selected))| {
            Button::new((id, index))
                .xsmall()
                .px_2()
                .rounded(PILL)
                .map(|b| if selected { b.primary() } else { b.ghost() })
                .label(label)
                .on_click(cx.listener(move |this, _, _window, cx| {
                    this.update_settings(cx, |s| set(s, value));
                }))
        },
    ))
}
