//! The reply-thread popup.

use std::rc::Rc;

use gpui_kit::*;

use super::App;
use super::chat_view::{
    AutoModActionFn, ChatHandlers, ChatRowStyles, LineRow, NameClickFn, OnReplyFn, OnRowHoverFn,
    OnThreadFn,
};
use super::message_row::render_line;
use super::moderation::ModClickFn;
use super::side_panel::{RowCache, SidePanel, render_side_panel};

/// A reply thread shown in a popup panel over the chat.
pub(super) struct ThreadPopup {
    /// Login of the channel tab the thread was opened in.
    pub(super) channel: String,
    /// Id of the thread's root message.
    pub(super) thread_id: String,
    pub(super) scroll: gpui_kit::ScrollHandle,
    /// The thread's messages, for a version of the channel's tab.
    pub(super) rows: RowCache<u64, LineRow>,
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
        self.close_side_panels(cx);
        self.popups.thread = Some(ThreadPopup {
            channel,
            thread_id,
            scroll: gpui_kit::ScrollHandle::new(),
            rows: RowCache::default(),
        });
    }
}

/// The reply thread panel and its click-outside backdrop.
pub(super) fn render_thread_overlay(
    thread: Option<ThreadView>,
    hovered_row: Option<usize>,
    handlers: &ChatHandlers,
    styles: ChatRowStyles,
    user_colors: Rc<std::collections::HashMap<String, String>>,
    cx: &mut Context<App>,
) -> Option<AnyElement> {
    let thread = thread?;
    let rows = render_thread_rows(
        &thread,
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
        handlers.on_copy_send.as_ref(),
        &handlers.on_row_hover,
        &handlers.on_mod_click,
        &handlers.on_name_click,
        cx,
    );
    Some(render_side_panel(
        SidePanel::Thread,
        "Thread",
        &thread.scroll,
        rows,
        cx,
    ))
}

/// Thread-panel row indices are offset so they do not collide with the chat
/// list's stream indices.
pub(super) const THREAD_ROW_OFFSET: usize = 1_000_000;

/// The messages of a reply thread.
#[allow(clippy::too_many_arguments)]
fn render_thread_rows(
    thread: &ThreadView,
    hovered_row: Option<usize>,
    user_colors: Rc<std::collections::HashMap<String, String>>,
    styles: ChatRowStyles,
    on_reply: &OnReplyFn,
    on_thread: &OnThreadFn,
    on_copy_send: Option<&OnThreadFn>,
    on_row_hover: &OnRowHoverFn,
    on_mod_click: &ModClickFn,
    on_name_click: &NameClickFn,
    cx: &mut gpui_kit::App,
) -> Vec<AnyElement> {
    thread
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
        .collect()
}
