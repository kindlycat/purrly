//! The active tab's chat: the message list with the status bar and the
//! composer.

use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::input::{TextareaMode, TextareaState};
use gpui_kit::component::list::ListState;
use gpui_kit::component::message_scroller::MessageScroller;
use gpui_kit::component::v_flex;
use gpui_kit::http_client::HttpClient;
use gpui_kit::*;

use super::App;
use super::composer_view::render_composer;
use super::live_events::AutoModAction;
use super::message_row::render_line;
use super::moderation::ModClickFn;
use super::status_bar::{AuthNotice, STATUS_ROW_HEIGHT, chat_status_rows, render_status_bar};
use crate::chat::{self, ChatTab, ReplyTarget};
use crate::config;
use crate::ui::autocomplete::NickDelegate;

type OnAutoModActionFn = Rc<dyn Fn(&str, AutoModAction, &mut Window, &mut gpui_kit::App)>;

pub(super) type OnReplyFn = Rc<dyn Fn(ReplyTarget, &mut Window, &mut gpui_kit::App)>;

pub(super) type OnThreadFn = Rc<dyn Fn(String, &mut Window, &mut gpui_kit::App)>;

pub(super) type OnOpenThreadFn = Rc<dyn Fn(String, ReplyTarget, &mut Window, &mut gpui_kit::App)>;

pub(super) type OnRowHoverFn = Rc<dyn Fn(usize, bool, &mut Window, &mut gpui_kit::App)>;

/// A tab's lines and user colours, converted for rendering.
pub(super) struct ChatSnapshot {
    version: u64,
    pub(super) rows: Rc<Vec<LineRow>>,
    pub(super) user_colors: Rc<std::collections::HashMap<String, String>>,
}

/// Called when the sender's name is clicked: inserts a mention of that login
/// into the message box at the cursor, or starts a reply to the message when
/// Shift is held.
pub(super) type NameClickFn = Rc<dyn Fn(&str, ReplyTarget, bool, &mut Window, &mut gpui_kit::App)>;

/// Called when an AutoMod "Allow"/"Deny"/"Ban" button is clicked: the held
/// message's id and the action.
pub(super) type AutoModActionFn = OnAutoModActionFn;

/// How long after the last scroll movement the hovered row's buttons show again.
const SCROLL_SETTLE: std::time::Duration = std::time::Duration::from_millis(150);

impl App {
    /// Hides the hovered row's buttons until scrolling stops. Rows passing
    /// under a still pointer each count as hovered, so the buttons would
    /// otherwise flash on every one of them.
    pub(super) fn note_scroll(&mut self, cx: &mut Context<Self>) {
        let started = self.scroll_settle.is_none();
        // Replacing the task cancels the previous timer.
        self.scroll_settle = Some(cx.spawn(async move |weak, cx| {
            cx.background_executor().timer(SCROLL_SETTLE).await;
            cx.update(|cx| {
                if let Some(app) = weak.upgrade() {
                    app.update(cx, |this, cx| {
                        this.scroll_settle = None;
                        if this.hovered_row.is_some() {
                            this.changed(cx);
                        }
                    });
                }
            });
        }));
        if started && self.hovered_row.is_some() {
            self.changed(cx);
        }
    }

    /// The row of `tab` whose action buttons show: the hovered one, or none
    /// while scrolling or with the pointer outside the window.
    pub(super) fn shown_hovered_row(&self, tab: EntityId) -> Option<usize> {
        if self.scroll_settle.is_some() || self.titlebar.pointer_outside {
            return None;
        }
        self.hovered_row
            .filter(|(id, _)| *id == tab)
            .map(|(_, ix)| ix)
    }

    /// Records the hovered message row (from the row's hover listener).
    fn set_row_hover(&mut self, tab: EntityId, ix: usize, hovered: bool, cx: &mut Context<Self>) {
        let row = Some((tab, ix));
        // A row being left only counts if no other row took over already.
        if hovered == (self.hovered_row == row) {
            return;
        }
        self.hovered_row = if hovered { row } else { None };
        // No buttons show while scrolling, so there is nothing to redraw.
        if self.scroll_settle.is_none() {
            self.changed(cx);
        }
    }

