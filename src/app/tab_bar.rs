//! The top strip of the window and the channel tabs (in the strip, wrapped
//! below it, or in a sidebar).

use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::prelude::FluentBuilder as _;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::theme::ThemeColor;
use gpui_kit::component::{Disableable as _, ElementExt as _};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::*;

use super::App;
use super::side_panel::SidePanel;
use crate::chat::ChatTab;
use crate::config;
use crate::platform::window::{
    HEADER_HEIGHT, TRAFFIC_LIGHTS_WIDTH, caption_width, main_header_height, window_drag_area,
};
use crate::ui::style::{self, EDGE, toolbar_button};

/// The top strip and the tabs: pointer state and measurements.
pub(super) struct TitlebarState {
    /// Set on a title-bar press until the pointer moves: dragging the tab bar
    /// background moves the window.
    pub(super) should_move: bool,
    /// Left/right tab bar resize drag: (pointer x at press, width at press).
    pub(super) side_tab_drag: Option<(f32, f32)>,
    /// Height of the area at the top of the window that moves it. Wrapped
    /// tabs belong to it, so it is measured then.
    pub(super) height: Rc<std::cell::Cell<f32>>,
    /// The strip height the macOS traffic lights are placed for.
    pub(super) lights_height: f32,
    /// The tab whose close button is showing on hover.
    pub(super) hovered_tab: Option<usize>,
    /// The pointer is outside the window. GPUI keeps its last position, so the
    /// tab or message it left the window from still counts as hovered.
    pub(super) pointer_outside: bool,
    /// Scroll position of the compact tab bar.
    pub(super) tab_scroll: gpui_kit::ScrollHandle,
    /// Scroll position of the vertical tab strip (when the tabs are on a side).
    pub(super) side_tab_scroll: gpui_kit::ScrollHandle,
    /// Set while a dragged tab near an end of the strip scrolls it: the time of
    /// the last step.
    edge_scroll: Option<Instant>,
    /// Open time and channel of the last second-click on a tab; a click
    /// within 400 ms of it counts as a double click (opens the streamer in
    /// the browser).
    pub(super) last_tab_click: Option<(Instant, String)>,
}

impl TitlebarState {
    pub(super) fn new() -> Self {
        Self {
            should_move: false,
            side_tab_drag: None,
            height: Rc::new(std::cell::Cell::new(main_header_height())),
            lights_height: main_header_height(),
            hovered_tab: None,
            pointer_outside: false,
            tab_scroll: gpui_kit::ScrollHandle::new(),
            side_tab_scroll: gpui_kit::ScrollHandle::new(),
            edge_scroll: None,
            last_tab_click: None,
        }
    }

    /// The tab that shows its close button.
    fn shown_hovered_tab(&self) -> Option<usize> {
        self.hovered_tab.filter(|_| !self.pointer_outside)
    }
}

/// Distance of the popups in the chat's top right corner from the right edge of
/// the window: the sidebar may be there.
pub(super) fn popup_right() -> Pixels {
    let settings = config::settings();
    let sidebar = if settings.tab_bar_position == "right" {
        settings.side_tab_width
    } else {
        0.0
    };
    px(sidebar + EDGE)
}

/// The same distance from the left edge.
pub(super) fn popup_left() -> Pixels {
    let settings = config::settings();
    let sidebar = if settings.tab_bar_position == "left" {
        settings.side_tab_width
    } else {
        0.0
    };
    px(sidebar + EDGE)
}

/// The payload carried while a tab is dragged along the strip: the dragged
/// tab's entity id (and its label, for the drag preview).
#[derive(Clone)]
struct DraggedTab {
    id: EntityId,
    label: SharedString,
}

impl DraggedTab {
    fn preview(
        &self,
        _offset: Point<Pixels>,
        _window: &mut Window,
        cx: &mut gpui_kit::App,
    ) -> Entity<TabDragPreview> {
        let label = self.label.clone();
        cx.new(|_| TabDragPreview { label })
    }
}

/// How a tab looks while another one is dragged over it.
fn drop_target_style(
    style: StyleRefinement,
    _drag: &DraggedTab,
    _window: &mut Window,
    cx: &mut gpui_kit::App,
) -> StyleRefinement {
    style.bg(cx.theme().secondary_hover)
}

