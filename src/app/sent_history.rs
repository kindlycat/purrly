//! Going through the sent messages in the message box with Up and Down.

use gpui_kit::component::input::TextareaState;
use gpui_kit::component::list::ListDelegate as _;
use gpui_kit::*;

use super::App;
use crate::chat::ChatTab;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Direction {
    Older,
    Newer,
}

/// Whether the cursor has no row of text left to move to in this direction.
fn at_edge(input: &TextareaState, direction: Direction) -> bool {
    let selection = input.selected_range();
    if !selection.is_empty() {
        return false;
    }
    let edge = match direction {
        Direction::Older => 0,
        Direction::Newer => input.value().len(),
    };
    let cursor = selection.start;
    if cursor == edge {
        return true;
    }
    // A long message is wrapped into several rows. There are no bounds for one
    // that is not laid out.
    let top = |offset: usize| Some(input.range_to_bounds(&(offset..offset))?.top());
    top(cursor).is_some_and(|row| top(edge) == Some(row))
}

impl App {
    /// Puts the previous or next message sent in the active tab into the message box. Returns
    /// `false` when the key is to move the cursor instead.
    pub(super) fn show_sent_message(
        &mut self,
        direction: Direction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(tab) = self.tabs.get(self.active).cloned() else {
            return false;
        };
        let input = self.message_input.clone();
        let state = input.read(cx);
        let current = state.value().to_string();
        // The cursor is put at the end of a sent message. While it stays there,
        // the keys go on through the messages, also from one of several rows.
        let selection = state.selected_range();
        let untouched = tab.read(cx).sent_history.is_shown(&current)
            && selection.is_empty()
            && selection.start == current.len();
        if !untouched && !at_edge(state, direction) {
            return false;
        }
        let text = tab.update(cx, |tab, _| match direction {
            Direction::Older => tab.sent_history.older(&current),
            Direction::Newer => tab.sent_history.newer(&current),
        });
        let Some(text) = text else {
            return false;
        };
        self.set_message(text, window, cx);
        let shown = input.read(cx).value().to_string();
        tab.update(cx, |tab, _| tab.sent_history.set_shown(shown));
        true
    }

    /// Replaces the text in the message box, with the cursor at its end.
    fn set_message(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        let input = self.message_input.clone();
        input.update(cx, |input, cx| {
            input.set_value(text, window, cx);
            let end = input.value().len();
            input.set_selected_range(end..end, cx);
        });
        self.tokenize_emotes(&input, window, cx);
        self.clear_command_error(cx);
        self.nick_list.update(cx, |list, cx| {
            list.delegate_mut().cancel(window, cx);
            cx.notify();
        });
        self.changed(cx);
    }

    /// Drops the messages sent in `tab`, which is being closed. If one of them
    /// is in the message box, what was typed before comes back.
    pub(super) fn forget_sent_in(&mut self, tab: &Entity<ChatTab>, cx: &mut Context<Self>) {
        // The last drawn frame keeps the tab for a while.
        let history = tab.update(cx, |tab, _| std::mem::take(&mut tab.sent_history));
        let current = self.message_input.read(cx).value();
        if let Some(draft) = history.draft_behind(&current) {
            let draft = draft.to_string();
            self.defer_in_window(cx, move |this, window, cx| {
                this.set_message(draft, window, cx);
            });
        }
    }

    /// Drops everything written in the message box, sent or not: another
    /// account may be used from now on.
    pub(super) fn forget_messages(&mut self, cx: &mut Context<Self>) {
        for tab in &self.tabs {
            tab.update(cx, |tab, _| tab.sent_history = Default::default());
        }
        self.defer_in_window(cx, |this, window, cx| {
            this.set_message(String::new(), window, cx);
        });
    }
}
