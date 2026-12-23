//! The title bar and the channel tab strips (top, wrapped and side).

use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::ElementExt as _;
use gpui_kit::component::Selectable as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::*;

use super::App;
use crate::config;
use crate::platform::window::{TITLEBAR_HEIGHT, WINDOW_CAPTION_INSET, window_drag_area};

/// The title bar and tab strips: pointer state and measurements.
pub(super) struct TitlebarState {
    /// Set on a title-bar press until the pointer moves: dragging the tab bar
    /// background moves the window.
    pub(super) should_move: bool,
    /// Left/right tab bar resize drag: (pointer x at press, width at press).
    pub(super) side_tab_drag: Option<(f32, f32)>,
    /// Height of the title bar area in window pixels, measured each frame
    /// (34 for the compact/side bars; the wrapped tab strip grows taller).
    pub(super) height: Rc<std::cell::Cell<f32>>,
    /// Top-strip mode: the tab whose close button is showing on hover, and
    /// the horizontal spans of the TabBar tabs (window coordinates).
    pub(super) hovered_tab: Option<usize>,
    pub(super) tab_spans: Rc<std::cell::RefCell<Vec<(f32, f32)>>>,
    /// Scroll position of the vertical tab strip (when the tabs are on a side).
    pub(super) side_tab_scroll: gpui_kit::ScrollHandle,
    /// Open time and channel of the last second-click on a tab; a click
    /// within 400 ms of it counts as a double click (opens the streamer in
    /// the browser).
    pub(super) last_tab_click: Option<(std::time::Instant, String)>,
}

impl TitlebarState {
    pub(super) fn new() -> Self {
        Self {
            should_move: false,
            side_tab_drag: None,
            height: Rc::new(std::cell::Cell::new(TITLEBAR_HEIGHT)),
            hovered_tab: None,
            tab_spans: Rc::new(std::cell::RefCell::new(Vec::new())),
            side_tab_scroll: gpui_kit::ScrollHandle::new(),
            last_tab_click: None,
        }
    }
}

/// The payload carried while a tab is dragged along the strip: the dragged
/// tab's entity id (and its label, for the drag preview).
#[derive(Clone)]
struct DraggedTab {
    id: EntityId,
    label: SharedString,
}

/// The preview that follows the cursor while a tab is dragged.
struct TabDragPreview {
    label: SharedString,
}

impl Render for TabDragPreview {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .items_center()
            .h(px(30.0))
            .px_3()
            .rounded_t(cx.theme().radius)
            .border_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().tokens.tab_active)
            .text_color(cx.theme().tab_active_foreground)
            .opacity(0.8)
            .child(self.label.clone())
    }
}

