//! Rendering the message box, its reply banner and the autocomplete popup.

use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui_kit::base::Placement;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::ElementExt as _;
use gpui_kit::component::IndexPath;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::input::{Enter, Escape, IndentInline, MoveDown, MoveUp};
use gpui_kit::component::input::{Textarea, TextareaMode, TextareaState};
use gpui_kit::component::list::{List, ListDelegate as _, ListState};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::*;

use super::App;
use super::chat_view::ChatRenderArgs;
use super::contrast::readable_on;
use super::input_tokens::render_input_token;
use super::sent_history::Direction;
use crate::chat::ReplyTarget;
use crate::ui::autocomplete::{LIST_PADDING, NickDelegate, is_inside_word};
use crate::ui::chatline::EmoteLayer;
use crate::ui::emote_image::Animate;
use crate::ui::style::{self, BLOCK_RADIUS};
use purrly_core::chat::outgoing::{MAX_MESSAGE_CHARS, chars_left, single_line};

/// The border around a text box and the autocomplete list. It is opaque,
/// so that it looks the same where the two overlap.
pub(super) fn joined_border(colors: &gpui_kit::component::theme::ThemeColor) -> Hsla {
    style::raised_bg(colors).blend(style::line(colors))
}

/// The composer: reply banner, image drop target and message box.
pub(super) fn render_composer(
    args: &ChatRenderArgs,
    reply_target: Option<ReplyTarget>,
    colors: gpui_kit::component::theme::ThemeColor,
    cx: &mut Context<App>,
) -> impl IntoElement {
    let reply_deleted = args.tab.read(cx).reply_target_deleted();
    let input_bounds = args.input_bounds.clone();
    let drop_bg = style::raised_bg(&colors).blend(colors.drop_target);
    let card = v_flex()
        .relative()
        .w_full()
        .rounded(BLOCK_RADIUS)
        .when(args.autocomplete_visible, |el| el.rounded_t(px(0.0)))
        .bg(style::raised_bg(&colors))
        // Dropping image files onto the composer uploads them and
        // pastes the resulting link into the message box.
        .drag_over::<gpui_kit::ExternalPaths>(move |style, _, _, _| style.bg(drop_bg))
        .on_drop::<gpui_kit::ExternalPaths>({
            let weak = cx.weak_entity();
            move |paths, _, cx| {
                if let Some(app) = weak.upgrade() {
                    let files: Vec<std::path::PathBuf> = paths
                        .paths()
                        .iter()
                        .filter(|p| crate::images::upload::is_image_path(p))
                        .cloned()
                        .collect();
                    if files.is_empty() {
                        return;
                    }
                    app.update(cx, |this, cx| {
                        if !this.can_write(cx) {
                            return;
                        }
                        for path in files {
                            this.upload_image_file(path, cx);
                        }
                    });
                }
            }
        })
        .when_some(reply_target, |el, target| {
            el.child(render_reply_banner(target, reply_deleted, colors, cx))
        })
        .child(render_message_box(args, cx))
        // The rest of the autocomplete list's border. Drawn over the card, so
        // that nothing moves when the list opens.
        .when(args.autocomplete_visible, |el| {
            el.child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded_b(BLOCK_RADIUS)
                    .border_1()
                    .border_t_0()
                    .border_color(joined_border(&colors)),
            )
        });
    // Popups line up with the card. It is measured on a wrapper: `on_prepaint`
    // reports the bounds of the children.
    div()
        .flex_shrink_0()
        .mx(px(style::EDGE))
        .mb(px(style::EDGE))
        .on_prepaint(move |b, _, _| input_bounds.set(b))
        .child(card)
}

/// What the next message replies to, or why it cannot: `deleted` is whether
/// that message was deleted.
fn render_reply_banner(
    target: ReplyTarget,
    deleted: bool,
    colors: gpui_kit::component::theme::ThemeColor,
    cx: &mut Context<App>,
) -> AnyElement {
    let (text, color) = if deleted {
        (
            "Can't reply, the message was deleted. Close this to send without replying.".into(),
            readable_on(colors.danger, style::raised_bg(&colors)),
        )
    } else {
        (
            format!("Replying to {}: {}", target.display_name, target.body),
            colors.muted_foreground,
        )
    };
    h_flex()
        .pl(px(style::BLOCK_PADDING))
        .pr(px(8.0))
        .pt(px(7.0))
        .gap_2()
        .items_center()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_xs()
                .text_color(color)
                .child(text),
        )
        .child(
            style::close_button("cancel-reply", cx)
                .tooltip("Cancel reply")
                .on_click(cx.listener(|this, _, _, cx| this.cancel_reply(cx))),
        )
        .into_any_element()
}

