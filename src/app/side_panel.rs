//! The panels in the top right corner of the chat: the followed channels, the
//! mentions and a reply thread. They look the same, and one is open at a time.

use std::rc::Rc;

use gpui_kit::component::h_flex;
use gpui_kit::component::theme::ThemeColor;
use gpui_kit::component::{ActiveTheme as _, v_flex};
use gpui_kit::*;

use super::App;
use super::tab_bar::popup_right;
use crate::platform::window::main_header_height;
use crate::ui::style;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SidePanel {
    Follows,
    Mentions,
    Thread,
}

impl SidePanel {
    fn element_id(self, part: &str) -> ElementId {
        let name = match self {
            Self::Follows => "follows",
            Self::Mentions => "archive",
            Self::Thread => "thread",
        };
        ElementId::Name(format!("{name}-{part}").into())
    }
}

/// The rows of an open panel, kept until what they were gathered from (`K`)
/// changes: the panel is drawn again for every step of its animated emotes.
pub(super) struct RowCache<K, R>(std::cell::RefCell<Option<(K, Rc<Vec<R>>)>>);

impl<K, R> Default for RowCache<K, R> {
    fn default() -> Self {
        Self(Default::default())
    }
}

impl<K: PartialEq, R> RowCache<K, R> {
    pub(super) fn get(&self, key: K, gather: impl FnOnce() -> Vec<R>) -> Rc<Vec<R>> {
        let mut kept = self.0.borrow_mut();
        match &*kept {
            Some((of, rows)) if *of == key => rows.clone(),
            _ => kept.insert((key, Rc::new(gather()))).1.clone(),
        }
    }
}

impl App {
    pub(super) fn side_panel_open(&self) -> bool {
        self.popups.follows_open || self.popups.archive.is_some() || self.popups.thread.is_some()
    }

    pub(super) fn close_side_panels(&mut self, cx: &mut Context<Self>) {
        self.popups.follows_open = false;
        self.popups.archive = None;
        self.popups.thread = None;
        self.changed(cx);
    }

    /// A click on the toolbar button of `panel`: opens or closes it.
    pub(super) fn click_side_panel_button(
        &mut self,
        panel: SidePanel,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The press was outside the open panel and closed it. Without this the
        // click would open it again.
        if let Some(closed) = self.popups.closed_by_press.take()
            && let ClickEvent::Mouse(click) = event
            && closed == (panel, click.down.position)
        {
            return;
        }
        match panel {
            SidePanel::Follows => self.toggle_follows(cx),
            SidePanel::Mentions => self.toggle_archive(cx),
            SidePanel::Thread => {}
        }
        // Focus the chat area so Esc closes the panel (and typing still goes
        // to chat).
        if self.side_panel_open() {
            self.focus_message_input(window, cx);
        }
    }
}

/// An open panel with its rows, and the backdrop that closes it.
pub(super) fn render_side_panel(
    panel: SidePanel,
    title: &'static str,
    scroll: &ScrollHandle,
    rows: Vec<AnyElement>,
    cx: &mut Context<App>,
) -> AnyElement {
    let colors = cx.theme().colors;
    // The others are closed with the toolbar button that opened them.
    let close = (panel == SidePanel::Thread).then(|| {
        style::close_button(panel.element_id("close"), cx)
            .tooltip("Close")
            .on_click(cx.listener(|this, _, _, cx| this.close_side_panels(cx)))
    });
    let content = style::popup(&colors)
        .id(panel.element_id("panel"))
        .absolute()
        .top(px(main_header_height()))
        .right(popup_right())
        .w(px(420.0))
        .max_h(relative(0.7))
        .child(style::popup_heading(title, close))
        .child(
            style::popup_card(&colors).min_h_0().child(
                div()
                    .id(panel.element_id("scroll"))
                    .min_h_0()
                    .py(px(4.0))
                    .overflow_y_scroll()
                    .track_scroll(scroll)
                    .children(rows),
            ),
        );
    div()
        .absolute()
        .inset_0()
        .id(panel.element_id("backdrop"))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                this.popups.closed_by_press = Some((panel, event.position));
                this.close_side_panels(cx);
            }),
        )
        .child(content)
        .into_any_element()
}

/// A clickable row of a panel.
pub(super) fn panel_row(id: impl Into<ElementId>, colors: &ThemeColor) -> Stateful<Div> {
    let hover = style::popup_row_hover(colors);
    v_flex()
        .id(id)
        .cursor_pointer()
        .hover(move |s| s.bg(hover))
        .mx(px(4.0))
        .px(px(6.0))
        .py(px(5.0))
        .rounded(px(8.0))
}

/// A note in place of the rows of a panel.
pub(super) fn panel_note(text: impl Into<SharedString>, color: Hsla) -> AnyElement {
    h_flex()
        .px(px(10.0))
        .py(px(6.0))
        .text_sm()
        .text_color(color)
        .child(div().min_w_0().child(text.into()))
        .into_any_element()
}