impl App {
    /// The title bar / tab strip: a leading space for the macOS traffic
    /// lights, the channel tabs (a `TabBar`), and the trailing app controls
    /// (account, archive, add channel).
    pub(super) fn render_titlebar(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if config::settings().tab_bar_position == "top_wrapped" {
            return self.render_wrapped_titlebar(cx);
        }
        let colors = cx.theme().colors;
        let active = self.active;
        let hovered = self.titlebar.hovered_tab;
        if self.titlebar.tab_spans.borrow().len() != self.tabs.len() {
            self.titlebar
                .tab_spans
                .borrow_mut()
                .resize(self.tabs.len(), (0.0, 0.0));
        }
        let spans = self.titlebar.tab_spans.clone();
        let mut tabs: Vec<Tab> = Vec::new();
        for (i, tab) in self.tabs.iter().enumerate() {
            let (login, mentioned, live) = {
                let t = tab.read(cx);
                (t.login.clone(), t.unread_mentions && i != active, t.live)
            };
            let tab_entity = tab.entity_id();
            let label: SharedString = login.clone().into();
            let live_dot = live.then(live_dot);
            // TabBar tabs can't carry their own hover handler, and the bar's
            // shared `tab-bar` group would light up every tab at once. Each
            // tab plants two zero-size canvases — one in its prefix, one in
            // its suffix — that record its horizontal span; a mouse-move
            // handler on the bar picks the tab under the pointer. The close
            // button is an absolute overlay on the tab's right edge (the tab
            // renders `relative()`), so it takes no layout space and the
            // tabs don't shift on hover.
            let left = spans.clone();
            let right = spans.clone();
            let mention_color = crate::ui::theme::tab_mention_color(colors);
            tabs.push(
                Tab::new()
                    .prefix(div().flex().items_center().gap_1().child(canvas(
                        move |bounds, _, _| {
                            left.borrow_mut()[i].0 = f32::from(bounds.origin.x);
                        },
                        |_, _, _, _| {},
                    )))
                    .when(mentioned, |this| {
                        // Unread mention: the label is drawn in the mention
                        // colour instead of a badge dot.
                        this.child(div().text_color(mention_color).child(login.clone()))
                    })
                    .when(!mentioned, |this| this.label(login))
                    .suffix(
                        div()
                            .relative()
                            // Fill the tab's height (`Segmented` default size is
                            // 2rem) so the live dot's `top_0`/`right_0` anchor
                            // to the tab's outer top-right corner (the library
                            // wraps the suffix in a plain, unsized div).
                            .h(rems(2.0))
                            .child(canvas(
                                move |bounds, _, _| {
                                    right.borrow_mut()[i].1 =
                                        f32::from(bounds.origin.x) + f32::from(bounds.size.width);
                                },
                                |_, _, _, _| {},
                            ))
                            .when_some(live_dot, |el, dot| {
                                // Live dot: top-right corner, overlaying (not
                                // taking layout space in) the tab.
                                el.child(div().absolute().top(px(8.)).right(px(5.)).child(dot))
                            })
                            .when(hovered == Some(i), |el| {
                                el.child(
                                    div()
                                        .absolute()
                                        .top_0()
                                        .right_0()
                                        .bottom_0()
                                        .flex()
                                        .items_center()
                                        .child(
                                            Button::new(("close-tab", i))
                                                .ghost()
                                                .xsmall()
                                                .icon(gpui_kit::component::Icon::new(
                                                    gpui_kit::assets::IconName::Close,
                                                ))
                                                .tooltip("Close tab")
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        // Don't select the tab as well.
                                                        cx.stop_propagation();
                                                        this.close_tab(i, cx);
                                                        this.focus_message_input(window, cx);
                                                    },
                                                )),
                                        ),
                                )
                            }),
                    )
                    // Drag a tab along the strip to reorder it.
                    .on_drag(
                        DraggedTab {
                            id: tab_entity,
                            label,
                        },
                        |drag: &DraggedTab, _offset, _window, cx| {
                            let label = drag.label.clone();
                            cx.new(|_| TabDragPreview { label })
                        },
                    )
                    // Dropping a dragged tab on this one moves it to this
                    // tab's place in the strip.
                    .drag_over::<DraggedTab>(|style, _, _, cx| {
                        style
                            .bg(cx.theme().tokens.tab_active)
                            .border_color(cx.theme().drag_border)
                    })
                    .on_drop(cx.listener(move |this, drag: &DraggedTab, _window, cx| {
                        if let Some(from) = this.tabs.iter().position(|t| t.entity_id() == drag.id)
                        {
                            this.move_tab(from, i, cx);
                        }
                    })),
            );
        }

        let height = self.titlebar.height.clone();
        let move_spans = self.titlebar.tab_spans.clone();
        h_flex()
            .id("titlebar")
            .w_full()
            .h(px(TITLEBAR_HEIGHT))
            .items_center()
            .gap_2()
            .bg(colors.tab_bar)
            .on_prepaint(move |bounds, _, _| {
                height.set(f32::from(bounds.size.height));
            })
            // Room for the macOS traffic lights, which float over the top of
            // the content (transparent title bar).
            .when(cfg!(target_os = "macos"), |el| el.pl(px(80.0)))
            .child(
                div().flex_1().min_w_0().h_full().child(
                    h_flex()
                        .id("tab-strip")
                        .items_end()
                        .h_full()
                        .w_full()
                        .child(
                            div().flex_1().min_w_0().child(
                                TabBar::new("channel-tabs")
                                    //.folder()
                                    //.pill()
                                    .segmented()
                                    .selected_index(active)
                                    .children(tabs)
                                    // The (empty) suffix makes the bar lay
                                    // out its `last_empty_space` after the
                                    // tabs — the drop zone that takes a
                                    // dragged tab to the end of the strip.
                                    .suffix(div())
                                    .last_empty_space(
                                        window_drag_area()
                                            .id("tab-strip-tail")
                                            .self_stretch()
                                            .flex_grow_1()
                                            .min_w_16()
                                            .on_drop(cx.listener(
                                                |this, drag: &DraggedTab, _window, cx| {
                                                    if let Some(from) = this
                                                        .tabs
                                                        .iter()
                                                        .position(|t| t.entity_id() == drag.id)
                                                    {
                                                        let to = this.tabs.len().saturating_sub(1);
                                                        this.move_tab(from, to, cx);
                                                    }
                                                },
                                            )),
                                    )
                                    .on_click(cx.listener(|this, ix: &usize, window, cx| {
                                        // Double clicking a tab selects it and
                                        // opens its Twitch page; it does not
                                        // zoom the window.
                                        window.prevent_default();
                                        // The tab bar also reports clicks on a
                                        // tab's close button; the tab may
                                        // already be gone by now.
                                        this.click_tab(*ix, window, cx);
                                    })),
                            ),
                        ),
                ),
            )
            .child(
                h_flex()
                    .h_full()
                    .items_center()
                    .gap_1()
                    .pl(px(8.0))
                    .pr(px(4.0))
                    // Leave room for the caption buttons, which the window
                    // draws over the title bar (see `App::render`).
                    .when(self.caption_buttons_inset() > 0., |el| {
                        el.pr(px(4.0 + self.caption_buttons_inset()))
                    })
                    .child(self.render_title_suffix(cx)),
            )
            // Picks the tab whose recorded span contains the pointer. Leaving
            // the bar is handled on the root (see `on_mouse_move` below): a
            // mouse-move only reaches this handler while the pointer is over
            // the bar.
            .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
                if config::settings().tab_bar_position != "top" {
                    return;
                }
                let x = f32::from(event.position.x);
                let next = move_spans
                    .borrow()
                    .iter()
                    .position(|(l, r)| *r > *l && x >= *l && x <= *r);
                if next != this.titlebar.hovered_tab {
                    this.titlebar.hovered_tab = next;
                    this.changed(cx);
                }
            }))
            .into_any_element()
    }

    /// The "Top" (wrapped) title bar: the app controls on the first row, the
    /// channel tabs as wrapping pills below them. Only the pill under the
    /// pointer shows its close button (an absolute overlay, so nothing
    /// shifts). Selection rides on each `Tab`'s own `on_click`; drag/drop
    /// reorders like the compact bar.
    fn render_wrapped_titlebar(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme().colors;
        let active = self.active;
        let hovered = self.titlebar.hovered_tab;
        let mut row = h_flex()
            .id("tabs-wrap")
            .flex_wrap()
            .items_center()
            .gap_1()
            .w_full()
            .min_w_0();
        for (i, tab) in self.tabs.iter().enumerate() {
            let (login, mentioned, live) = {
                let t = tab.read(cx);
                (t.login.clone(), t.unread_mentions && i != active, t.live)
            };
            let tab_entity = tab.entity_id();
            let label: SharedString = login.clone().into();
            let selected = i == active;
            let mention_color = crate::ui::theme::tab_mention_color(colors);
            // Each pill is its own id'd wrapper so GPUI element ids don't
            // collide across tabs (same trick as the side tab strip). The
            // active look is the same inset rounded fill the TabBar's
            // segmented indicator paints.
            row = row.child(
                h_flex()
                    .id(("wrap-tab", i))
                    .relative()
                    .items_center()
                    .gap_1()
                    .px_1()
                    .rounded_lg()
                    .when(selected, |el| {
                        el.bg(cx.theme().tokens.background).shadow_xs()
                    })
                    .text_color(if selected {
                        colors.tab_active_foreground
                    } else {
                        colors.muted_foreground
                    })
                    .hover(|el| el.text_color(colors.tab_active_foreground))
                    .child(
                        Tab::new()
                            .segmented()
                            .selected(selected)
                            .when(mentioned, |this| {
                                // Unread mention: the label is drawn in the
                                // mention colour instead of a badge dot.
                                this.child(div().text_color(mention_color).child(login.clone()))
                            })
                            .when(!mentioned, |this| this.label(login))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                // Double clicking a tab selects it and opens
                                // its Twitch page; it does not zoom the
                                // window.
                                window.prevent_default();
                                this.click_tab(i, window, cx);
                            }))
                            .on_drag(
                                DraggedTab {
                                    id: tab_entity,
                                    label,
                                },
                                |drag: &DraggedTab, _offset, _window, cx| {
                                    let label = drag.label.clone();
                                    cx.new(|_| TabDragPreview { label })
                                },
                            ),
                    )
                    .when(live, |el| {
                        // Live dot: top-right corner, overlaying the pill.
                        // Offset by the pill's `px_1` padding so the dot sits
                        // on the pill's outer edge, not inside the padding.
                        el.child(
                            div()
                                .absolute()
                                .top(px(-2.0))
                                .right(px(-2.0))
                                .child(live_dot()),
                        )
                    })
                    .when(hovered == Some(i), |el| {
                        el.child(
                            div()
                                .absolute()
                                .top_0()
                                .right_0()
                                .bottom_0()
                                .flex()
                                .items_center()
                                .child(
                                    Button::new(("close-tab-wrap", i))
                                        .ghost()
                                        .xsmall()
                                        .icon(gpui_kit::component::Icon::new(
                                            gpui_kit::assets::IconName::Close,
                                        ))
                                        .tooltip("Close tab")
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            cx.stop_propagation();
                                            this.close_tab(i, cx);
                                            this.focus_message_input(window, cx);
                                        })),
                                ),
                        )
                    })
                    .drag_over::<DraggedTab>(|style, _, _, cx| {
                        style
                            .bg(cx.theme().tokens.tab_active)
                            .border_color(cx.theme().drag_border)
                    })
                    .on_drop(cx.listener(move |this, drag: &DraggedTab, _window, cx| {
                        if let Some(from) = this.tabs.iter().position(|t| t.entity_id() == drag.id)
                        {
                            this.move_tab(from, i, cx);
                        }
                    }))
                    // Per-pill hover (not a whole-bar group): only the pill
                    // under the pointer shows its close button.
                    .on_hover(cx.listener(move |this, hovered, _, cx| {
                        let next = if *hovered { Some(i) } else { None };
                        let changed = match next {
                            Some(ix) => this.titlebar.hovered_tab != Some(ix),
                            None => this.titlebar.hovered_tab == Some(i),
                        };
                        if changed {
                            if let Some(ix) = next {
                                this.titlebar.hovered_tab = Some(ix);
                            } else if this.titlebar.hovered_tab == Some(i) {
                                this.titlebar.hovered_tab = None;
                            }
                            this.changed(cx);
                        }
                    })),
            );
        }

        let height = self.titlebar.height.clone();
        h_flex()
            .id("titlebar")
            .w_full()
            .min_h(px(TITLEBAR_HEIGHT))
            // The bar grows with the wrapped rows; the chat body below it
            // takes the rest, so the bar must not be squeezed into the body.
            .flex_shrink_0()
            .items_start()
            .gap_2()
            .bg(colors.tab_bar)
            .on_prepaint(move |bounds, _, _| {
                height.set(f32::from(bounds.size.height).max(TITLEBAR_HEIGHT));
            })
            // No traffic-light inset in wrapped mode: the tab rows use the
            // full width.
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    // First row: the app controls, aligned right (same row
                    // height as the compact title bar).
                    .child(
                        h_flex()
                            .w_full()
                            .h(px(TITLEBAR_HEIGHT))
                            .items_center()
                            .justify_end()
                            .gap_1()
                            .pl(px(8.0))
                            .pr(px(4.0))
                            // Leave room for the caption buttons, which the
                            // window draws over the title bar (see
                            // `App::render`).
                            .when(self.caption_buttons_inset() > 0., |el| {
                                el.pr(px(4.0 + self.caption_buttons_inset()))
                            })
                            // The empty part of the row moves the window.
                            .when(cfg!(target_os = "windows"), |el| {
                                el.child(window_drag_area().flex_1().h_full())
                            })
                            .child(self.render_title_suffix(cx)),
                    )
                    // The wrapping tab pills.
                    .child(div().w_full().px_2().pb_1().child(row)),
            )
            .into_any_element()
    }

    /// The slim top bar used when the tabs live on a side: room for the
    /// traffic lights and the window drag area, with the app controls on the
    /// right (the tabs are in the side strip).
    pub(super) fn render_topbar(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme().colors;
        let height = self.titlebar.height.clone();
        h_flex()
            .id("titlebar")
            .w_full()
            .h(px(TITLEBAR_HEIGHT))
            .flex_shrink_0()
            .items_center()
            .bg(colors.tab_bar)
            .on_prepaint(move |bounds, _, _| {
                height.set(f32::from(bounds.size.height));
            })
            .when(cfg!(target_os = "macos"), |el| el.pl(px(80.0)))
            // The empty left side moves the window.
            .child(window_drag_area().flex_1().h_full())
            .child(
                h_flex()
                    .h_full()
                    .items_center()
                    .gap_1()
                    .pl(px(8.0))
                    .pr(px(4.0))
                    // Leave room for the caption buttons, which the window
                    // draws over the top bar (see `App::render`).
                    .when(self.caption_buttons_inset() > 0., |el| {
                        el.pr(px(4.0 + self.caption_buttons_inset()))
                    })
                    .child(self.render_title_suffix(cx)),
            )
            .into_any_element()
    }

    /// The vertical channel tab strip (same tab behaviour as the horizontal
    /// one: click, close button, unread-mention dot, drag to reorder).
    pub(super) fn render_side_tabs(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme().colors;
        let active = self.active;
        let mut rows: Vec<AnyElement> = Vec::new();
        for (i, tab) in self.tabs.iter().enumerate() {
            let (login, mentioned, live) = {
                let t = tab.read(cx);
                (t.login.clone(), t.unread_mentions && i != active, t.live)
            };
            let tab_entity = tab.entity_id();
            let label: SharedString = login.clone().into();
            let selected = i == active;
            let mention_color = crate::ui::theme::tab_mention_color(colors);
            // The row is its own id'd wrapper so GPUI element ids don't
            // collide across tabs (same trick as the wrapped top strip). It
            // looks like the top tabs: the active row is an inset rounded fill
            // (the segmented indicator's colour) with a subtle shadow, and the
            // close button only shows for the hovered row; the label takes the
            // hover fill and text colour the segmented `Tab` gives it.
            rows.push(
                h_flex()
                    .id(("side-tab", i))
                    .relative()
                    .w_full()
                    .items_center()
                    .gap_1()
                    .px_1()
                    .rounded_lg()
                    .when(selected, |el| {
                        el.bg(cx.theme().tokens.background).shadow_xs()
                    })
                    .text_color(if selected {
                        colors.tab_active_foreground
                    } else {
                        colors.muted_foreground
                    })
                    .hover(|el| el.text_color(colors.tab_active_foreground))
                    .child(
                        // The label keeps the same size as in the top bar and
                        // ellipsizes when the close button slides in on hover.
                        div()
                            .flex_1()
                            .min_w_0()
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .map(|this| {
                                if mentioned {
                                    // Unread mention: the label is drawn in
                                    // the mention colour instead of a badge dot.
                                    this.text_color(mention_color).child(login.clone())
                                } else {
                                    this.child(login)
                                }
                            }),
                    )
                    .when(live, |el| {
                        // Live dot: top-right corner, overlaying the row.
                        // Offset by the row's `px_1` padding so the dot sits
                        // on the row's outer edge, not inside the padding.
                        el.child(
                            div()
                                .absolute()
                                .top(px(-2.0))
                                .right(px(-2.0))
                                .child(live_dot()),
                        )
                    })
                    .when(self.titlebar.hovered_tab == Some(i), |el| {
                        el.child(
                            Button::new(("close-tab-side", i))
                                .ghost()
                                .xsmall()
                                .icon(gpui_kit::component::Icon::new(
                                    gpui_kit::assets::IconName::Close,
                                ))
                                .tooltip("Close tab")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.close_tab(i, cx);
                                    this.focus_message_input(window, cx);
                                })),
                        )
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        // Double clicking a tab selects it and opens its
                        // Twitch page; it does not zoom the window.
                        window.prevent_default();
                        this.click_tab(i, window, cx);
                    }))
                    .on_drag(
                        DraggedTab {
                            id: tab_entity,
                            label,
                        },
                        |drag: &DraggedTab, _offset, _window, cx| {
                            let label = drag.label.clone();
                            cx.new(|_| TabDragPreview { label })
                        },
                    )
                    .on_hover(cx.listener(move |this, hovered, _, cx| {
                        let next = if *hovered { Some(i) } else { None };
                        let changed = match next {
                            Some(ix) => this.titlebar.hovered_tab != Some(ix),
                            None => this.titlebar.hovered_tab == Some(i),
                        };
                        if changed {
                            if let Some(ix) = next {
                                this.titlebar.hovered_tab = Some(ix);
                            } else if this.titlebar.hovered_tab == Some(i) {
                                this.titlebar.hovered_tab = None;
                            }
                            this.changed(cx);
                        }
                    }))
                    .drag_over::<DraggedTab>(|style, _, _, cx| {
                        style
                            .bg(cx.theme().tokens.tab_active)
                            .border_color(cx.theme().drag_border)
                    })
                    .on_drop(cx.listener(move |this, drag: &DraggedTab, _window, cx| {
                        if let Some(from) = this.tabs.iter().position(|t| t.entity_id() == drag.id)
                        {
                            this.move_tab(from, i, cx);
                        }
                    }))
                    .into_any_element(),
            );
        }
        let scroll = self.titlebar.side_tab_scroll.clone();
        let mut scroll_area = v_flex()
            .id("side-tabs-scroll")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&scroll)
            .gap_1()
            .p_2()
            .children(rows);
        // Drop zone under the last tab: drag a tab there to move it to the end.
        scroll_area = scroll_area.child(
            div()
                .id("side-tab-tail")
                .w_full()
                .min_h(px(24.0))
                .flex_grow_1()
                .on_drop(cx.listener(|this, drag: &DraggedTab, _window, cx| {
                    if let Some(from) = this.tabs.iter().position(|t| t.entity_id() == drag.id) {
                        let to = this.tabs.len().saturating_sub(1);
                        this.move_tab(from, to, cx);
                    }
                })),
        );
        let left = config::settings().tab_bar_position == "left";
        let width = config::settings().side_tab_width;
        // Drag handle on the bar's inner edge (right edge for a left bar, left
        // edge for a right bar) to resize it.
        let handle = div()
            .id("side-tabs-resize")
            .absolute()
            .top_0()
            .bottom_0()
            .when(left, |el| el.right_0())
            .when(!left, |el| el.left_0())
            .w(px(6.0))
            .cursor_col_resize()
            .hover(|el| el.bg(colors.accent.opacity(0.5)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _window, cx| {
                    cx.stop_propagation();
                    this.titlebar.side_tab_drag = Some((
                        f32::from(event.position.x),
                        config::settings().side_tab_width,
                    ));
                    this.changed(cx);
                }),
            );
        v_flex()
            .id("side-tabs")
            .relative()
            .w(px(width))
            .h_full()
            .flex_shrink_0()
            .bg(colors.tab_bar)
            .when(left, |el| el.border_r_1())
            .when(!left, |el| el.border_l_1())
            .border_color(colors.border)
            .child(scroll_area)
            .child(handle)
            .into_any_element()
    }

    /// The width the caption buttons take out of the title bar's right edge.
    /// The buttons are drawn by the window root as an overlay (see
    /// `App::render`), so the title bars reserve room for them with this.
    fn caption_buttons_inset(&self) -> f32 {
        WINDOW_CAPTION_INSET.with(|inset| inset.get())
    }

    /// Renders the trailing controls of the title bar: the
    /// account menu, the mentions archive toggle and the add-channel button.
    pub fn render_title_suffix(&mut self, cx: &mut Context<Self>) -> AnyElement {
        h_flex()
            .items_center()
            .gap_1()
            .child(self.render_account_menu(cx))
            .child(self.render_follows_menu(cx))
            .child(
                Button::new("mentions-archive")
                    .ghost()
                    .xsmall()
                    .icon(gpui_kit::component::Icon::new(
                        gpui_kit::assets::IconName::Archive,
                    ))
                    .tooltip("Recent mentions")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.toggle_archive(cx);
                        // Focus the chat area so Esc closes the panel (and
                        // typing still goes to chat).
                        if this.popups.archive.is_some() {
                            this.focus_message_input(window, cx);
                        }
                    })),
            )
            .child(
                Button::new("always-on-top")
                    .ghost()
                    .xsmall()
                    .selected(self.window.always_on_top)
                    .when(self.window.always_on_top, |this| {
                        this.bg(transparent_black())
                    })
                    .icon(gpui_kit::component::Icon::new(
                        if self.window.always_on_top {
                            gpui_kit::assets::IconName::Pin
                        } else {
                            gpui_kit::assets::IconName::PinOff
                        },
                    ))
                    .tooltip(if self.window.always_on_top {
                        "Unpin window"
                    } else {
                        "Pin window on top"
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.toggle_always_on_top(window, cx);
                    })),
            )
            .child(
                Button::new("open-settings")
                    .ghost()
                    .xsmall()
                    .icon(gpui_kit::component::Icon::new(
                        gpui_kit::assets::IconName::Cog,
                    ))
                    .tooltip("Settings")
                    .on_click(cx.listener(|_, _, _window, cx| {
                        crate::settings::open(cx);
                    })),
            )
            .child(
                Button::new("new-channel")
                    .ghost()
                    .xsmall()
                    .icon(gpui_kit::component::Icon::new(
                        gpui_kit::assets::IconName::Plus,
                    ))
                    .tooltip("Add channel")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_new_channel_dialog(window, cx);
                    })),
            )
            .into_any_element()
    }
}

/// The small live dot badge shown in a live tab's top-right corner. It is
/// absolutely positioned by the tab, so it never takes layout space.
fn live_dot() -> Div {
    div().size(px(7.0)).rounded_full().bg(gpui::rgb(0xff0000))
}