    /// The render snapshot for `tab`, reusing the cached one when the tab has
    /// not changed since it was built.
    pub(super) fn snapshot_for(
        &mut self,
        tab: &Entity<ChatTab>,
        cx: &mut Context<Self>,
    ) -> Rc<ChatSnapshot> {
        let version = tab.read(cx).version;
        if let Some((id, snapshot)) = &self.snapshot
            && *id == tab.entity_id()
            && snapshot.version == version
        {
            return snapshot.clone();
        }
        let t = tab.read(cx);
        let base = t.line_base;
        let snapshot = Rc::new(ChatSnapshot {
            version,
            rows: Rc::new(
                t.lines
                    .iter()
                    .enumerate()
                    .map(|(ix, line)| {
                        let mut row = LineRow::from(line.clone());
                        row.stream_ix = base + ix;
                        row
                    })
                    .collect(),
            ),
            user_colors: t.user_colors.clone(),
        });
        self.snapshot = Some((tab.entity_id(), snapshot.clone()));
        snapshot
    }

    /// Renders the chat view of `tab_entity` (the active tab's content).
    pub fn render_chat_panel(
        &mut self,
        tab_entity: &Entity<ChatTab>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let authorized = self.config.tokens.is_some();
        let tab_entity = tab_entity.clone();
        let snapshot = self.snapshot_for(&tab_entity, cx);
        let hovered_row = self.shown_hovered_row(tab_entity.entity_id());
        render_chat(
            ChatRenderArgs {
                tab: tab_entity,
                snapshot,
                hovered_row,
                message_input: self.message_input.clone(),
                nick_list: self.nick_list.clone(),
                authorized,
                uploads_in_flight: self.uploads.in_flight.len(),
                upload_error: self.uploads.error.clone(),
                command_error: self.command_error.clone(),
                auth_notice: self.auth.notice.clone(),
                http: self.http.clone(),
                input_bounds: self.input_bounds.clone(),
                autocomplete_visible: self.autocomplete_visible(window, cx),
            },
            window,
            cx,
        )
        .into_any_element()
    }
}

/// Everything `render_chat` needs to draw the chat view.
pub(super) struct ChatRenderArgs {
    pub(super) tab: Entity<ChatTab>,
    snapshot: Rc<ChatSnapshot>,
    hovered_row: Option<usize>,
    pub(super) message_input: Entity<TextareaState>,
    pub(super) nick_list: Entity<ListState<NickDelegate<TextareaMode>>>,
    pub(super) authorized: bool,
    pub(super) uploads_in_flight: usize,
    pub(super) upload_error: Option<String>,
    pub(super) command_error: Option<String>,
    pub(super) auth_notice: Option<AuthNotice>,
    /// For retrying the recent messages from the status bar.
    pub(super) http: Arc<dyn HttpClient>,
    /// Bounds of the message box (measured each frame).
    pub(super) input_bounds: Rc<std::cell::Cell<Bounds<Pixels>>>,
    /// Whether the autocomplete list is joined to the message box.
    pub(super) autocomplete_visible: bool,
}

/// Row-level callbacks handed to the message scroller and the popups.
pub(super) struct ChatHandlers {
    pub(super) on_reply: OnReplyFn,
    pub(super) on_thread: OnThreadFn,
    /// `None` when signed out: there is nobody to send as.
    pub(super) on_copy_send: Option<OnThreadFn>,
    pub(super) on_row_hover: OnRowHoverFn,
    pub(super) on_mod_click: ModClickFn,
    on_automod: AutoModActionFn,
    pub(super) on_name_click: NameClickFn,
}