/// The message box: the textarea with the key bindings for the autocomplete,
/// and the emote button. The capture actions must sit on an element around the
/// textarea: dispatch walks the focused textarea's ancestors, so a sibling
/// would never see them.
fn render_message_box(args: &ChatRenderArgs, cx: &mut Context<App>) -> impl IntoElement {
    let message_input = &args.message_input;
    let nick_list = &args.nick_list;
    // The height is the textarea's own (auto): `size_full()` would make the box
    // exactly as tall as the textarea's minimum line height.
    h_flex()
        .relative()
        .w_full()
        .min_w_0()
        // The textarea adds 10pt at the sides (`BLOCK_PADDING`) and 8pt at the
        // top and bottom, and wraps every line another 10pt short of its right
        // edge. The rest of the column of the emote button is this padding.
        .pr(px(16.0))
        // The list is hidden while nothing can be written.
        .when(args.can_write, |el| {
            completion_keys(el, message_input, nick_list, Some(cx.weak_entity()))
        })
        .child(
            div()
                .flex_1()
                .min_w_0()
                // Signed out, the text box dims itself.
                .when(args.authorized && !args.can_write, |el| el.opacity(0.5))
                .child(render_textarea(args, cx)),
        )
        .child(
            // Centered on the first text line, which is 20pt tall and starts
            // 8pt from the top.
            div().absolute().right(px(5.0)).top(px(4.0)).child(
                style::toolbar_button(
                    "emote-panel-toggle",
                    gpui_kit::assets::IconName::FaceSlightlySmiling,
                    cx,
                )
                .size(px(28.0))
                // An open panel can still be closed.
                .disabled(!args.can_write && !args.emote_panel_open)
                .tooltip("Emotes")
                .on_click(cx.listener(|this, _, window, cx| {
                    if this.emote_picker.open {
                        this.close_emote_panel(window, cx);
                    } else {
                        this.emote_picker.open = true;
                        if let Some(search) = this.emote_picker.search.clone() {
                            search.update(cx, |input, cx| input.focus(window, cx));
                        }
                        this.changed(cx);
                    }
                })),
            ),
        )
        .children(render_chars_left(message_input, cx))
}

/// Lets the keys pressed in `input` choose from its autocomplete list `list`. `el`
/// has to be around the textarea. `app` is for the message box only: there, Up
/// and Down also go through the sent messages, and Shift+Enter sends.
pub(super) fn completion_keys<E: InteractiveElement>(
    el: E,
    input: &Entity<TextareaState>,
    list: &Entity<ListState<NickDelegate<TextareaMode>>>,
    app: Option<WeakEntity<App>>,
) -> E {
    el.capture_action(accept_or_open_on_tab(list.clone(), input.clone()))
        .capture_action(select_next_on_down(
            app.clone(),
            list.clone(),
            input.clone(),
        ))
        .capture_action(select_previous_on_up(app.clone(), list.clone()))
        .capture_action(accept_on_enter(app, list.clone()))
        .capture_action(close_on_escape(list.clone()))
}

/// From how many characters left they are counted down.
const COUNT_FROM: isize = 100;

/// How many characters the message may still have, below the emote button: such
/// a long message takes several lines. `None` while it is short.
fn render_chars_left(
    message_input: &Entity<TextareaState>,
    cx: &mut Context<App>,
) -> Option<impl IntoElement> {
    let typed = message_input.read(cx).value();
    // Emoji may be typed as longer names, never as shorter ones.
    if (typed.len() as isize) < MAX_MESSAGE_CHARS as isize - COUNT_FROM {
        return None;
    }
    let left = chars_left(&typed).filter(|left| *left <= COUNT_FROM)?;
    let colors = cx.theme().colors;
    let color = if left < 0 {
        readable_on(colors.danger, style::raised_bg(&colors))
    } else {
        colors.muted_foreground
    };
    Some(
        div()
            .absolute()
            .right(px(5.0))
            .bottom(px(6.0))
            .w(px(28.0))
            .text_center()
            .text_xs()
            .text_color(color)
            .child(left.to_string()),
    )
}

