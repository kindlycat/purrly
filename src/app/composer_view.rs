//! Rendering the message box, its reply banner and the autocomplete popup.

use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::ElementExt as _;
use gpui_kit::component::IndexPath;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Enter, Escape, IndentInline, MoveDown, MoveUp};
use gpui_kit::component::input::{Textarea, TextareaMode, TextareaState};
use gpui_kit::component::list::{List, ListDelegate as _, ListState};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::*;

use super::App;
use super::chat_view::ChatRenderArgs;
use super::input_tokens::{input_token_hover, render_input_token};
use crate::chat::ReplyTarget;
use crate::ui::autocomplete::NickDelegate;

/// The composer: reply banner, image drop target and message box.
pub(super) fn render_composer(
    args: &ChatRenderArgs,
    reply_target: Option<ReplyTarget>,
    colors: gpui_kit::component::theme::ThemeColor,
    window: &mut Window,
    cx: &mut Context<App>,
) -> impl IntoElement {
    let reply_deleted = args.tab.read(cx).reply_target_deleted();
    v_flex()
        // Dropping image files onto the composer uploads them and
        // pastes the resulting link into the message box.
        .drag_over::<gpui_kit::ExternalPaths>(move |style, _, _, _| {
            style.bg(gpui_kit::hsla(0.6, 0.8, 0.5, 0.15))
        })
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
        .child(
            h_flex()
                .p_2()
                .gap_2()
                .child(render_message_box(args, window, cx)),
        )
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
            colors.danger,
        )
    } else {
        (
            format!("Replying to {}: {}", target.display_name, target.body),
            colors.muted_foreground,
        )
    };
    h_flex()
        .px_3()
        .pt_2()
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
            div()
                .id("cancel-reply")
                .px_1()
                .rounded_sm()
                .cursor_pointer()
                .text_color(colors.muted_foreground)
                .hover(|s| s.bg(colors.border))
                .child("×")
                .on_click(cx.listener(|this, _, _, cx| this.cancel_reply(cx))),
        )
        .into_any_element()
}