impl ChatHandlers {
    pub(super) fn new(tab: Entity<ChatTab>, signed_in: bool, cx: &mut Context<App>) -> Self {
        let tab_id = tab.entity_id();
        let weak = cx.weak_entity();
        let weak2 = cx.weak_entity();
        let weak3 = cx.weak_entity();
        let weak4 = cx.weak_entity();
        let weak5 = cx.weak_entity();
        let weak6 = cx.weak_entity();
        let weak7 = cx.weak_entity();
        Self {
            on_reply: Rc::new(move |target, window, cx| {
                if let Some(app) = weak.upgrade() {
                    app.update(cx, |this, cx| this.start_reply(target, window, cx));
                }
            }),
            on_thread: Rc::new(move |thread_id, _window, cx| {
                if let Some(app) = weak2.upgrade() {
                    app.update(cx, |this, cx| this.open_thread(thread_id, cx));
                }
            }),
            on_copy_send: signed_in.then(|| -> OnThreadFn {
                Rc::new(move |text, _window, cx| {
                    if let Some(app) = weak3.upgrade() {
                        app.update(cx, |this, cx| this.copy_and_send(text, cx));
                    }
                })
            }),
            on_row_hover: Rc::new(move |ix, hovered, _window, cx| {
                if let Some(app) = weak4.upgrade() {
                    app.update(cx, |this, cx| this.set_row_hover(tab_id, ix, hovered, cx));
                }
            }),
            on_mod_click: Rc::new(move |target, position, window, cx| {
                if let Some(app) = weak5.upgrade() {
                    app.update(cx, |this, cx| {
                        this.open_mod_popup(target, position, window, cx);
                        if this.popups.moderation.is_some() {
                            // Focus the popup so Esc closes it.
                            window.focus(&this.popups.moderation_focus, cx);
                        }
                    });
                }
            }),
            on_automod: Rc::new(move |msg_id, action, _window, cx| {
                if let Some(app) = weak6.upgrade() {
                    app.update(cx, |this, cx| this.automod_action(msg_id, action, cx));
                }
            }),
            on_name_click: Rc::new(move |login, reply_target, shift, window, cx| {
                if let Some(app) = weak7.upgrade() {
                    app.update(cx, |this, cx| {
                        if shift {
                            this.start_reply(reply_target, window, cx);
                        } else {
                            this.insert_mention(login, window, cx);
                        }
                    });
                }
            }),
        }
    }
}

/// How the chat rows look: the colours derived from the theme, and the shape
/// from the settings.
#[derive(Clone, Copy)]
pub(super) struct ChatRowStyles {
    /// Background of the row under the pointer.
    pub(super) hover_bg: Hsla,
    /// Background of every other row, and of such a row under the pointer.
    pub(super) alt_bg: Hsla,
    pub(super) alt_hover_bg: Hsla,
    pub(super) line: Hsla,
    pub(super) link: Hsla,
    /// Space left and right of the rows.
    pub(super) side: f32,
    /// Space above each row, with the line between messages in it.
    pub(super) gap: f32,
    pub(super) lines: bool,
    /// Space above and below the text of a message.
    pub(super) padding: f32,
    /// Space between the edges of a message's block and its text.
    pub(super) side_padding: f32,
    /// Height of a line of text.
    pub(super) line_height: f32,
    /// Rounded blocks, or square ones across the whole width.
    pub(super) edge_to_edge: bool,
}

impl ChatRowStyles {
    pub(super) fn new(colors: gpui_kit::component::theme::ThemeColor) -> Self {
        let settings = config::settings();
        Self {
            hover_bg: colors.secondary.opacity(0.2),
            alt_bg: colors.secondary.opacity(0.35),
            alt_hover_bg: colors.secondary_hover.opacity(0.45),
            line: crate::ui::style::line(&colors).opacity(0.75),
            link: colors.link,
            // As wide as the message box below them.
            side: if settings.edge_to_edge {
                0.0
            } else {
                crate::ui::style::EDGE
            },
            gap: settings.message_gap(),
            lines: settings.message_separators,
            padding: settings.message_padding(),
            side_padding: settings.message_side_padding(settings.edge_to_edge),
            line_height: settings.line_height(),
            edge_to_edge: settings.edge_to_edge,
        }
    }
}

fn render_chat(
    args: ChatRenderArgs,
    window: &mut Window,
    cx: &mut Context<App>,
) -> impl IntoElement {
    let colors = cx.theme().colors;
    let reply_target = args.tab.read(cx).reply_target.clone();
    let handlers = ChatHandlers::new(args.tab.clone(), args.authorized, cx);
    let styles = ChatRowStyles::new(colors);

    let status_rows = chat_status_rows(&args, cx);
    let status_height = STATUS_ROW_HEIGHT * status_rows.len() as f32;
    let status_bar = render_status_bar(status_rows, colors, cx);

    v_flex()
        .size_full()
        .relative()
        .child(
            // The status bar floats over the end of the transcript, so that
            // showing and hiding it does not move the messages.
            v_flex()
                .flex_1()
                .min_h_0()
                .relative()
                .child(render_message_list(
                    &args,
                    &handlers,
                    styles,
                    status_height,
                    window,
                    cx,
                ))
                .children(status_bar.map(|bar| {
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .occlude()
                        .child(bar)
                        // Painted after the transcript, so its emotes are
                        // registered by now.
                        .child(
                            canvas(
                                |_, _, _| {},
                                |bounds, (), _, _| crate::ui::chatline::cover_emotes(bounds),
                            )
                            .absolute()
                            .inset_0(),
                        )
                })),
        )
        .child(render_composer(&args, reply_target, colors, cx))
}