/// What every tab strip shows for a channel tab.
struct TabInfo {
    login: String,
    /// It has unread mentions, and is not the tab being read.
    mentioned: bool,
    live: bool,
    drag: DraggedTab,
}

impl TabInfo {
    fn new(tab: &Entity<ChatTab>, active: bool, cx: &gpui_kit::App) -> Self {
        let t = tab.read(cx);
        Self {
            login: t.login.clone(),
            mentioned: t.unread_mentions && !active,
            live: t.is_live(),
            drag: DraggedTab {
                id: tab.entity_id(),
                label: t.login.clone().into(),
            },
        }
    }
}

/// The button closing tab `i`.
fn close_tab_button(i: usize, cx: &mut Context<App>) -> Button {
    style::close_button(("close-tab", i), cx)
        .tooltip("Close tab")
        .on_click(cx.listener(move |this, _, window, cx| {
            // Don't select the tab as well.
            cx.stop_propagation();
            this.close_tab(i, cx);
            this.focus_message_input(window, cx);
        }))
}

/// The preview that follows the cursor while a tab is dragged.
struct TabDragPreview {
    label: SharedString,
}

impl Render for TabDragPreview {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .items_center()
            .h(px(26.0))
            .px_3()
            .rounded_full()
            .text_sm()
            .bg(cx.theme().secondary_hover)
            .text_color(cx.theme().tab_active_foreground)
            .opacity(0.8)
            .child(self.label.clone())
    }
}

impl App {
    /// Moves the dragged tab to index `to` of the strip.
    fn drop_tab(&mut self, drag: &DraggedTab, to: usize, cx: &mut Context<Self>) {
        if let Some(from) = self.tabs.iter().position(|t| t.entity_id() == drag.id) {
            self.move_tab(from, to, cx);
        }
    }

    /// Keeps the macOS traffic lights centred in the top strip, whose height
    /// depends on where the tabs are.
    pub(super) fn place_traffic_lights(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let height = main_header_height();
        if self.titlebar.lights_height == height {
            return;
        }
        self.titlebar.lights_height = height;
        #[cfg(target_os = "macos")]
        window.defer(cx, move |window, _| {
            window.set_traffic_light_position(crate::platform::window::traffic_light_position(
                height,
            ));
        });
        #[cfg(not(target_os = "macos"))]
        let _ = (window, cx);
    }

    /// The mouse was released: ends moving the window and resizing the side bar.
    pub(super) fn end_titlebar_drag(&mut self, cx: &mut Context<Self>) {
        self.titlebar.should_move = false;
        if self.titlebar.side_tab_drag.take().is_some() {
            // Persist the new width when the drag ends.
            config::save_settings();
            self.changed(cx);
        }
    }

    /// The mouse moved anywhere over the window: moves the window or resizes
    /// the side bar when either is being dragged.
    pub(super) fn drag_titlebar(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((start_x, start_width)) = self.titlebar.side_tab_drag {
            // Drag the side tab bar's inner edge: the bar grows
            // when the pointer moves away from it (left bar:
            // rightwards; right bar: leftwards).
            if event.pressed_button == Some(MouseButton::Left) {
                let dx = f32::from(event.position.x) - start_x;
                let delta = if config::settings().tab_bar_position == "left" {
                    dx
                } else {
                    -dx
                };
                let width = (start_width + delta).clamp(120.0, 480.0);
                let mut settings = (*config::settings()).clone();
                if (settings.side_tab_width - width).abs() > 0.5 {
                    settings.side_tab_width = width;
                    config::set_settings(settings);
                    self.changed(cx);
                }
            }
            return;
        }
        if event.pressed_button != Some(MouseButton::Left) {
            self.titlebar.should_move = false;
            return;
        }
        if cfg!(target_os = "windows") {
            return;
        }
        if self.titlebar.should_move {
            self.titlebar.should_move = false;
            cx.stop_active_drag(window);
            window.start_window_move();
        }
    }