fn render_textarea(args: &ChatRenderArgs, cx: &mut Context<App>) -> impl IntoElement {
    let message_input = &args.message_input;
    Textarea::new(message_input)
        .disabled(!args.authorized)
        // Without a connection. Unlike a disabled box it keeps the focus, so
        // typing can go on once the connection is back.
        .readonly(!args.can_write)
        // The wrapper owns the border and background; the text sits flush
        // inside it, with no inner padding.
        .appearance(false)
        .p_0()
        // Completed emotes are atomic inline tokens, drawn as emote images.
        .token({
            let weak = cx.weak_entity();
            let input = message_input.clone();
            // The box is in the cached view below that layer.
            let animate = Animate::Layer(EmoteLayer::Body);
            move |ctx, _window, cx| render_input_token(ctx, &input, animate, &weak, cx)
        })
        // Pasting an image uploads it and inserts the link; pasting text that
        // names emotes turns those words into emote tokens.
        .on_paste({
            let weak = cx.weak_entity();
            let input = message_input.clone();
            move |item: &gpui_kit::ClipboardItem, window, cx| {
                handle_message_paste(&weak, &input, item, window, cx)
            }
        })
}

/// Handles a paste into the message box. Returns whether the paste was consumed.
fn handle_message_paste(
    weak: &gpui_kit::WeakEntity<App>,
    input: &Entity<TextareaState>,
    item: &gpui_kit::ClipboardItem,
    window: &mut Window,
    cx: &mut gpui_kit::App,
) -> bool {
    use gpui_kit::ClipboardEntry;
    let Some(app) = weak.upgrade() else {
        return false;
    };
    if !app.read(cx).can_write(cx) {
        return true;
    }
    for entry in &item.entries {
        match entry {
            ClipboardEntry::Image(img) => {
                let bytes = img.bytes.clone();
                let format = img.format;
                app.update(cx, |this, cx| {
                    this.upload_image_bytes(bytes, format, cx);
                });
                return true;
            }
            ClipboardEntry::ExternalPaths(paths) => {
                let files: Vec<_> = paths
                    .paths()
                    .iter()
                    .filter(|p| crate::images::upload::is_image_path(p))
                    .cloned()
                    .collect();
                if !files.is_empty() {
                    app.update(cx, |this, cx| {
                        for p in files {
                            this.upload_image_file(p, cx);
                        }
                    });
                    return true;
                }
            }
            ClipboardEntry::String(_) => {}
        }
    }
    // Plain text paste: only intercept it when the pasted text names emotes
    // (so those words become emote tokens) or has line breaks; otherwise let
    // the input paste.
    let Some(text) = item.text().filter(|t| !t.is_empty()) else {
        return false;
    };
    let has_line_breaks = text.contains(['\r', '\n']);
    let text = single_line(&text);
    if text.is_empty() {
        return true;
    }
    let has_tokens = !crate::ui::autocomplete::mention_words(&text).is_empty()
        || !crate::emotes::emoji::find_shortcodes(&text).is_empty()
        || !crate::emotes::emoji::find_raw(&text).is_empty()
        || {
            let this = app.read(cx);
            this.emotes_in(input, cx).is_some_and(|registry| {
                let user_id = this.config.user_id.as_deref();
                let is_emote = |word: &str| registry.get_for(word, user_id).is_some();
                !crate::ui::autocomplete::emote_words(&text, &is_emote).is_empty()
            })
        };
    if !has_tokens && !has_line_breaks {
        return false;
    }
    app.update(cx, |this, cx| {
        input.update(cx, |input, cx| {
            input.replace(text, window, cx);
        });
        // Turn emote words in the box into emote tokens (skipping words
        // already in a token).
        this.tokenize_emotes(input, window, cx);
    });
    true
}

