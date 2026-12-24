//! The reply-thread popup.

use std::rc::Rc;

use gpui_kit::*;

use super::chat_view::{
    AutoModActionFn, ChatHandlers, ChatRowStyles, LineRow, NameClickFn, OnReplyFn, OnRowHoverFn,
    OnThreadFn,
};
use super::message_row::render_line;
use super::moderation::ModClickFn;
use super::tab_bar::popup_right;
use super::{App, OnCloseFn};
use crate::platform::window::main_header_height;
use crate::ui::style;

/// A reply thread shown in a popup panel over the chat.
pub(super) struct ThreadPopup {
    /// Login of the channel tab the thread was opened in.
    pub(super) channel: String,
    /// Id of the thread's root message.
    pub(super) thread_id: String,
    pub(super) scroll: gpui_kit::ScrollHandle,
}

/// The data needed to render the thread popup in one frame.
pub(super) struct ThreadView {
    pub(super) rows: Rc<Vec<LineRow>>,
    pub(super) scroll: gpui_kit::ScrollHandle,
}

impl App {
    /// Opens the reply-thread popup for the thread rooted at `thread_id` in
    /// the active tab.
    pub(super) fn open_thread(&mut self, thread_id: String, cx: &mut Context<Self>) {
        let channel = self
            .tabs
            .get(self.active)
            .map(|t| t.read(cx).login.clone())
            .unwrap_or_default();
        self.popups.thread = Some(ThreadPopup {
            channel,
            thread_id,
            scroll: gpui_kit::ScrollHandle::new(),
        });
        self.popups.archive = None;
        self.changed(cx);
    }

    pub(super) fn close_thread(&mut self, cx: &mut Context<Self>) {
        self.popups.thread = None;
        self.changed(cx);
    }
}

/// The reply thread panel and its click-outside backdrop.
pub(super) fn render_thread_overlay(
    thread: Option<ThreadView>,
    hovered_row: Option<usize>,
    handlers: &ChatHandlers,
    styles: ChatRowStyles,
    colors: gpui_kit::component::theme::ThemeColor,
    user_colors: Rc<std::collections::HashMap<String, String>>,
    cx: &mut Context<App>,
) -> Option<AnyElement> {
    let thread = thread?;
    let on_close: OnCloseFn = {
        let weak = cx.weak_entity();
        Rc::new(move |_window, cx| {
            if let Some(app) = weak.upgrade() {
                app.update(cx, |this, cx| this.close_thread(cx));
            }
        })
    };
    let panel = render_thread_panel(
        thread,
        hovered_row,
        user_colors,
        // The panel has its own margins.
        ChatRowStyles {
            side: 4.0,
            side_padding: crate::config::settings().message_side_padding(false),
            edge_to_edge: false,
            ..styles
        },
        &handlers.on_reply,
        &handlers.on_thread,
        &handlers.on_copy_send,
        &handlers.on_row_hover,
        &handlers.on_mod_click,
        &handlers.on_name_click,
        &on_close,
        &colors,
        cx,
    );
    let on_close_bg = on_close.clone();
    Some(
        div()
            .absolute()
            .inset_0()
            .id("thread-backdrop")
            .on_mouse_down(MouseButton::Left, move |_: &MouseDownEvent, window, cx| {
                on_close_bg(window, cx);
            })
            .child(panel)
            .into_any_element(),
    )
}

/// Thread-panel row indices are offset so they do not collide with the chat
/// list's stream indices.
pub(super) const THREAD_ROW_OFFSET: usize = 1_000_000;

/// The popup panel showing a reply thread's messages.
#[allow(clippy::too_many_arguments)]
fn render_thread_panel(
    thread: ThreadView,
    hovered_row: Option<usize>,
    user_colors: Rc<std::collections::HashMap<String, String>>,
    styles: ChatRowStyles,
    on_reply: &OnReplyFn,
    on_thread: &OnThreadFn,
    on_copy_send: &OnThreadFn,
    on_row_hover: &OnRowHoverFn,
    on_mod_click: &ModClickFn,
    on_name_click: &NameClickFn,
    on_close: &OnCloseFn,
    colors: &gpui_kit::component::theme::ThemeColor,
    cx: &mut gpui_kit::App,
) -> AnyElement {
    let on_close_btn = on_close.clone();
    let scroll = thread.scroll.clone();
    let rows: Vec<AnyElement> = thread
        .rows
        .iter()
        .enumerate()
        .map(|(ix, row)| {
            let row_ix = row.stream_ix;
            let no_automod: AutoModActionFn = Rc::new(|_, _, _, _| {});
            render_line(
                row_ix,
                hovered_row == Some(row_ix),
                ix == 0,
                row,
                &user_colors,
                styles,
                on_reply,
                on_thread,
                on_copy_send,
                on_row_hover,
                on_mod_click,
                on_name_click,
                &no_automod,
                false,
                cx,
            )
        })
        .collect();
    let close = style::close_button("thread-close", cx)
        .tooltip("Close")
        .on_click(move |_: &ClickEvent, window, cx| on_close_btn(window, cx));
    style::popup(colors)
        .id("thread-panel")
        .absolute()
        .top(px(main_header_height()))
        .right(popup_right())
        .w(px(420.0))
        .max_h(relative(0.7))
        .child(style::popup_heading("Thread", Some(close)))
        .child(
            style::popup_card(colors).min_h_0().child(
                div()
                    .id("thread-scroll")
                    .min_h_0()
                    .py(px(4.0))
                    .overflow_y_scroll()
                    .track_scroll(&scroll)
                    .children(rows),
            ),
        )
        .into_any_element()
}
