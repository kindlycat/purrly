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
use super::message_row::{LineCtx, render_line};
use super::moderation::ModClickFn;
use super::pinned_message::render_pinned_message;
use super::poll::render_poll;
use super::prediction::render_prediction;
use super::status_bar::{AuthNotice, STATUS_ROW_HEIGHT, chat_status_rows, render_status_bar};
use crate::chat::{self, ChatTab, ReplyTarget};
use crate::config;
use crate::ui::autocomplete::NickDelegate;
use crate::ui::scrolling::Scrolling;

type OnAutoModActionFn = Rc<dyn Fn(&str, AutoModAction, &mut Window, &mut gpui_kit::App)>;

pub(super) type OnReplyFn = Rc<dyn Fn(ReplyTarget, &mut Window, &mut gpui_kit::App)>;

pub(super) type OnThreadFn = Rc<dyn Fn(String, &mut Window, &mut gpui_kit::App)>;

pub(super) type OnOpenThreadFn = Rc<dyn Fn(String, ReplyTarget, &mut Window, &mut gpui_kit::App)>;

/// Gets the message, and whether it is shown in a thread.
pub(super) type OnMenuFn =
    Rc<dyn Fn(LineRow, bool, Point<Pixels>, &mut Window, &mut gpui_kit::App)>;

