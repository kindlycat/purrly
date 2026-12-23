//! The copypasta search popup (`/pasta <query>`).

use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::*;

use super::{App, OnCloseFn, OnPickFn};

/// The copypasta search popup opened by `/pasta <query>`.
pub(super) struct PastaPopup {
    /// The search query.
    pub(super) query: String,
    /// Search results (empty while loading / on error / when nothing matched).
    pub(super) items: Vec<crate::pasta::Pasta>,
    pub(super) loading: bool,
    pub(super) error: Option<String>,
    pub(super) scroll: gpui_kit::ScrollHandle,
}

/// The data needed to render the copypasta popup in one frame.
pub(super) struct PastaView {
    pub(super) query: String,
    pub(super) items: Rc<Vec<crate::pasta::Pasta>>,
    pub(super) loading: bool,
    pub(super) error: Option<String>,
    pub(super) scroll: gpui_kit::ScrollHandle,
}

impl App {
    /// Opens the copypasta search popup for `query` and fetches its results.
    pub(super) fn open_pasta_popup(&mut self, query: String, cx: &mut Context<Self>) {
        let query = query.trim().to_string();
        self.popups.pasta = Some(PastaPopup {
            query: query.clone(),
            items: Vec::new(),
            loading: true,
            error: None,
            scroll: gpui_kit::ScrollHandle::new(),
        });
        self.changed(cx);
        let weak = cx.weak_entity();
        let http = self.http.clone();
        cx.spawn(async move |_, cx| {
            let result = crate::pasta::search(http, &query).await;
            cx.update(|cx| {
                if let Some(app) = weak.upgrade() {
                    app.update(cx, |this, cx| {
                        // Ignore a result for a popup that was closed or
                        // replaced by another search meanwhile.
                        let Some(popup) = this.popups.pasta.as_mut() else {
                            return;
                        };
                        if popup.query != query {
                            return;
                        }
                        popup.loading = false;
                        match result {
                            Ok(items) => popup.items = items,
                            Err(e) => popup.error = Some(e),
                        }
                        this.changed(cx);
                    });
                }
            });
        })
        .detach();
    }

    pub(super) fn close_pasta(&mut self, cx: &mut Context<Self>) {
        self.popups.pasta = None;
        self.changed(cx);
    }

    /// Puts a picked copypasta into the message box (replacing a still-typed
    /// `/pasta ...` command, if any) and closes the popup.
    fn paste_pasta(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.message_input.read(cx).value().to_string();
        let trimmed = current.trim();
        let prefix = if let Some(rest) = trimmed.strip_prefix("/pasta") {
            // The command may still be in the box (Esc closes the popup, the
            // text is cleared on Enter): drop it.
            if rest.is_empty() || rest.starts_with(char::is_whitespace) {
                ""
            } else {
                &current[..]
            }
        } else {
            trimmed
        };
        let value = if prefix.is_empty() {
            text.to_string()
        } else {
            format!("{prefix} {text}")
        };
        self.message_input
            .update(cx, |input, cx| input.set_value(value, window, cx));
        self.popups.pasta = None;
        self.focus_message_input(window, cx);
        self.changed(cx);
    }
}

/// The copypasta search popup opened by `/pasta`: a centered panel listing
/// the results of the search (text and author); clicking a result puts its
/// text into the message box.
fn render_pasta_popup(
    pasta: PastaView,
    on_pick: &OnPickFn,
    on_close: &OnCloseFn,
    colors: &gpui_kit::component::theme::ThemeColor,
    _cx: &mut gpui_kit::App,
) -> AnyElement {
    let on_close_btn = on_close.clone();
    let scroll = pasta.scroll.clone();
    let mut list = v_flex().id("pasta-list").flex_1().min_h_0();
    let body: AnyElement = if pasta.loading {
        div()
            .px_3()
            .py_3()
            .text_sm()
            .text_color(colors.muted_foreground)
            .child("Searching…")
            .into_any_element()
    } else if let Some(err) = &pasta.error {
        div()
            .px_3()
            .py_3()
            .text_sm()
            .text_color(colors.danger)
            .child(err.clone())
            .into_any_element()
    } else if pasta.items.is_empty() {
        div()
            .px_3()
            .py_3()
            .text_sm()
            .text_color(colors.muted_foreground)
            .child("No copypastas found.")
            .into_any_element()
    } else {
        for (ix, item) in pasta.items.iter().enumerate() {
            let on_pick = on_pick.clone();
            let text = item.text.clone();
            list = list.child(
                v_flex()
                    .id(("pasta-item", ix))
                    .cursor_pointer()
                    .hover(|s| s.bg(colors.border))
                    .px_3()
                    .py_2()
                    .gap_1()
                    .border_b_1()
                    .border_color(colors.border)
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .text_sm()
                            .text_color(colors.foreground)
                            .child(item.text.clone()),
                    )
                    .when_some(item.author.clone(), |el, author| {
                        el.child(
                            div()
                                .text_xs()
                                .text_color(colors.muted_foreground)
                                .child(format!("by {author}")),
                        )
                    })
                    .on_click(move |_: &ClickEvent, window, cx| on_pick(&text, window, cx)),
            );
        }
        div()
            .id("pasta-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&scroll)
            .child(list)
            .into_any_element()
    };
    v_flex()
        .id("pasta-panel")
        .occlude()
        .w(px(560.0))
        .max_h(relative(0.7))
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
                .gap_2()
                .items_center()
                .justify_between()
                .border_b_1()
                .border_color(colors.border)
                .child(
                    div()
                        .min_w_0()
                        .text_sm()
                        .text_color(colors.foreground)
                        .child(format!("Pasta search: \"{}\"", pasta.query)),
                )
                .child(
                    div()
                        .id("pasta-close")
                        .px_1()
                        .rounded_sm()
                        .cursor_pointer()
                        .text_color(colors.muted_foreground)
                        .hover(|s| s.bg(colors.border))
                        .child("×")
                        .on_click(move |_: &ClickEvent, window, cx| on_close_btn(window, cx)),
                ),
        )
        .child(body)
        .into_any_element()
}

/// The pasta popup, centered, and its click-outside backdrop.
pub(super) fn render_pasta_overlay(
    pasta: Option<PastaView>,
    colors: gpui_kit::component::theme::ThemeColor,
    cx: &mut Context<App>,
) -> Option<AnyElement> {
    let pasta = pasta?;
    let on_close: OnCloseFn = {
        let weak = cx.weak_entity();
        Rc::new(move |_window, cx| {
            if let Some(app) = weak.upgrade() {
                app.update(cx, |this, cx| this.close_pasta(cx));
            }
        })
    };
    let on_pick: OnPickFn = {
        let weak = cx.weak_entity();
        Rc::new(move |text, window, cx| {
            if let Some(app) = weak.upgrade() {
                app.update(cx, |this, cx| this.paste_pasta(text, window, cx));
            }
        })
    };
    let panel = render_pasta_popup(pasta, &on_pick, &on_close, &colors, cx);
    let on_close_bg = on_close.clone();
    Some(
        div()
            .absolute()
            .inset_0()
            .id("pasta-backdrop")
            .on_mouse_down(MouseButton::Left, move |_: &MouseDownEvent, window, cx| {
                on_close_bg(window, cx);
            })
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(panel),
            )
            .into_any_element(),
    )
}