    /// The pointer left the window or came back to it.
    pub(super) fn set_pointer_outside(&mut self, outside: bool, cx: &mut Context<Self>) {
        if self.titlebar.pointer_outside != outside {
            self.titlebar.pointer_outside = outside;
            self.changed(cx);
        }
    }

    /// Tracks which tab the pointer is over (only that one shows its close
    /// button).
    fn hover_tab(&mut self, i: usize, hovered: bool, cx: &mut Context<Self>) {
        if hovered == (self.titlebar.hovered_tab == Some(i)) {
            return;
        }
        self.titlebar.hovered_tab = hovered.then_some(i);
        self.changed(cx);
    }

    /// What the tabs in the strip, the wrapped ones and the ones in the
    /// sidebar have in common: selecting, closing and reordering.
    fn tab_behaviour(
        &self,
        el: Stateful<Div>,
        i: usize,
        drag: DraggedTab,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        // The press must not reach the strip, which would move the window.
        el.on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .on_click(cx.listener(move |this, _, window, cx| {
                // Double clicking a tab selects it and opens its Twitch page;
                // it does not zoom the window.
                window.prevent_default();
                this.click_tab(i, window, cx);
            }))
            .on_hover(cx.listener(move |this, hovered, _, cx| this.hover_tab(i, *hovered, cx)))
            // Drag a tab along the others to reorder them: dropping it on this
            // one moves it to this one's place.
            .on_drag(drag, DraggedTab::preview)
            .drag_over::<DraggedTab>(drop_target_style)
            .on_drop(cx.listener(move |this, drag: &DraggedTab, _, cx| this.drop_tab(drag, i, cx)))
    }

    /// Dropping a dragged tab on the empty space after the tabs moves it to
    /// the end.
    fn drop_at_end(el: Stateful<Div>, cx: &mut Context<Self>) -> Stateful<Div> {
        el.on_drop(cx.listener(|this, drag: &DraggedTab, _, cx| {
            let last = this.tabs.len().saturating_sub(1);
            this.drop_tab(drag, last, cx)
        }))
    }

    /// Makes a scrolling tab strip scroll while a tab is dragged near one of
    /// its ends.
    fn scroll_at_edges(el: Stateful<Div>, axis: Axis, cx: &mut Context<Self>) -> Stateful<Div> {
        el.on_drag_move(
            cx.listener(move |this, _: &DragMoveEvent<DraggedTab>, window, cx| {
                // Already scrolling: the steps follow the pointer themselves.
                if this.titlebar.edge_scroll.is_none()
                    && this
                        .edge_scroll_target(axis, Duration::ZERO, window)
                        .is_some()
                {
                    this.titlebar.edge_scroll = Some(Instant::now());
                    cx.on_next_frame(window, move |this, window, cx| {
                        this.step_edge_scroll(axis, window, cx)
                    });
                }
            }),
        )
    }

    /// Scrolls the tab strip by one frame, and goes on until the drag ends, the
    /// pointer leaves the strip's end or there is nothing more to scroll. The
    /// pointer may stay still meanwhile, so mouse moves can't drive this.
    fn step_edge_scroll(&mut self, axis: Axis, window: &mut Window, cx: &mut Context<Self>) {
        // Frames stop while the window is hidden; don't jump after that.
        const LONGEST_STEP: Duration = Duration::from_millis(50);
        let Some(last) = self.titlebar.edge_scroll.take() else {
            return;
        };
        if !cx.has_active_drag() {
            return;
        }
        let now = Instant::now();
        let elapsed = now.duration_since(last).min(LONGEST_STEP);
        let Some(offset) = self.edge_scroll_target(axis, elapsed, window) else {
            return;
        };
        self.tab_scroll_handle(axis).set_offset(offset);
        self.titlebar.edge_scroll = Some(now);
        self.changed(cx);
        cx.on_next_frame(window, move |this, window, cx| {
            this.step_edge_scroll(axis, window, cx)
        });
    }

