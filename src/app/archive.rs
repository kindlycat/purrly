//! The mentions archive panel.

use std::rc::Rc;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::*;

use super::App;
use super::chat_view::{ChatRowStyles, LineRow, OnOpenThreadFn};
use super::message_row::line_items;
use super::side_panel::{RowCache, SidePanel, panel_note, panel_row, render_side_panel};
use crate::chat::{self, ReplyTarget};
use crate::ui::style;

/// The mentions archive panel: a scrollable list of recent mentions of the
/// signed-in user across all tabs.
pub(super) struct ArchivePopup {
    pub(super) scroll: gpui_kit::ScrollHandle,
    /// The mentions, for the versions of the tabs they were found in.
    pub(super) rows: RowCache<Vec<(EntityId, u64)>, (String, LineRow)>,
}

/// The data needed to render the mentions archive in one frame.
pub(super) struct ArchiveView {
    /// (channel login, mention message), latest first.
    pub(super) rows: Rc<Vec<(String, LineRow)>>,
    pub(super) user_colors: std::sync::Arc<std::collections::HashMap<String, String>>,
    pub(super) scroll: gpui_kit::ScrollHandle,
}

impl App {
    /// All recent mentions of the signed-in user across every tab, latest
    /// first: (channel login, message row).
    pub(super) fn mention_archive_rows(&self, cx: &gpui_kit::App) -> Vec<(String, LineRow)> {
        let mut mentions: Vec<(u64, String, std::sync::Arc<chat::Line>)> = Vec::new();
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

    /// The open tabs, each with its version: it is another one once the tab's
    /// messages change.
    pub(super) fn tab_versions(&self, cx: &gpui_kit::App) -> Vec<(EntityId, u64)> {
        let version = |tab: &Entity<chat::ChatTab>| (tab.entity_id(), tab.read(cx).version);
        self.tabs.iter().map(version).collect()
    }

    /// Opens or closes the mentions archive panel. Signed out there is no one to
    /// mention, so it does nothing.
    pub(super) fn toggle_archive(&mut self, cx: &mut Context<Self>) {
        if self.config.tokens.is_none() {
            return;
        }
        let open = self.popups.archive.is_none();
        self.close_side_panels(cx);
        if open {
            self.popups.archive = Some(ArchivePopup {
                scroll: gpui_kit::ScrollHandle::new(),
                rows: RowCache::default(),
            });
        }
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

/// The recent messages that mentioned the signed-in user, newest first.
fn render_archive_rows(
    archive: &ArchiveView,
    link_color: Hsla,
    on_open: &OnOpenThreadFn,
    cx: &mut gpui_kit::App,
) -> Vec<AnyElement> {
    use crate::ui::chatline::ChatLine;
    let colors = cx.theme().colors;
    if archive.rows.is_empty() {
        return vec![panel_note("No recent mentions.", colors.muted_foreground)];
    }
    let base_bg = style::raised_bg(&colors);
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
                display_name: crate::chat::NameStyle::current()
                    .short(&row.display_name, &row.login)
                    .to_string(),
                body: row.text.clone(),
            };
            let channel_click = channel.clone();
            let on_open = on_open.clone();
            panel_row(("archive-row", ix), &colors)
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
    style::separated(rows, &colors)
}

/// The mentions archive panel and its click-outside backdrop.
pub(super) fn render_archive_overlay(
    archive: Option<ArchiveView>,
    styles: ChatRowStyles,
    cx: &mut Context<App>,
) -> Option<AnyElement> {
    let archive = archive?;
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
    let rows = render_archive_rows(&archive, styles.link, &on_open, cx);
    Some(render_side_panel(
        SidePanel::Mentions,
        "Mentions",
        &archive.scroll,
        rows,
        cx,
    ))
}