/// The autocomplete popup: a list joined to the text box at `input_bounds`, so
/// that the two look like one panel. It is above or below it, as `side` says.
pub(super) fn render_autocomplete_popup(
    nick_list: Entity<ListState<NickDelegate<TextareaMode>>>,
    input_bounds: Rc<std::cell::Cell<Bounds<Pixels>>>,
    side: Placement,
    cx: &mut Context<App>,
) -> AnyElement {
    let bounds = input_bounds.get();
    let list = nick_list.clone();
    let weak = cx.weak_entity();
    let colors = cx.theme().colors;
    let delegate = nick_list.read(cx).delegate();
    let (title, hint) = delegate.heading();
    let max_height = delegate.max_height();
    let below = side == Placement::Bottom;
    // No shadow: it would fall on the message box.
    let panel = v_flex()
        .occlude()
        .w(bounds.size.width)
        .bg(style::raised_bg(&colors))
        .border_1()
        .border_color(joined_border(&colors))
        .map(|el| match below {
            true => el.border_t_0().rounded_b(BLOCK_RADIUS),
            false => el.border_b_0().rounded_t(BLOCK_RADIUS),
        })
        .text_color(colors.foreground)
        // Keep the input focused while the popup is clicked.
        .capture_any_mouse_down(|_, window, _| window.prevent_default())
        .on_mouse_down_out(move |event: &MouseDownEvent, window, cx| {
            // Clicks in the message box itself leave the popup up.
            if bounds.contains(&event.position) {
                return;
            }
            list.update(cx, |list, cx| {
                list.delegate_mut().cancel(window, cx);
                cx.notify();
            });
            if let Some(app) = weak.upgrade() {
                app.update(cx, |this, cx| this.changed(cx));
            }
        })
        .child(
            h_flex()
                .justify_between()
                .gap_2()
                // With the border it adds up to `BLOCK_PADDING`.
                .px(px(style::BLOCK_PADDING - 1.0))
                .pt(px(7.0))
                .pb(px(2.0))
                .text_xs()
                .text_color(colors.muted_foreground)
                .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                .child(div().min_w_0().truncate().child(hint)),
        )
        .child(
            List::new(&nick_list)
                .with_size(gpui_kit::component::Size::Medium)
                .max_h(max_height)
                // Inset the rows: the selected row's fill is rounded and must
                // stay inside the panel's rounded corners. With the border and
                // the rows' own padding it adds up to `BLOCK_PADDING`.
                .p(px(LIST_PADDING)),
        );
    deferred(
        gpui_kit::base::Positioner::side(bounds)
            .placement(side)
            .align(gpui_kit::base::Align::Start)
            // Overlaps the message box by 1px, so that no seam shows.
            .offset(px(-1.))
            .child(panel),
    )
    .with_priority(gpui_kit::base::POPUP_PRIORITY)
    .into_any_element()
}

/// Tab accepts the highlighted completion, or opens the emote list for the word
/// before the cursor.
fn accept_or_open_on_tab(
    list: Entity<ListState<NickDelegate<TextareaMode>>>,
    input: Entity<TextareaState>,
) -> impl Fn(&IndentInline, &mut Window, &mut gpui_kit::App) + 'static {
    move |_: &IndentInline, window, cx| {
        if list.read(cx).delegate().shows_sent() {
            list.update(cx, |list, cx| {
                list.delegate_mut().confirm(false, window, cx);
                cx.notify();
            });
            cx.stop_propagation();
            return;
        }
        let target = list.read(cx).delegate().target();
        if let Some((kind, name)) = target
            && list.read(cx).delegate().visible_count(cx) > 0
        {
            if crate::ui::autocomplete::apply_completion(&input, kind, &name, window, cx) {
                list.update(cx, |list, _| list.delegate_mut().clear_accepted());
                cx.stop_propagation();
            }
            return;
        }
        // No popup: Tab on a word opens the emote list for it. Not for a code
        // that is part of an emote's token: completing it would replace the
        // emote too.
        let state = input.read(cx);
        let cursor = state.cursor();
        let in_token = state.tokens().iter().any(|span| {
            span.range().end == cursor && span.token().text().contains(char::is_whitespace)
        });
        if in_token {
            return;
        }
        // In the middle of a word, the textarea would split it with a tab.
        if is_inside_word(&state.value(), cursor) {
            cx.stop_propagation();
            return;
        }
        let opened = list.update(cx, |list, cx| list.delegate_mut().begin_bare_emote(cx));
        if opened {
            cx.stop_propagation();
            window.dispatch_action(Box::new(MoveDown), cx);
        }
    }
}