/// The scrolling transcript of message rows.
fn render_message_list(
    args: &ChatRenderArgs,
    handlers: &ChatHandlers,
    styles: ChatRowStyles,
    status_height: f32,
    _window: &mut Window,
    cx: &mut Context<App>,
) -> impl IntoElement {
    let settings = config::settings();
    let scroller = args.tab.read(cx).scroller.clone();
    let previews = crate::images::preview::layout_state();
    if args.tab.read(cx).previews_seen != previews {
        args.tab
            .update(cx, |tab, cx| tab.remeasure_previews(previews, cx));
    }
    let layout = settings.row_layout();
    if args.tab.read(cx).layout_seen != layout {
        args.tab.update(cx, |tab, cx| {
            tab.layout_seen = layout;
            tab.remeasure_rows(cx);
        });
    }
    // The scrollbar shows itself on any change of scroll position, so it is
    // only present while scrolled up: following new messages would flash it.
    let scrolled_up = scroller.read(cx).is_scrolled_up();
    let rows = args.snapshot.rows.clone();
    let user_colors = args.snapshot.user_colors.clone();
    let hovered_row = args.hovered_row;
    // The font family is inherited from the window root (the theme's UI font,
    // set from the font family setting); only the message text size is the
    // chat-specific setting.
    let list = div().flex_1();
    list.text_size(px(settings.font_size)).child(
        // The list's element id carries the theme revision: when theme
        // colours change, a fresh id makes the list rebuild its rows
        // instead of reusing the cached ones.
        MessageScroller::new(
            ElementId::Name(format!("chat-list-{}", crate::ui::theme::revision_id()).into()),
            scroller,
            {
                let on_reply = handlers.on_reply.clone();
                let on_thread = handlers.on_thread.clone();
                let on_copy_send = handlers.on_copy_send.clone();
                let on_row_hover = handlers.on_row_hover.clone();
                let on_mod_click = handlers.on_mod_click.clone();
                let on_name_click = handlers.on_name_click.clone();
                let on_automod = handlers.on_automod.clone();
                move |ix, _window, cx| {
                    // Read the theme-revision entity so the list's row
                    // cache re-renders this row when theme colours change.
                    let _ = crate::ui::theme::revision(cx).read(cx);
                    rows.get(ix)
                        .map(|row| {
                            // Key the row by its stable stream index, not the
                            // list position: trimming the oldest lines shifts
                            // every position by one, which would move the
                            // hovered-row highlight and row ids to the wrong
                            // message.
                            let row_ix = row.stream_ix;
                            render_line(
                                row_ix,
                                hovered_row == Some(row_ix),
                                ix == 0,
                                row,
                                &user_colors,
                                styles,
                                &on_reply,
                                &on_thread,
                                on_copy_send.as_ref(),
                                &on_row_hover,
                                &on_mod_click,
                                &on_name_click,
                                &on_automod,
                                true,
                                cx,
                            )
                        })
                        .unwrap_or_else(|| div().into_any_element())
                }
            },
        )
        .scrollbar(scrolled_up)
        // Keep the jump-to-latest button above the status bar.
        .with_jump_button_style(StyleRefinement::default().mb(px(status_height)))
        // The rows have their own padding (`ChatRowStyles::side`).
        .with_row_style(
            StyleRefinement::default()
                .pt(px(0.0))
                .pb(px(0.0))
                .px(px(0.0)),
        )
        .with_list_style(StyleRefinement::default().pt(px(3.0)).pb(px(6.0))),
    )
}

/// A line as a row shows it: the tab's line, shared rather than copied, and
/// the row's place in its list.
#[derive(Clone)]
pub(super) struct LineRow {
    line: Rc<chat::Line>,
    /// Position of the line in its list, stable while older lines are trimmed
    /// off the front (the chat transcript numbers from `ChatTab::line_base`):
    /// the alternating row background's stripe, the hovered-row match and the
    /// row's element ids all key off it, so a row keeps its background and its
    /// hovered state as the list shifts under it.
    pub(super) stream_ix: usize,
}

impl std::ops::Deref for LineRow {
    type Target = chat::Line;

    fn deref(&self) -> &chat::Line {
        &self.line
    }
}

impl From<Rc<chat::Line>> for LineRow {
    fn from(line: Rc<chat::Line>) -> Self {
        Self { line, stream_ix: 0 }
    }
}