    /// The offset of the tab strip after scrolling for `elapsed` towards the
    /// end the pointer is near. `None` if it is near neither, or the strip is
    /// already scrolled all the way there.
    fn edge_scroll_target(
        &self,
        axis: Axis,
        elapsed: Duration,
        window: &Window,
    ) -> Option<Point<Pixels>> {
        /// How far beside the strip the pointer may be.
        const BESIDE: Pixels = px(40.0);
        let scroll = self.tab_scroll_handle(axis);
        let strip = scroll.bounds();
        let pointer = window.mouse_position();
        let across = axis.invert();
        let beside = pointer.along(across);
        if beside < strip.origin.along(across) - BESIDE
            || beside > strip.bottom_right().along(across) + BESIDE
        {
            return None;
        }
        let speed = edge_scroll_speed(
            f32::from(pointer.along(axis) - strip.origin.along(axis)),
            f32::from(strip.size.along(axis)),
        );
        let offset = scroll.offset();
        let from = offset.along(axis);
        let end = if speed < 0.0 {
            px(0.0)
        } else {
            -scroll.max_offset().along(axis)
        };
        // `keep_in_view` may hold the strip a rounding error away from the end.
        if speed == 0.0 || (from - end).abs() < px(0.1) {
            return None;
        }
        let to = (from - px(speed * elapsed.as_secs_f32()))
            .clamp(-scroll.max_offset().along(axis), px(0.0));
        Some(offset.apply_along(axis, |_| to))
    }

    /// The scroll position of the tab strip that runs along `axis`.
    fn tab_scroll_handle(&self, axis: Axis) -> &ScrollHandle {
        match axis {
            Axis::Horizontal => &self.titlebar.tab_scroll,
            Axis::Vertical => &self.titlebar.side_tab_scroll,
        }
    }

    /// A tab at the top of the window. The close button lies over its right
    /// end, so that the tabs don't shift when it shows.
    fn render_top_tab(&self, i: usize, wrapped: bool, cx: &mut Context<Self>) -> Stateful<Div> {
        let colors = cx.theme().colors;
        let selected = i == self.active;
        let TabInfo {
            login,
            mentioned,
            live,
            drag,
        } = TabInfo::new(&self.tabs[i], selected, cx);
        let height = if wrapped { 26.0 } else { 24.0 };
        let el = h_flex()
            .id(("tab", i))
            .relative()
            .flex_shrink_0()
            .items_center()
            .gap(px(6.0))
            .h(px(height))
            .px(px(12.0))
            .rounded_full()
            .text_sm()
            .whitespace_nowrap()
            .map(|el| {
                if selected {
                    el.bg(colors.tab_active)
                        .text_color(colors.tab_active_foreground)
                } else {
                    el.when(wrapped, |el| el.bg(style::card_bg(&colors)))
                        .text_color(colors.muted_foreground)
                        .hover(|el| el.text_color(colors.tab_active_foreground))
                }
            })
            .child(tab_name(login, mentioned, colors))
            .when(live, |el| el.child(live_dot(colors)))
            .when(self.titlebar.shown_hovered_tab() == Some(i), |el| {
                el.child(
                    div()
                        .absolute()
                        .right(px(3.0))
                        .top(px((height - 18.0) / 2.0))
                        .child(close_tab_button(i, cx)),
                )
            });
        self.tab_behaviour(el, i, drag, cx)
    }