/// Down moves through the popup's rows (wrapping), goes on to the next sent
/// message after Up went back, or opens the popup for what is typed: selecting
/// the first match after Esc/Enter cleared it.
fn select_next_on_down(
    app: Option<WeakEntity<App>>,
    list: Entity<ListState<NickDelegate<TextareaMode>>>,
    input: Entity<TextareaState>,
) -> impl Fn(&MoveDown, &mut Window, &mut gpui_kit::App) + 'static {
    move |_: &MoveDown, window, cx| {
        let shown = list.read(cx).delegate().visible_count(cx);
        if shown > 0 {
            let selected = list.read(cx).selected_index().map(|ix| ix.row);
            let next = match selected {
                Some(row) => (row + 1) % shown,
                None => 0,
            };
            list.update(cx, |list, cx| {
                list.set_selected_index(Some(IndexPath::new(next)), window, cx);
                list.scroll_to_selected_item(window, cx);
                cx.notify();
            });
            cx.stop_propagation();
            return;
        }
        if show_sent_message(&app, Direction::Newer, window, cx) {
            cx.stop_propagation();
            return;
        }
        // Closed (or dismissed): search for the text and highlight the
        // first match.
        let state = input.read(cx);
        let raw = state.value();
        let cursor = state.cursor();
        // Next to a finished name or emote, Down only moves the cursor.
        let after_token =
            cursor < raw.len() && state.tokens().iter().any(|span| span.range().end == cursor);
        if after_token || !list.read(cx).delegate().is_active(cx) {
            return;
        }
        let query = raw.trim().to_string();
        let opened = list.update(cx, |list, cx| {
            list.set_query(&query, window, cx);
            let has_items = list.delegate().len() > 0;
            list.set_selected_index(has_items.then(IndexPath::default), window, cx);
            cx.notify();
            has_items
        });
        if opened {
            cx.stop_propagation();
        }
    }
}

/// Up moves to the popup's previous row; on the first row it wraps to the last.
/// Without the popup it goes back to the previous sent message.
fn select_previous_on_up(
    app: Option<WeakEntity<App>>,
    list: Entity<ListState<NickDelegate<TextareaMode>>>,
) -> impl Fn(&MoveUp, &mut Window, &mut gpui_kit::App) + 'static {
    move |_: &MoveUp, window, cx| {
        let shown = list.read(cx).delegate().visible_count(cx);
        if shown == 0 {
            if show_sent_message(&app, Direction::Older, window, cx) {
                cx.stop_propagation();
            }
            return;
        }
        let selected = list.read(cx).selected_index();
        let at_first = match selected {
            None => true,
            Some(ix) => ix.row == 0 && ix.section == 0,
        };
        let next = if at_first {
            shown - 1
        } else {
            selected.map(|ix| ix.row).unwrap_or(0).saturating_sub(1)
        };
        list.update(cx, |list, cx| {
            list.set_selected_index(Some(IndexPath::new(next)), window, cx);
            list.scroll_to_selected_item(window, cx);
            cx.notify();
        });
        cx.stop_propagation();
    }
}

fn show_sent_message(
    app: &Option<WeakEntity<App>>,
    direction: Direction,
    window: &mut Window,
    cx: &mut gpui_kit::App,
) -> bool {
    app.as_ref().is_some_and(|app| {
        app.update(cx, |app, cx| app.show_sent_message(direction, window, cx))
            .unwrap_or(false)
    })
}

/// Enter accepts the highlighted row; with nothing highlighted it sends
/// the message as usual. Shift+Enter does the same: the textarea would add a
/// line break first.
fn accept_on_enter(
    app: Option<WeakEntity<App>>,
    list: Entity<ListState<NickDelegate<TextareaMode>>>,
) -> impl Fn(&Enter, &mut Window, &mut gpui_kit::App) + 'static {
    move |action: &Enter, window, cx| {
        let showing = list.read(cx).delegate().visible_count(cx) > 0;
        if !showing || list.read(cx).selected_index().is_none() {
            if action.shift
                && let Some(app) = &app
            {
                _ = app.update(cx, |app, cx| app.send_message(window, cx));
                cx.stop_propagation();
            }
            return;
        }
        list.update(cx, |list, cx| {
            list.delegate_mut().confirm(false, window, cx);
            cx.notify();
        });
        cx.stop_propagation();
    }
}

/// Esc closes the popup (its rows are cleared; the next keystroke or
/// Down opens it again).
fn close_on_escape(
    list: Entity<ListState<NickDelegate<TextareaMode>>>,
) -> impl Fn(&Escape, &mut Window, &mut gpui_kit::App) + 'static {
    move |_: &Escape, window, cx| {
        if list.read(cx).delegate().visible_count(cx) == 0 {
            return;
        }
        list.update(cx, |list, cx| {
            list.delegate_mut().cancel(window, cx);
            cx.notify();
        });
        cx.stop_propagation();
    }
}