pub(super) type OnRowHoverFn = Rc<dyn Fn(usize, bool, &mut Window, &mut gpui_kit::App)>;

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
    ///
    /// The emotes load less while it scrolls, so it is redrawn at the end.
    pub(super) fn note_scroll(&mut self, delta: Pixels, cx: &mut Context<Self>) {
        self.scroll_track
            .moved_by(f32::from(delta), std::time::Instant::now());
        let started = self.scroll_settle.is_none();
        // Replacing the task cancels the previous timer.
        self.scroll_settle = Some(cx.spawn(async move |weak, cx| {
            cx.background_executor().timer(SCROLL_SETTLE).await;
            cx.update(|cx| {
                if let Some(app) = weak.upgrade() {
                    app.update(cx, |this, cx| {
                        this.scroll_settle = None;
                        this.changed(cx);
                    });
                }
            });
        }));
        if started && self.hovered_row.is_some() {
            self.changed(cx);
        }
    }

    /// Keeps an event of a glide from the lists, which get even steps from
    /// [`Self::next_glide_step`] instead. Any other scrolling ends the glide.
    pub(super) fn hold_glide_event(
        &mut self,
        event: &ScrollEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.passing_glide_step {
            return false;
        }
        let ScrollDelta::Pixels(step) = event.delta else {
            self.glide = None;
            return false;
        };
        let Some(time) = crate::platform::scroll::glide_event_time() else {
            self.glide = None;
            return false;
        };
        self.glide
            .get_or_insert_default()
            .add([f32::from(step.x), f32::from(step.y)], time);
        self.schedule_glide_step(window, cx);
        true
    }

    fn schedule_glide_step(&mut self, window: &Window, cx: &mut Context<Self>) {
        if !std::mem::replace(&mut self.glide_scheduled, true) {
            let weak = cx.weak_entity();
            window.on_next_frame(move |window, cx| {
                if let Some(app) = weak.upgrade() {
                    Self::next_glide_step(&app, window, cx);
                }
            });
        }
    }

    /// Scrolls whatever is under the pointer by the glide's step for this frame.
    fn next_glide_step(app: &Entity<Self>, window: &mut Window, cx: &mut gpui_kit::App) {
        let step = app.update(cx, |this, cx| {
            this.glide_scheduled = false;
            let glide = this.glide.as_mut()?;
            let step = glide.step(crate::platform::scroll::now(), window.scale_factor());
            if !glide.caught_up() {
                this.schedule_glide_step(window, cx);
            }
            (step != [0.0; 2]).then_some(step)
        });
        let Some([x, y]) = step else {
            return;
        };
        let event = ScrollEvent {
            position: window.mouse_position(),
            delta: ScrollDelta::Pixels(point(px(x), px(y))),
            modifiers: window.modifiers(),
            ..Default::default()
        };
        app.update(cx, |this, _| this.passing_glide_step = true);
        window.dispatch_event(PlatformInput::Scroll(event), cx);
        app.update(cx, |this, _| this.passing_glide_step = false);
    }

    /// How the chat is scrolling, in a window of `height`.
    fn chat_scrolling(&self, height: Pixels) -> Scrolling {
        if self.scroll_settle.is_none() {
            Scrolling::No
        } else {
            Scrolling::at_speed(self.scroll_track.speed(), f32::from(height))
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

    /// Renders the chat view of `tab_entity` (the active tab's content).
    pub fn render_chat_panel(
        &mut self,
        tab_entity: &Entity<ChatTab>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let authorized = self.config.tokens.is_some();
        let tab_entity = tab_entity.clone();
        if self.scroll_settle.is_some() {
            // Between two swipes there is little to draw, and the CPU slows down.
            // The first frame of the next swipe then takes several times as long
            // and is late. Drawing on until the scroll has settled avoids that.
            window.request_animation_frame();
        }
        let hovered_row = self.shown_hovered_row(tab_entity.entity_id());
        render_chat(
            ChatRenderArgs {
                tab: tab_entity,
                hovered_row,
                scrolling: self.chat_scrolling(window.viewport_size().height),
                message_input: self.message_input.clone(),
                nick_list: self.nick_list.clone(),
                authorized,
                can_write: self.can_write(cx),
                emote_panel_open: self.emote_picker.open,
                uploads_in_flight: self.uploads.in_flight.len(),
                upload_error: self.uploads.error.clone(),
                command_error: self.command_error.clone(),
                auth_notice: self.auth.notice.clone().or_else(|| {
                    let ask = self.needs_reauth() && !self.auth.reauth_dismissed;
                    ask.then_some(AuthNotice::MissingPermissions)
                }),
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
    hovered_row: Option<usize>,
    pub(super) scrolling: Scrolling,
    pub(super) message_input: Entity<TextareaState>,
    pub(super) nick_list: Entity<ListState<NickDelegate<TextareaMode>>>,
    pub(super) authorized: bool,
    /// Whether the message box takes changes, see [`App::can_write`].
    pub(super) can_write: bool,
    pub(super) emote_panel_open: bool,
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
    /// Gets the id of the message to pin. `None` for those who may not.
    pub(super) on_pin: Option<OnThreadFn>,
    pub(super) on_row_hover: OnRowHoverFn,
    pub(super) on_mod_click: ModClickFn,
    pub(super) on_menu: OnMenuFn,
    pub(super) on_automod: AutoModActionFn,
    pub(super) on_name_click: NameClickFn,
}

impl ChatHandlers {
    pub(super) fn new(tab: Entity<ChatTab>, signed_in: bool, cx: &mut Context<App>) -> Self {
        let tab_id = tab.entity_id();
        let app = cx.weak_entity();
        // Runs `f` on the app, if it is still there.
        fn update(
            app: &WeakEntity<App>,
            cx: &mut gpui_kit::App,
            f: impl FnOnce(&mut App, &mut Context<App>),
        ) {
            if let Some(app) = app.upgrade() {
                app.update(cx, f);
            }
        }
        Self {
            on_reply: Rc::new({
                let app = app.clone();
                move |target, window, cx| {
                    update(&app, cx, |this, cx| this.start_reply(target, window, cx));
                }
            }),
            on_thread: Rc::new({
                let app = app.clone();
                move |thread_id, _window, cx| {
                    update(&app, cx, |this, cx| this.open_thread(thread_id, cx));
                }
            }),
            on_copy_send: signed_in.then(|| -> OnThreadFn {
                let app = app.clone();
                Rc::new(move |text, _window, cx| {
                    update(&app, cx, |this, cx| this.copy_and_send(text, cx));
                })
            }),
            on_pin: (signed_in && tab.read(cx).can_moderate()).then(|| -> OnThreadFn {
                let app = app.clone();
                Rc::new(move |id, _window, cx| {
                    update(&app, cx, |this, cx| this.pin_message(&tab, id, cx));
                })
            }),
            on_row_hover: Rc::new({
                let app = app.clone();
                move |ix, hovered, _window, cx| {
                    update(&app, cx, |this, cx| {
                        this.set_row_hover(tab_id, ix, hovered, cx)
                    });
                }
            }),
            on_mod_click: Rc::new({
                let app = app.clone();
                move |target, position, window, cx| {
                    update(&app, cx, |this, cx| {
                        this.open_mod_popup(target, position, window, cx);
                        if this.popups.moderation.is_some() {
                            // Focus the popup so Esc closes it.
                            window.focus(&this.popups.moderation_focus, cx);
                        }
                    });
                }
            }),
            on_menu: Rc::new({
                let app = app.clone();
                move |row, in_thread, position, window, cx| {
                    update(&app, cx, |this, cx| {
                        this.open_message_menu(row, in_thread, position, window, cx);
                    });
                }
            }),
            on_automod: Rc::new({
                let app = app.clone();
                move |msg_id, action, _window, cx| {
                    update(&app, cx, |this, cx| this.automod_action(msg_id, action, cx));
                }
            }),
            on_name_click: Rc::new(move |login, reply_target, shift, window, cx| {
                update(&app, cx, |this, cx| {
                    if shift {
                        this.start_reply(reply_target, window, cx);
                    } else {
                        this.insert_mention(login, window, cx);
                    }
                });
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
    let handlers = Rc::new(ChatHandlers::new(args.tab.clone(), args.authorized, cx));
    let styles = ChatRowStyles::new(colors);

    let status_rows = chat_status_rows(&args, cx);
    let status_height = STATUS_ROW_HEIGHT * status_rows.len() as f32;
    let status_bar = render_status_bar(status_rows, colors, cx);
    let top_cards = render_top_cards(&args, &handlers, styles, cx);

    v_flex()
        .size_full()
        .relative()
        .child(
            // The cards at the top and the status bar float over the ends of
            // the transcript, so that showing and hiding them does not move
            // the messages.
            v_flex()
                .flex_1()
                .min_h_0()
                .relative()
                .child(render_message_list(
                    &args,
                    handlers,
                    styles,
                    status_height,
                    window,
                    cx,
                ))
                .children(top_cards)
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

/// Space above the cards at the top of the chat.
const TOP: Pixels = px(2.0);

/// The cards that float over the top of the chat, if there are any: the
/// prediction, the poll and the pinned message.
fn render_top_cards(
    args: &ChatRenderArgs,
    handlers: &ChatHandlers,
    styles: ChatRowStyles,
    cx: &mut Context<App>,
) -> Option<AnyElement> {
    let prediction = render_prediction(args, cx);
    let poll = render_poll(args, cx);
    let pinned = render_pinned_message(args, handlers, styles, cx);
    if prediction.is_none() && poll.is_none() && pinned.is_none() {
        args.tab
            .update(cx, |tab, cx| tab.set_top_space(px(0.0), cx));
        return None;
    }
    let tab = args.tab.clone();
    let measure = canvas(
        move |bounds, _, cx| {
            let space = bounds.size.height + TOP;
            let read = tab.read(cx);
            // An expanded card covers messages, so that expanding and collapsing
            // does not move them.
            if read.top_space != space && !read.is_top_card_expanded(cx) {
                // Changes made while drawing would not be drawn.
                cx.defer(move |cx| tab.update(cx, |tab, cx| tab.set_top_space(space, cx)));
            }
        },
        |_, (), _, _| {},
    )
    .absolute()
    .inset_0();
    Some(
        v_flex()
            .absolute()
            .top(TOP)
            .left(px(crate::ui::style::EDGE))
            .right(px(crate::ui::style::EDGE))
            .gap(px(4.0))
            .child(measure)
            .children(prediction)
            .children(poll)
            .children(pinned)
            .into_any_element(),
    )
}

/// Lays out `card`, whose corners have this radius, at the top of the chat.
pub(super) fn top_card(card: Div, radius: Pixels) -> Div {
    // Painted before the card: the emotes of the chat are registered by now, and
    // those of the card, which are not to be covered, are not yet.
    let cover = canvas(
        |_, _, _| {},
        move |bounds, (), _, _| crate::ui::chatline::cover_emotes_around(bounds, radius),
    )
    .absolute()
    .inset_0();
    div().relative().w_full().child(cover).child(
        card.w_full()
            .occlude()
            .px(px(crate::ui::style::BLOCK_PADDING))
            .py(px(6.0))
            .gap(px(3.0))
            .rounded(radius),
    )
}

/// The scrolling transcript of message rows.
fn render_message_list(
    args: &ChatRenderArgs,
    handlers: Rc<ChatHandlers>,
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
    let tab = args.tab.clone();
    let top_space = tab.read(cx).top_space;
    let hovered_row = args.hovered_row;
    let scrolling = args.scrolling;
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
            move |ix, _window, cx| {
                // Read the theme-revision entity so the list's row
                // cache re-renders this row when theme colours change.
                let _ = crate::ui::theme::revision(cx).read(cx);
                let tab = tab.read(cx);
                let Some(line) = tab.lines.get(ix) else {
                    return div().into_any_element();
                };
                // Key the row by its stable stream index, not the list
                // position: trimming the oldest lines shifts every position
                // by one, which would move the hovered-row highlight and row
                // ids to the wrong message.
                let row = LineRow::new(line.clone(), tab.line_base + ix);
                let ctx = LineCtx {
                    handlers: &handlers,
                    user_colors: &tab.user_colors.clone(),
                    styles,
                    external_emotes: true,
                    in_thread: false,
                    scrolling,
                };
                let hovered = hovered_row == Some(row.stream_ix);
                render_line(&row, hovered, ix == 0, &ctx, cx)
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
        .with_list_style(
            StyleRefinement::default()
                .pt(px(3.0) + top_space)
                .pb(px(6.0)),
        ),
    )
}

/// A line as a row shows it: the tab's line, shared rather than copied, and
/// the row's place in its list.
#[derive(Clone)]
pub(super) struct LineRow {
    line: std::sync::Arc<chat::Line>,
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

impl LineRow {
    pub(super) fn new(line: std::sync::Arc<chat::Line>, stream_ix: usize) -> Self {
        Self { line, stream_ix }
    }
}

impl From<std::sync::Arc<chat::Line>> for LineRow {
    fn from(line: std::sync::Arc<chat::Line>) -> Self {
        Self::new(line, 0)
    }
}