    /// The top strip when the tabs are at the top: the tabs in one scrolling
    /// row, or wrapped below the strip.
    pub(super) fn render_titlebar(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = cx.theme().colors;
        let wrapped = config::settings().tab_bar_position == "top_wrapped";
        let tabs: Vec<_> = (0..self.tabs.len())
            .map(|i| self.render_top_tab(i, wrapped, cx))
            .collect();
        let header = h_flex()
            .w_full()
            .h(px(main_header_height()))
            .flex_shrink_0()
            .items_center()
            .gap(px(10.0))
            // Room for the caption buttons, which the window draws over the
            // strip (see `App::render`).
            .pr(px(EDGE + caption_width(window)));
        let height = self.titlebar.height.clone();
        let bar = v_flex()
            .id("titlebar")
            .w_full()
            // Wrapped tabs must not be squeezed by the chat below them.
            .flex_shrink_0()
            // It blends into the chat unless it was given a colour.
            .when(config::settings().theme.tab_bar.is_some(), |el| {
                el.bg(colors.tab_bar)
            })
            .on_prepaint(move |bounds, _, _| height.set(f32::from(bounds.size.height)));
        if wrapped {
            return bar
                .child(
                    header
                        // The empty part of the strip moves the window.
                        .child(window_drag_area().flex_1().h_full())
                        .child(self.render_toolbar(cx)),
                )
                .when(!tabs.is_empty(), |el| {
                    el.child(
                        h_flex()
                            .w_full()
                            .flex_wrap()
                            .gap(px(4.0))
                            .px(px(EDGE))
                            .pb(px(6.0))
                            .children(tabs),
                    )
                })
                .into_any_element();
        }
        keep_in_view(&self.titlebar.tab_scroll, self.active);
        let tail = window_drag_area()
            .id("tab-strip-tail")
            .self_stretch()
            .flex_grow_1()
            // Windows can only move the window by a drag area, so one has to
            // stay when the tabs overflow. Elsewhere the strip's edges do it,
            // and the tabs end where the strip does.
            .when(cfg!(target_os = "windows"), |el| el.min_w_16());
        bar.child(
            header
                .pl(px(if cfg!(target_os = "macos") {
                    TRAFFIC_LIGHTS_WIDTH
                } else {
                    EDGE
                }))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .p(px(3.0))
                        .rounded_full()
                        .bg(style::card_bg(&colors))
                        .child(
                            // The tabs come first: `select_tab` scrolls to the
                            // child at the tab's index.
                            Self::scroll_at_edges(
                                h_flex()
                                    .id("channel-tabs")
                                    .w_full()
                                    .h(px(24.0))
                                    .overflow_x_scroll()
                                    .track_scroll(&self.titlebar.tab_scroll),
                                Axis::Horizontal,
                                cx,
                            )
                            .children(tabs)
                            .child(Self::drop_at_end(tail, cx)),
                        ),
                )
                .child(self.render_toolbar(cx)),
        )
        .into_any_element()
    }

    /// The top strip of the chat when the tabs are in a sidebar: the channel's
    /// name and the toolbar.
    pub(super) fn render_header(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let settings = config::settings();
        let left = settings.tab_bar_position == "left";
        // The caption buttons are above a sidebar on the right, but may be
        // wider than it.
        let caption = if left {
            caption_width(window)
        } else {
            (caption_width(window) - settings.side_tab_width).max(0.0)
        };
        let lights = !left && cfg!(target_os = "macos");
        let channel = self.tabs.get(self.active).map(|tab| {
            let tab = tab.read(cx);
            (tab.login.clone(), tab.is_live())
        });
        self.titlebar.height.set(HEADER_HEIGHT);
        h_flex()
            .id("titlebar")
            .w_full()
            .h(px(HEADER_HEIGHT))
            .flex_shrink_0()
            .items_center()
            .gap(px(10.0))
            .pl(px(if lights { TRAFFIC_LIGHTS_WIDTH } else { 20.0 }))
            .pr(px(EDGE + caption))
            .child(
                window_drag_area()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .items_center()
                    .gap_2()
                    .when_some(channel, |el, (login, live)| {
                        el.child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(16.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(login),
                        )
                        .when(live, |el| el.child(live_dot(cx.theme().colors)))
                    }),
            )
            .child(self.render_toolbar(cx))
            .into_any_element()
    }

    /// The sidebar with the channel tabs. It reaches the top of the window.
    pub(super) fn render_side_tabs(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = cx.theme().colors;
        let left = config::settings().tab_bar_position == "left";
        let width = config::settings().side_tab_width;
        let mut rows: Vec<Stateful<Div>> = Vec::new();
        for (i, tab) in self.tabs.iter().enumerate() {
            let selected = i == self.active;
            let TabInfo {
                login,
                mentioned,
                live,
                drag,
            } = TabInfo::new(tab, selected, cx);
            let row = h_flex()
                .id(("tab", i))
                .w_full()
                .h(px(30.0))
                .flex_shrink_0()
                .items_center()
                .gap_2()
                .px(px(10.0))
                .rounded(px(8.0))
                .text_sm()
                .map(|el| {
                    if selected {
                        // The theme's own colour is for the tabs at the top.
                        let chosen = config::settings().theme.tab_active.is_some();
                        el.bg(if chosen {
                            colors.tab_active
                        } else {
                            style::selected_bg(&colors)
                        })
                        .text_color(colors.tab_active_foreground)
                        .font_weight(FontWeight::SEMIBOLD)
                    } else {
                        el.text_color(colors.muted_foreground).hover(|el| {
                            el.bg(colors.secondary.opacity(0.3))
                                .text_color(colors.tab_active_foreground)
                        })
                    }
                })
                .child(
                    tab_name(login, mentioned, colors)
                        .flex_1()
                        .min_w_0()
                        .truncate(),
                )
                .map(|el| {
                    // The close button takes the place of the live dot.
                    if self.titlebar.shown_hovered_tab() == Some(i) {
                        el.child(close_tab_button(i, cx))
                    } else {
                        el.when(live, |el| el.child(live_dot(colors)))
                    }
                });
            rows.push(self.tab_behaviour(row, i, drag, cx));
        }
        // Drop zone under the last tab: drag a tab there to move it to the end.
        let tail = div()
            .id("side-tab-tail")
            .w_full()
            .min_h(px(24.0))
            .flex_grow_1();
        // The tabs come first: `select_tab` scrolls to the child at the tab's
        // index.
        let scroll_area = v_flex()
            .id("side-tabs-scroll")
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .track_scroll(&self.titlebar.side_tab_scroll)
            .gap(px(2.0))
            .px(px(10.0))
            .pb(px(10.0))
            .children(rows)
            .child(Self::drop_at_end(tail, cx));
        let scroll_area = Self::scroll_at_edges(scroll_area, Axis::Vertical, cx);
        // The traffic lights or the caption buttons are above the tabs, if
        // they are on the sidebar's side of the window.
        let caption = if left { 0.0 } else { caption_width(window) };
        let top = if caption > 0.0 || (left && cfg!(target_os = "macos")) {
            HEADER_HEIGHT
        } else {
            EDGE
        };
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
            .border_color(style::line(&colors))
            .child(
                h_flex()
                    .w_full()
                    .h(px(top))
                    .flex_shrink_0()
                    // It stops short of the caption buttons: a drag area under
                    // them would win Windows's caption hit-test.
                    .pr(px(caption))
                    .child(window_drag_area().flex_1().h_full()),
            )
            .child(scroll_area)
            .child(handle)
            .into_any_element()
    }

    /// The window's buttons: the account menu, the followed channels, the
    /// mentions, the pin, the settings and adding a channel.
    fn render_toolbar(&mut self, cx: &mut Context<Self>) -> AnyElement {
        use gpui_kit::assets::IconName;
        let colors = cx.theme().colors;
        let pinned = self.window.always_on_top;
        let signed_in = self.config.tokens.is_some();
        // The same background as the strip of tabs beside it.
        style::capsule(&colors)
            .bg(style::card_bg(&colors))
            .child(self.render_account_menu(cx))
            .child(
                toolbar_button("follows", IconName::Heart, cx)
                    .disabled(!signed_in)
                    .tooltip(if signed_in {
                        "Followed channels"
                    } else {
                        "Sign in to see followed channels"
                    })
                    .on_click(cx.listener(|this, event, window, cx| {
                        this.click_side_panel_button(SidePanel::Follows, event, window, cx);
                    })),
            )
            .child(
                toolbar_button("mentions-archive", IconName::Archive, cx)
                    .disabled(!signed_in)
                    .tooltip(if signed_in {
                        "Recent mentions"
                    } else {
                        "Sign in to see recent mentions"
                    })
                    .on_click(cx.listener(|this, event, window, cx| {
                        this.click_side_panel_button(SidePanel::Mentions, event, window, cx);
                    })),
            )
            .child(
                toolbar_button(
                    "always-on-top",
                    if pinned {
                        IconName::Pin
                    } else {
                        IconName::PinOff
                    },
                    cx,
                )
                .when(pinned, |el| el.text_color(colors.primary))
                .tooltip(if pinned {
                    "Unpin window"
                } else {
                    "Pin window on top"
                })
                .on_click(cx.listener(|this, _, window, cx| {
                    this.toggle_always_on_top(window, cx);
                })),
            )
            .child(
                toolbar_button("open-settings", IconName::Cog, cx)
                    .tooltip("Settings")
                    .on_click(cx.listener(|_, _, _window, cx| {
                        crate::settings::open(cx);
                    })),
            )
            .child(
                toolbar_button("new-channel", IconName::Plus, cx)
                    .tooltip("Add channel")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_new_channel_dialog(window, cx);
                    })),
            )
            .into_any_element()
    }
}

