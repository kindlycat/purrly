//! The mentions archive panel.

use std::rc::Rc;

use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::*;

use super::chat_view::{ChatRowStyles, LineRow, OnOpenThreadFn};
use super::message_row::line_items;
use super::{App, OnCloseFn};
use crate::chat::{self, ReplyTarget};

/// The mentions archive panel: a scrollable list of recent mentions of the
/// signed-in user across all tabs.
pub(super) struct ArchivePopup {
    pub(super) scroll: gpui_kit::ScrollHandle,
}

/// The data needed to render the mentions archive in one frame.
pub(super) struct ArchiveView {
    /// (channel login, mention message), latest first.
    pub(super) rows: Rc<Vec<(String, LineRow)>>,
    pub(super) user_colors: Rc<std::collections::HashMap<String, String>>,
    pub(super) scroll: gpui_kit::ScrollHandle,
}

impl App {
    /// All recent mentions of the signed-in user across every tab, latest
    /// first: (channel login, message row).
    pub(super) fn mention_archive_rows(&self, cx: &mut Context<Self>) -> Vec<(String, LineRow)> {
        let mut mentions: Vec<(u64, String, Rc<chat::Line>)> = Vec::new();
        for tab in &self.tabs {
            let t = tab.read(cx);
            for line in &t.lines {
                if line.mentions_me && !line.own {
                    mentions.push((line.ts, t.login.clone(), line.clone()));
                }
            }
        }
        mentions.sort_by_key(|m| std::cmp::Reverse(m.0));
        mentions
            .into_iter()
            .map(|(_, channel, line)| (channel, LineRow::from(line)))
            .collect()
    }

    /// Opens or closes the mentions archive panel.
    pub(super) fn toggle_archive(&mut self, cx: &mut Context<Self>) {
        if self.popups.archive.is_some() {
            self.popups.archive = None;
        } else {
            // The archive and the thread panel share the right-side slot.
            self.popups.thread = None;
            self.popups.archive = Some(ArchivePopup {
                scroll: gpui_kit::ScrollHandle::new(),
            });
        }
        self.changed(cx);
    }

    pub(super) fn close_archive(&mut self, cx: &mut Context<Self>) {
        self.popups.archive = None;
        self.changed(cx);
    }

    /// A mention in the archive was clicked: switch to its tab and start
    /// replying to it.
    fn reply_from_archive(
        &mut self,
        channel: String,
        target: ReplyTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(idx) = self.tabs.iter().position(|t| t.read(cx).login == channel) {
            self.select_tab(idx, cx);
        }
        if let Some(tab) = self.tabs.get(self.active).cloned() {
            tab.update(cx, |tab, cx| {
                tab.reply_target = Some(target);
                cx.notify();
            });
        }
        self.popups.archive = None;
        self.focus_message_input(window, cx);
        self.changed(cx);
    }
}

/// The mentions archive panel: a scrollable list of recent messages that
/// mentioned the signed-in user, newest first.
#[allow(clippy::too_many_arguments)]
fn render_archive_panel(
    archive: ArchiveView,
    alt_bg: Hsla,
    border_color: Hsla,
    link_color: Hsla,
    on_open: &OnOpenThreadFn,
    on_close: &OnCloseFn,
    colors: &gpui_kit::component::theme::ThemeColor,
    cx: &mut gpui_kit::App,
) -> AnyElement {
    use crate::ui::chatline::ChatLine;
    let on_close_btn = on_close.clone();
    let scroll = archive.scroll.clone();
    let base_bg = colors.background;
    let user_colors = archive.user_colors.clone();
    // Row element ids are offset so they do not collide with the chat list's
    // or the thread panel's.
    const ARCHIVE_ROW_OFFSET: usize = 2_000_000;
    let rows: Vec<AnyElement> = archive
        .rows
        .iter()
        .enumerate()
        .map(|(ix, (channel, row))| {
            let items = line_items(row, base_bg, &user_colors, link_color, cx);
            let target = ReplyTarget {
                id: row.id.clone(),
                display_name: row.display_name.clone(),
                body: row.text.clone(),
            };
            let channel_click = channel.clone();
            let on_open = on_open.clone();
            v_flex()
                .id(("archive-row", ix))
                .cursor_pointer()
                .hover(|s| s.bg(alt_bg))
                .px_3()
                .py_1()
                .border_b_1()
                .border_color(border_color)
                .on_click(move |_: &ClickEvent, window, cx| {
                    on_open(channel_click.clone(), target.clone(), window, cx)
                })
                .child(
                    div()
                        .text_xs()
                        .text_color(colors.muted_foreground)
                        .child(format!("#{channel}")),
                )
                .child(div().w_full().min_w_0().child(ChatLine::new(
                    ("archive-line", ix + ARCHIVE_ROW_OFFSET),
                    items,
                )))
                .into_any_element()
        })
        .collect();
    div()
        .id("archive-panel")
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
                        .child("Mentions"),
                )
                .child(
                    div()
                        .id("archive-close")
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
                .id("archive-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .track_scroll(&scroll)
                .children(rows),
        )
        .into_any_element()
}

/// The mentions archive panel and its click-outside backdrop.
pub(super) fn render_archive_overlay(
    archive: Option<ArchiveView>,
    styles: ChatRowStyles,
    colors: gpui_kit::component::theme::ThemeColor,
    cx: &mut Context<App>,
) -> Option<AnyElement> {
    let archive = archive?;
    let on_close: OnCloseFn = {
        let weak = cx.weak_entity();
        Rc::new(move |_window, cx| {
            if let Some(app) = weak.upgrade() {
                app.update(cx, |this, cx| this.close_archive(cx));
            }
        })
    };
    let on_open: OnOpenThreadFn = {
        let weak = cx.weak_entity();
        Rc::new(move |channel, target, window, cx| {
            if let Some(app) = weak.upgrade() {
                app.update(cx, |this, cx| {
                    this.reply_from_archive(channel, target, window, cx)
                });
            }
        })
    };
    let panel = render_archive_panel(
        archive,
        styles.alt_bg,
        styles.border,
        styles.link,
        &on_open,
        &on_close,
        &colors,
        cx,
    );
    let on_close_bg = on_close.clone();
    Some(
        div()
            .absolute()
            .inset_0()
            .id("archive-backdrop")
            .on_mouse_down(MouseButton::Left, move |_: &MouseDownEvent, window, cx| {
                on_close_bg(window, cx);
            })
            .child(panel)
            .into_any_element(),
    )
}
