//! The reply-thread popup.

use std::rc::Rc;

use gpui_kit::component::h_flex;
use gpui_kit::*;

use super::chat_view::{
    AutoModActionFn, ChatHandlers, ChatRowStyles, LineRow, NameClickFn, OnReplyFn, OnRowHoverFn,
    OnThreadFn,
};
use super::message_row::render_line;
use super::moderation::ModClickFn;
use super::{App, OnCloseFn};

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
        styles.alt_bg,
        styles.border,
        styles.link,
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
    alt_bg: Hsla,
    border_color: Hsla,
    link_color: Hsla,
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
        .map(|row| {
            let row_ix = row.stream_ix;
            let no_automod: AutoModActionFn = Rc::new(|_, _, _, _| {});
            render_line(
                row_ix,
                hovered_row == Some(row_ix),
                row,
                &user_colors,
                alt_bg,
                border_color,
                link_color,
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
    div()
        .id("thread-panel")
        .absolute()
        .top_4()
        .bottom_4()
        .right_4()
        .w(px(420.0))
        .occlude()
        .flex()
        .flex_col()
        .overflow_hidden()
        .bg(colors.background)
        .border_1()
        .border_color(colors.border)
        .rounded_lg()
        .shadow_lg()
        .child(
            h_flex()
                .px_3()
                .py_2()
                .items_center()
                .justify_between()
                .border_b_1()
                .border_color(colors.border)
                .child(
                    div()
                        .text_sm()
                        .text_color(colors.foreground)
                        .child("Thread"),
                )
                .child(
                    div()
                        .id("thread-close")
                        .px_1()
                        .rounded_sm()
                        .cursor_pointer()
                        .text_color(colors.muted_foreground)
                        .hover(|s| s.bg(colors.border))
                        .child("×")
                        .on_click(move |_: &ClickEvent, window, cx| on_close_btn(window, cx)),
                ),
        )
        .child(
            div()
                .id("thread-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .track_scroll(&scroll)
                .children(rows),
        )
        .into_any_element()
}