/// Keeps the tab at `idx` whole when the strip's layout is about to change:
/// a live dot appearing on another tab, for one, pushes it out of the strip.
/// A tab the user has scrolled away from stays where it is.
fn keep_in_view(scroll: &ScrollHandle, idx: usize) {
    if in_view(scroll, idx, Axis::Horizontal) {
        scroll.scroll_to_item(idx);
    }
}

/// Whether the tab at `idx` was whole in the last frame of a strip along
/// `axis`.
pub(super) fn in_view(scroll: &ScrollHandle, idx: usize, axis: Axis) -> bool {
    // GPUI rounds the scroll range to hundredths of a pixel.
    const TOLERANCE: Pixels = px(0.02);
    // Both are from the last frame; the offset includes scrolling since then.
    let strip = scroll.bounds();
    let Some(tab) = scroll.bounds_for_item(idx) else {
        return false;
    };
    let start = tab.origin.along(axis) + scroll.offset().along(axis);
    let strip_start = strip.origin.along(axis);
    start >= strip_start - TOLERANCE
        && start + tab.size.along(axis) <= strip_start + strip.size.along(axis) + TOLERANCE
}

/// How fast a tab strip `length` long scrolls, in pixels per second, with a
/// dragged tab at `position` along it: negative towards its start, positive
/// towards its end, zero away from both. The closer to the end, the faster;
/// past it, it scrolls at full speed.
fn edge_scroll_speed(position: f32, length: f32) -> f32 {
    const ZONE: f32 = 48.0;
    const SLOWEST: f32 = 120.0;
    const FASTEST: f32 = 900.0;
    // A short strip keeps a part in the middle that doesn't scroll.
    let zone = ZONE.min(length / 3.0);
    if zone <= 0.0 {
        return 0.0;
    }
    let speed = |distance: f32| {
        let depth = (1.0 - distance / zone).clamp(0.0, 1.0);
        SLOWEST + (FASTEST - SLOWEST) * depth
    };
    if position < zone {
        -speed(position)
    } else if position > length - zone {
        speed(length - position)
    } else {
        0.0
    }
}