/// The message box: borderless wrapper measuring the bounds, opaque surface,
/// key bindings for the autocomplete, and the textarea.
fn render_message_box(
    args: &ChatRenderArgs,
    _window: &mut Window,
    cx: &mut Context<App>,
) -> impl IntoElement {
    let message_input = args.message_input.clone();
    let nick_list = args.nick_list.clone();
    let input_bounds = args.input_bounds.clone();
    div()
        .flex_1()
        .min_w_0()
        // Measured on a borderless wrapper: `on_prepaint` reports the
        // children's bounds, which sit inside the box's 1px border.
        .on_prepaint(move |b, _, _| input_bounds.set(b))
        .child(
            render_message_box_inner(args, &nick_list, &message_input, cx)
                // The textarea keeps the full box width; the editor wraps
                // every line 20pt short of the box edge (its 10pt right
                // padding plus a 10pt wrap margin), which leaves the column
                // for the emote button free at any number of lines.
                .child(div().flex_1().min_w_0().child(render_textarea(
                    &message_input,
                    args.authorized,
                    cx,
                )))
                .child(
                    // Vertically centered on the first text line (the line
                    // box starts at the textarea's 8px inner top padding and
                    // is 20pt tall; the 16pt button has 2pt above its icon).
                    // 4pt from the right border: the icon keeps its right
                    // padding.
                    div().absolute().right(px(4.0)).top(px(10.0)).child(
                        Button::new("emote-panel-toggle")
                            .ghost()
                            .xsmall()
                            .size(px(16.0))
                            .icon(gpui_kit::component::Icon::new(
                                gpui_kit::assets::IconName::FaceSlightlySmiling,
                            ))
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
                ),
        )
}

/// The bordered message box surface with the autocomplete key bindings
/// attached. The capture actions must sit on this element itself: dispatch
/// walks the focused textarea's ancestors, so a sibling wrapper would never
/// see them.
fn render_message_box_inner(
    args: &ChatRenderArgs,
    nick_list: &Entity<ListState<NickDelegate<TextareaMode>>>,
    message_input: &Entity<TextareaState>,
    cx: &mut Context<App>,
) -> Div {
    // One surface shared with the autocomplete list and a 1px border, both
    // straight from the theme. The height is the textarea's own (auto):
    // `size_full()` would make the box exactly as tall as the textarea's
    // minimum line height, and the border would then eat into the line and
    // clip its top and bottom (emotes and text alike).
    h_flex()
        .relative()
        .w_full()
        .min_w_0()
        .bg(cx.theme().secondary)
        .border_1()
        .rounded(px(8.0))
        .border_color(cx.theme().border)
        .when(args.autocomplete_visible, |el| el.rounded_t(px(0.)))
        .capture_action(accept_or_open_on_tab(
            nick_list.clone(),
            message_input.clone(),
        ))
        .capture_action(select_next_on_down(
            nick_list.clone(),
            message_input.clone(),
        ))
        .capture_action(select_previous_on_up(nick_list.clone()))
        .capture_action(accept_on_enter(nick_list.clone()))
        .capture_action(close_on_escape(nick_list.clone()))
}

fn render_textarea(
    message_input: &Entity<TextareaState>,
    authorized: bool,
    cx: &mut Context<App>,
) -> impl IntoElement {
    Textarea::new(message_input)
        .disabled(!authorized)
        // The wrapper owns the border and background; the text sits flush
        // inside it, with no inner padding.
        .appearance(false)
        .p_0()
        // Completed emotes are atomic inline tokens, drawn as emote images.
        .token({
            let weak = cx.weak_entity();
            move |ctx, _window, cx| render_input_token(ctx, &weak, cx)
        })
        // Hovering an emote/emoji token shows its tooltip (name and source),
        // like the emotes in a chat line.
        .on_token_hover({
            let weak = cx.weak_entity();
            move |event: &gpui_kit::component::input::InlineTokenHoverEvent, window, cx| {
                input_token_hover(&weak, event, window, cx);
            }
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
    // (so those words become emote tokens); otherwise let the input paste.
    let Some(text) = item.text().filter(|t| !t.is_empty()) else {
        return false;
    };
    let has_tokens = !crate::ui::autocomplete::mention_words(&text).is_empty()
        || !crate::emotes::emoji::find_shortcodes(&text).is_empty()
        || !crate::emotes::emoji::find_raw(&text).is_empty()
        || {
            let this = app.read(cx);
            this.tabs.get(this.active).is_some_and(|tab| {
                let registry = &tab.read(cx).registry;
                !crate::ui::autocomplete::emote_words(&text, &|w| registry.by_name.contains_key(w))
                    .is_empty()
            })
        };
    if !has_tokens {
        return false;
    }
    // The message box is multi-line: keep pasted line breaks as they are.
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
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

/// The autocomplete popup: a plain list attached to the message box.
pub(super) fn render_autocomplete_popup(
    nick_list: Entity<ListState<NickDelegate<TextareaMode>>>,
    input_bounds: Rc<std::cell::Cell<Bounds<Pixels>>>,
    cx: &mut Context<App>,
) -> AnyElement {
    let bounds = input_bounds.get();
    let list = nick_list.clone();
    let weak = cx.weak_entity();
    let panel = v_flex()
        .occlude()
        .w(bounds.size.width)
        // Same surface as the box, 1px border, but no bottom border and
        // no bottom round corners: the list attaches at its bottom edge.
        .bg(cx.theme().secondary)
        .border_1()
        .border_b_0()
        .border_color(cx.theme().border)
        .rounded(px(8.))
        .rounded_b(px(0.))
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
            List::new(&nick_list)
                .with_size(gpui_kit::component::Size::Medium)
                .max_h(rems(20.))
                // Inset the rows: the selected row's fill is rounded and must
                // stay inside the panel's rounded corners.
                .p_1(),
        );
    deferred(
        gpui_kit::base::Positioner::side(bounds)
            // Opens upward: the list's bottom edge joins the box's top edge.
            .placement(gpui_kit::base::Placement::Top)
            .align(gpui_kit::base::Align::Start)
            // Overlap the box by 1px: the list's bottom edge sits on the box's
            // top border, hiding the seam.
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
        let value = input.read(cx).value().to_string();
        let target = list.read(cx).delegate().target();
        if let Some((kind, name)) = target
            && list.read(cx).delegate().is_active(&value)
        {
            if crate::ui::autocomplete::apply_completion(&input, &value, kind, &name, window, cx) {
                list.update(cx, |list, _| list.delegate_mut().clear_bare());
                cx.stop_propagation();
            }
            return;
        }
        // No popup: Tab on a word opens the emote list for it.
        if list.read(cx).delegate().is_active(&value) {
            return;
        }
        let opened = list.update(cx, |list, cx| {
            list.delegate_mut().begin_bare_emote(&value, cx)
        });
        if opened {
            cx.stop_propagation();
            window.dispatch_action(Box::new(MoveDown), cx);
        }
    }
}

/// Down moves through the popup's rows (wrapping), or opens the popup
/// for what is typed: selecting the first match after Esc/Enter cleared it.
fn select_next_on_down(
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
        // Closed (or dismissed): search for the text and highlight the
        // first match.
        let raw = input.read(cx).value().to_string();
        if !list.read(cx).delegate().is_active(&raw) {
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

/// Up moves to the previous row; on the first row it wraps to the last.
fn select_previous_on_up(
    list: Entity<ListState<NickDelegate<TextareaMode>>>,
) -> impl Fn(&MoveUp, &mut Window, &mut gpui_kit::App) + 'static {
    move |_: &MoveUp, window, cx| {
        let shown = list.read(cx).delegate().visible_count(cx);
        if shown == 0 {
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

/// Enter accepts the highlighted row; with nothing highlighted it sends
/// the message as usual.
fn accept_on_enter(
    list: Entity<ListState<NickDelegate<TextareaMode>>>,
) -> impl Fn(&Enter, &mut Window, &mut gpui_kit::App) + 'static {
    move |_: &Enter, window, cx| {
        let showing = list.read(cx).delegate().visible_count(cx) > 0;
        if !showing || list.read(cx).selected_index().is_none() {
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