/// A tab's name. It has the mention colour while the tab has unread mentions.
fn tab_name(login: String, mentioned: bool, colors: ThemeColor) -> Div {
    div()
        .when(mentioned, |el| {
            el.text_color(crate::ui::theme::tab_mention_color(colors))
        })
        .child(login)
}

/// The dot next to the name of a channel that is live.
pub(super) fn live_dot(colors: ThemeColor) -> Div {
    div()
        .size(px(7.0))
        .flex_shrink_0()
        .rounded_full()
        .bg(colors.red)
}

#[cfg(test)]
mod tests {
    use super::edge_scroll_speed;

    #[test]
    fn strip_scrolls_only_near_its_ends() {
        assert_eq!(edge_scroll_speed(200.0, 400.0), 0.0);
        assert!(edge_scroll_speed(20.0, 400.0) < 0.0);
        assert!(edge_scroll_speed(380.0, 400.0) > 0.0);
        // Not drawn yet.
        assert_eq!(edge_scroll_speed(0.0, 0.0), 0.0);
        // The zones of a short strip don't meet.
        assert_eq!(edge_scroll_speed(30.0, 60.0), 0.0);
    }

    #[test]
    fn strip_scrolls_faster_closer_to_its_end() {
        assert!(edge_scroll_speed(390.0, 400.0) > edge_scroll_speed(370.0, 400.0));
        // Past the end it doesn't get any faster.
        assert_eq!(
            edge_scroll_speed(500.0, 400.0),
            edge_scroll_speed(400.0, 400.0)
        );
        assert_eq!(
            edge_scroll_speed(-100.0, 400.0),
            -edge_scroll_speed(400.0, 400.0)
        );
    }
}
