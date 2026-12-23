//! The emote panel: a popover opened from the face icon in the message box
//! listing the channel's emotes, the user's own/global emotes, and emoji,
//! with a name search that filters the selected tab.

use gpui_kit::component::Sizable as _;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::theme::ThemeColor;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// Called with the tab clicked in the panel.
pub type OnTabFn = std::rc::Rc<dyn Fn(EmoteTab, &mut Window, &mut App)>;
/// Called with the text to insert (emote name or emoji glyph) when an item is
/// clicked.
pub type OnPickFn = std::rc::Rc<dyn Fn(&str, &mut Window, &mut App)>;
/// Called when the panel is dismissed (click outside).
pub type OnCloseFn = std::rc::Rc<dyn Fn(&mut Window, &mut App)>;
/// Called when the item grid scrolls (so the view re-renders the newly
/// visible cells and loads their images).
pub type OnScrollFn = std::rc::Rc<dyn Fn(&mut Window, &mut App)>;

/// The panel's tabs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EmoteTab {
    /// The current channel's 7TV / FFZ / BTTV emotes.
    #[default]
    Channel,
    /// The sub emotes of the channels the user is subscribed to, grouped by
    /// channel.
    Mine,
    /// The global emotes: Twitch, 7TV, FFZ, BTTV.
    Global,
    /// Emoji.
    Emoji,
}

impl EmoteTab {
    pub const ALL: [EmoteTab; 4] = [
        EmoteTab::Channel,
        EmoteTab::Mine,
        EmoteTab::Global,
        EmoteTab::Emoji,
    ];

    pub fn label(self) -> &'static str {
        match self {
            EmoteTab::Channel => "Channel",
            EmoteTab::Mine => "My emotes",
            EmoteTab::Global => "Global",
            EmoteTab::Emoji => "Emoji",
        }
    }
}

/// One entry shown in the panel's grid.
#[derive(Debug, Clone)]
pub struct PanelItem {
    /// Display name (the emote name, or the emoji glyph).
    pub name: String,
    /// Image URL for emotes; `None` for emoji (drawn as text).
    pub image: Option<String>,
    /// Text inserted into the message box when picked.
    pub text: String,
    /// Extra lowercase search words (emoji keywords; empty for emotes, whose
    /// name is searched).
    pub search: String,
    /// The heading of the group this item is listed under: the emote source
    /// (7TV, FrankerFaceZ, BetterTTV, Twitch) or the name of the channel
    /// whose sub emotes they are; empty for emoji (no heading).
    pub section: String,
    /// The hover tooltip: the emote's name and source, or an emoji's
    /// shortcode and category.
    pub tooltip: Option<crate::ui::emote_tip::EmoteTip>,
}

impl PanelItem {
    /// Whether the item matches a lowercase search query (its name or search
    /// words contain it).
    pub fn matches(&self, query_lower: &str) -> bool {
        query_lower.is_empty()
            || self.name.to_lowercase().contains(query_lower)
            || self.search.contains(query_lower)
    }
}

/// A 32×32 emote image drawn by the panel itself instead of `gpui::img`: the
/// `img` element only advances animation frames when it has a stable element
/// id and the view repaints per frame, and here every emote is painted with
/// the same `animation_frame` timing the chat lines use, driving the next
/// frame through `schedule_animation_notify` (the popup lives in the uncached
/// root view, which re-renders on that notification).
struct PanelImage {
    resource: gpui_kit::Resource,
}

struct PanelImagePrepaint {
    data: Option<std::sync::Arc<RenderImage>>,
    frame: usize,
    until: Option<std::time::Duration>,
}

impl Element for PanelImage {
    type RequestLayoutState = ();
    type PrepaintState = PanelImagePrepaint;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let style = Style {
            size: size(px(32.0).into(), px(32.0).into()),
            ..Default::default()
        };
        (window.request_layout(style, None, cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let data = match crate::images::cache::in_panel(|| {
            crate::images::cache::use_padded(&self.resource, window, cx)
        }) {
            Some(data) => data,
            None => {
                return PanelImagePrepaint {
                    data: None,
                    frame: 0,
                    until: None,
                };
            }
        };
        // Off-screen items (clipped by the panel's scroll area) neither
        // animate nor keep the animation clock ticking: a full grid renders
        // every item, and scheduling a redraw for a hidden one would repaint
        // the whole panel for nothing.
        let on_screen = _bounds.intersects(&window.content_mask().bounds);
        let animate = on_screen
            && crate::config::animate_emotes(window.is_window_active())
            && !cx.reduce_motion();
        let (frame, until) = if data.frame_count() <= 1 || !animate {
            (0, None)
        } else {
            let now = std::time::Instant::now();
            let elapsed = now.duration_since(crate::ui::chatline::animation_epoch());
            crate::ui::chatline::animation_frame(&data, elapsed)
        };
        PanelImagePrepaint {
            data: Some(data),
            frame,
            until,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(data) = prepaint.data.clone() else {
            return;
        };
        let image_bounds = crate::images::cache::padded_bounds(bounds, data.size(prepaint.frame));
        let _ = window.paint_image(
            image_bounds,
            image_bounds,
            gpui_kit::Corners::default(),
            data,
            prepaint.frame,
            false,
        );
        if let Some(until) = prepaint.until {
            crate::ui::chatline::schedule_animation_notify(
                std::time::Instant::now() + until,
                window.current_view(),
                cx,
            );
        }
    }
}

/// Called with the skin tone clicked in the emoji tab (0 = none, 1..=5).
pub type OnToneFn = std::rc::Rc<dyn Fn(u8, &mut Window, &mut App)>;

/// Height of the panel's scroll viewport, in pixels.
const SCROLL_HEIGHT: f32 = 280.0;
/// Height of the emoji tab's scroll viewport: it has the skin-tone row above
/// the grid (under the search field), so the viewport is shortened by the row
/// height plus the panel's `gap_1` (4px) and the row's `pt_1` (4px) to keep
/// the panel the same total height as the other tabs.
const EMOJI_SCROLL_HEIGHT: f32 = SCROLL_HEIGHT - 26.0 - 8.0;
/// Panel width (the popover is `w(px(340.0))`).
const PANEL_WIDTH: f32 = 340.0;
/// Space between the panel edge and the scroll viewport (`p_2` = 8px), and
/// the scroll viewport's own padding (`p_1` = 4px).
const PANEL_PAD: f32 = 8.0;
const GRID_PAD: f32 = 4.0;
/// One cell (`w/h(px(40.0))`) and the gap between cells (`gap_1` = 4px).
const CELL: f32 = 40.0;
const CELL_GAP: f32 = 4.0;
/// Height of a section heading row (`text_xs` line).
const HEADING_HEIGHT: f32 = 16.0;

/// A row of the emote grid: either a full-width section heading or `cols`
/// cells (the last row of a section may be partially filled).
enum GridRow<'a> {
    Heading(&'a str),
    Cells(Vec<usize>),
}

impl GridRow<'_> {
    fn height(&self) -> f32 {
        match self {
            GridRow::Heading(_) => HEADING_HEIGHT,
            GridRow::Cells(_) => CELL,
        }
    }
}

/// Number of cells that fit in one row of the scroll viewport.
fn grid_columns(scroll: &ScrollHandle) -> usize {
    // Prefer the measured viewport width; before the first layout, derive it
    // from the fixed panel geometry.
    let measured = scroll.bounds().size.width.as_f32();
    let width = if measured > 0.0 {
        measured
    } else {
        PANEL_WIDTH - 2.0 * PANEL_PAD
    };
    let inner = (width - 2.0 * GRID_PAD).max(CELL);
    let cols = ((inner + CELL_GAP) / (CELL + CELL_GAP)).floor() as usize;
    cols.max(1)
}

/// Splits the filtered `items` into grid rows (headings + cell rows).
fn grid_rows<'a>(items: &'a [&PanelItem], cols: usize) -> Vec<GridRow<'a>> {
    let mut rows = Vec::new();
    let mut last_section: Option<&str> = None;
    let mut row: Vec<usize> = Vec::with_capacity(cols);
    for (ix, item) in items.iter().enumerate() {
        if last_section != Some(item.section.as_str()) {
            if !row.is_empty() {
                rows.push(GridRow::Cells(std::mem::take(&mut row)));
            }
            if !item.section.is_empty() {
                rows.push(GridRow::Heading(item.section.as_str()));
            }
            last_section = Some(item.section.as_str());
        }
        row.push(ix);
        if row.len() == cols {
            rows.push(GridRow::Cells(std::mem::take(&mut row)));
        }
    }
    if !row.is_empty() {
        rows.push(GridRow::Cells(row));
    }
    rows
}

/// The rows to render: the ones intersecting the scroll viewport, plus the
/// vertical space above and below them (so the scrollbar keeps the full
/// extent and the visible rows sit at the right offset).
///
/// Only the cells of these rows are turned into elements and get their image
/// decoded: building a placeholder element for every emote of a large set on
/// every frame (and decoding/animation all of them) is what made the panel
/// laggy and memory-hungry.
struct VisibleRows {
    /// Pixel height of the spacer above the first rendered row.
    top_space: f32,
    /// Indices of the rendered rows.
    rows: std::ops::Range<usize>,
    /// Pixel height of the spacer below the last rendered row.
    bottom_space: f32,
}

fn visible_rows(scroll: &ScrollHandle, rows: &[GridRow], fallback_h: f32) -> VisibleRows {
    let viewport = scroll.bounds();
    let laid_out = viewport.size.height > px(0.0);
    let viewport_h = if laid_out {
        viewport.size.height.as_f32()
    } else {
        fallback_h
    };
    // The scrolled distance from the top (GPUI stores the offset as a negative
    // translation).
    let offset = (-scroll.offset().y).max(px(0.0)).as_f32();
    visible_rows_at(rows, offset, viewport_h, laid_out)
}

/// Pure layout math of [`visible_rows`] (an offset in pixels from the top of
/// the grid, a viewport height, and whether the viewport has been measured).
fn visible_rows_at(rows: &[GridRow], offset: f32, viewport_h: f32, laid_out: bool) -> VisibleRows {
    // Rows are stacked with `CELL_GAP` between them; `row_ys[i]` is row `i`'s
    // top in content coordinates.
    let row_ys: Vec<f32> = {
        let mut acc = 0.0;
        rows.iter()
            .map(|r| {
                let y = acc;
                acc += r.height() + CELL_GAP;
                y
            })
            .collect()
    };
    let total_h = row_ys
        .last()
        .map(|y| y + rows[rows.len() - 1].height())
        .unwrap_or(0.0);
    // A stale offset (e.g. after the list was filtered shorter) is clamped so
    // the end of the list is still shown.
    let offset = offset.clamp(0.0, (total_h - viewport_h).max(0.0));
    let last_visible = (offset + viewport_h).min(total_h);
    let mut start = rows.len();
    let mut end = 0usize;
    for (ix, row) in rows.iter().enumerate() {
        let y0 = row_ys[ix];
        let y1 = y0 + row.height();
        if laid_out {
            // A gap of slack on each side so a partially visible row renders.
            if y1 + CELL_GAP < offset - CELL_GAP || y0 - CELL_GAP > last_visible + CELL_GAP {
                continue;
            }
        } else if y0 > last_visible {
            // Before the first layout only the first page (top of the grid)
            // is rendered.
            continue;
        }
        start = start.min(ix);
        end = end.max(ix + 1);
    }
    if start >= end {
        return VisibleRows {
            top_space: 0.0,
            rows: 0..0,
            bottom_space: total_h,
        };
    }
    let top_space = row_ys[start];
    let bottom_space = (total_h - row_ys[end - 1] - rows[end - 1].height()).max(0.0);
    VisibleRows {
        top_space,
        rows: start..end,
        bottom_space,
    }
}

/// An emoji entry as a grid item: `name` is the glyph (shown natively and
/// searched by its shortcodes), `image` the selected set's URL (None for the
/// native style), and `text` the glyph inserted when picked.
pub fn emoji_item(
    e: &crate::emotes::emoji::Emoji,
    tone: u8,
    style: crate::emotes::emoji::Style,
) -> PanelItem {
    let glyph = crate::emotes::emoji::resolve_glyph(e, tone);
    PanelItem {
        name: glyph.clone(),
        image: crate::emotes::emoji::variant_image_url(e, tone, style),
        text: glyph,
        search: crate::emotes::emoji::search_text(e).to_lowercase(),
        section: String::new(),
        tooltip: Some(crate::ui::emote_tip::EmoteTip::emoji(e, tone, style)),
    }
}

/// A grid cell's hover area for the shared emote tooltip (the same card,
/// delay and animated preview the chat lines show). The cell's on-screen
/// bounds are the tooltip target; the window mouse listeners are installed in
/// [`Element::paint`] (they can only be registered while painting), and the
/// target is computed in [`Element::prepaint`], where GPUI's bounds already
/// include the scroll container's offset.
struct PanelTooltip {
    id: ElementId,
    tip: crate::ui::emote_tip::EmoteTip,
}

/// Per-cell retained state: the target this cell last reported to the shared
/// hover state, so it only clears its own tooltip.
#[derive(Default)]
struct PanelTooltipState {
    reported: std::rc::Rc<std::cell::RefCell<Option<crate::ui::emote_tip::TipTarget>>>,
}

struct PanelTooltipPrepaint {
    target: crate::ui::emote_tip::TipTarget,
    reported: std::rc::Rc<std::cell::RefCell<Option<crate::ui::emote_tip::TipTarget>>>,
}

impl Element for PanelTooltip {
    type RequestLayoutState = PanelTooltipState;
    type PrepaintState = PanelTooltipPrepaint;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = px(CELL).into();
        style.size.height = px(CELL).into();
        let state = match id {
            Some(id) => {
                let reported =
                    window.with_element_state(id, |state: Option<PanelTooltipState>, _| {
                        let state = state.unwrap_or_default();
                        (state.reported.clone(), state)
                    });
                PanelTooltipState { reported }
            }
            None => PanelTooltipState::default(),
        };
        (window.request_layout(style, None, cx), state)
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        request_layout: &mut Self::RequestLayoutState,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Self::PrepaintState {
        PanelTooltipPrepaint {
            target: crate::ui::emote_tip::TipTarget {
                bounds,
                tip: self.tip.clone(),
            },
            reported: request_layout.reported.clone(),
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        _cx: &mut App,
    ) {
        crate::ui::emote_tip::track_hover(
            std::rc::Rc::new(vec![prepaint.target.clone()]),
            None,
            prepaint.reported.clone(),
            window,
        );
    }
}

/// Renders the emote panel body (tab bar, search field, item grid).
///
/// `items` are the already-filtered entries for the active tab.
#[allow(clippy::too_many_arguments)]
pub fn render_panel(
    tab: EmoteTab,
    query: &str,
    items: &[&PanelItem],
    search_input: &Entity<InputState>,
    scroll: &ScrollHandle,
    colors: &ThemeColor,
    on_tab: &OnTabFn,
    on_pick: &OnPickFn,
    on_close: &OnCloseFn,
    on_tone: Option<&OnToneFn>,
    on_scroll: &OnScrollFn,
    keep_open_bounds: Bounds<Pixels>,
    cx: &mut App,
) -> AnyElement {
    let tabs = h_flex()
        .gap_1()
        .pb_2()
        .children(EmoteTab::ALL.into_iter().map(|t| {
            let selected = t == tab;
            let on_tab = on_tab.clone();
            div()
                .id(("emote-tab", t as usize))
                .px_2()
                .py_1()
                .rounded(px(6.0))
                .cursor_pointer()
                .text_xs()
                .when(selected, |el| {
                    el.bg(colors.secondary).text_color(colors.foreground)
                })
                .when(!selected, |el| {
                    el.text_color(colors.muted_foreground)
                        .hover(|s| s.bg(colors.border))
                })
                .child(t.label())
                .on_click(move |_, window, cx| on_tab(t, window, cx))
        }));

    let tone_row: Option<AnyElement> = if tab == EmoteTab::Emoji {
        let current = crate::config::settings().emoji_tone;
        Some(
            h_flex()
                .gap_1()
                .items_center()
                .pt_1()
                .children((0u8..=5).map(|tone| {
                    let on_tone = on_tone.cloned();
                    // The neutral option (0) shows the base hand (yellow),
                    // the others the same hand in each skin tone.
                    let glyph = crate::emotes::emoji::shortcode("wave")
                        .map(|e| crate::emotes::emoji::resolve_glyph(e, tone))
                        .unwrap_or_default();
                    let selected = tone == current;
                    div()
                        .id(("emoji-tone", tone as usize))
                        .w(px(26.0))
                        .h(px(26.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(6.0))
                        .cursor_pointer()
                        .text_lg()
                        .when(selected, |el| el.bg(colors.secondary))
                        .hover(|s| s.bg(colors.border))
                        .child(glyph)
                        .on_click(move |_, window, cx| {
                            if let Some(on_tone) = &on_tone {
                                on_tone(tone, window, cx);
                            }
                        })
                }))
                .into_any_element(),
        )
    } else {
        None
    };

    let scroll_height = if tab == EmoteTab::Emoji {
        EMOJI_SCROLL_HEIGHT
    } else {
        SCROLL_HEIGHT
    };
    let cols = grid_columns(scroll);
    let rows = grid_rows(items, cols);
    let visible = visible_rows(scroll, &rows, scroll_height);

    // Builds one grid cell (an emote image, or the name until it is loaded,
    // or an emoji glyph).
    let mut cell = |ix: usize| -> AnyElement {
        let item = items[ix];
        let on_pick = on_pick.clone();
        let text = item.text.clone();
        let tooltip = item.tooltip.clone();
        let content: AnyElement = match &item.image {
            Some(url) => {
                let placeholder = |name: String| {
                    div()
                        .w_full()
                        .px_0p5()
                        .text_xs()
                        .text_color(colors.muted_foreground)
                        .truncate()
                        .child(name)
                        .into_any_element()
                };
                let source =
                    crate::images::cache::in_panel(|| crate::images::cache::image_source(url, cx));
                match source {
                    gpui_kit::ImageSource::Resource(resource)
                        if matches!(
                            &resource,
                            gpui_kit::Resource::Path(_) | gpui_kit::Resource::Embedded(_)
                        ) =>
                    {
                        PanelImage { resource }.into_any_element()
                    }
                    _ => placeholder(item.name.clone()),
                }
            }
            None => div().text_xl().child(item.text.clone()).into_any_element(),
        };
        let cell = div()
            .id(("emote-item", ix))
            .w(px(CELL))
            .h(px(CELL))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.0))
            .cursor_pointer()
            .hover(|s| s.bg(colors.border))
            .child(content)
            .on_click(move |_, window, cx| on_pick(&text, window, cx));
        // The tooltip hover area sits over the cell. (The panel is drawn in
        // the App view, not the cached chat body, so the shared emote tooltip
        // — painted by `EmoteOverlay` above the popups — works here like on a
        // chat line.)
        match tooltip {
            Some(tip) => div()
                .relative()
                .w(px(CELL))
                .h(px(CELL))
                .child(cell)
                // Laid over the cell (out of flow), so it adds no layout.
                .child(
                    div()
                        .absolute()
                        .inset_0()
                        .child(
                            PanelTooltip {
                                id: ("emote-tip", ix).into(),
                                tip,
                            }
                            .into_any_element(),
                        )
                        .into_any_element(),
                )
                .into_any_element(),
            None => cell.into_any_element(),
        }
    };

    let body_children: Vec<AnyElement> = if items.is_empty() {
        vec![
            div()
                .py_4()
                .text_xs()
                .text_color(colors.muted_foreground)
                .child(if query.is_empty() {
                    "No emotes available."
                } else {
                    "No matches."
                })
                .into_any_element(),
        ]
    } else {
        // The visible rows as a fixed-column grid; a spacer above and below
        // reserves the height of the rows scrolled out of view (so the
        // scrollbar's extent and the scroll position stay exact).
        let mut grid_children: Vec<AnyElement> = Vec::new();
        for row in &rows[visible.rows.clone()] {
            match row {
                GridRow::Heading(section) => grid_children.push(
                    div()
                        .col_span_full()
                        .w_full()
                        .h(px(HEADING_HEIGHT))
                        .px_1()
                        .text_xs()
                        .text_color(colors.muted_foreground)
                        .child((*section).to_string())
                        .into_any_element(),
                ),
                GridRow::Cells(cells) => {
                    for &ix in cells {
                        grid_children.push(cell(ix));
                    }
                }
            }
        }
        let mut children: Vec<AnyElement> = Vec::with_capacity(3);
        if visible.top_space > 0.0 {
            children.push(
                div()
                    .w_full()
                    .h(px(visible.top_space))
                    .flex_none()
                    .into_any_element(),
            );
        }
        children.push(
            div()
                .w_full()
                .flex_none()
                .grid()
                .grid_cols(cols as u16)
                .content_start()
                .items_start()
                .gap_1()
                .children(grid_children)
                .into_any_element(),
        );
        if visible.bottom_space > 0.0 {
            children.push(
                div()
                    .w_full()
                    .h(px(visible.bottom_space))
                    .flex_none()
                    .into_any_element(),
            );
        }
        children
    };

    let on_close = on_close.clone();
    let on_scroll = on_scroll.clone();
    // The extent needed to map scroll offsets to the visible item band is
    // only known after the panel is laid out: re-render once when it changes
    // (first layout, or a tab/search change), then `on_scroll` takes over as
    // the list scrolls.
    let scroll_extent = scroll.max_offset().y;
    let on_laid_out = on_scroll.clone();
    let laid_out_extent = scroll.clone();
    v_flex()
        .id("emote-panel")
        .occlude()
        .w(px(340.0))
        .gap_1()
        .p_2()
        .bg(colors.popover)
        .text_color(colors.popover_foreground)
        .border_1()
        .border_color(colors.border)
        .rounded(px(8.0))
        .shadow_lg()
        .capture_any_mouse_down(|_, window, _| window.prevent_default())
        .on_mouse_down_out(move |event: &MouseDownEvent, window, cx| {
            // Clicks in the message box itself leave the panel up.
            if keep_open_bounds.contains(&event.position) {
                return;
            }
            on_close(window, cx);
        })
        .child(tabs)
        .child(Input::new(search_input).small().cleanable(true))
        .children(tone_row)
        .child(
            div()
                .on_children_prepainted(move |_, window, cx| {
                    if laid_out_extent.max_offset().y != scroll_extent {
                        on_laid_out(window, cx);
                    }
                })
                .id("emote-panel-scroll")
                .w_full()
                .h(px(scroll_height))
                .overflow_y_scroll()
                .track_scroll(scroll)
                // The painted grid depends on the scroll position (only the
                // items inside the viewport get their image decoded): redraw
                // the panel when the list scrolls so the next band loads.
                .on_scroll(move |_: &gpui_kit::ScrollEvent, window, cx| {
                    on_scroll(window, cx);
                })
                // Only the rows in view are rendered (spacers above/below
                // keep the scroll extent), so a large emote set neither builds
                // thousands of elements per frame nor decodes all of its
                // images at once.
                .flex()
                .flex_col()
                .gap_0()
                .p(px(GRID_PAD))
                .children(body_children),
        )
        .into_any_element()
}

#[cfg(test)]
mod grid_tests {
    use super::{
        CELL_GAP, GridRow, PanelItem, SCROLL_HEIGHT, VisibleRows, grid_rows, visible_rows_at,
    };

    fn item(section: &str) -> PanelItem {
        PanelItem {
            name: "x".into(),
            image: None,
            text: "x".into(),
            search: String::new(),
            section: section.into(),
            tooltip: None,
        }
    }

    fn rows_for(sections: &[(&str, usize)], cols: usize) -> Vec<GridRow<'static>> {
        // Owned items, leaked so the rows can borrow them for `'static`.
        let items: Vec<PanelItem> = sections
            .iter()
            .flat_map(|(s, n)| (0..*n).map(move |_| item(s)))
            .collect();
        let items: &'static [PanelItem] = Box::leak(items.into_boxed_slice());
        let refs: &'static [&'static PanelItem] =
            Box::leak(items.iter().collect::<Vec<_>>().into_boxed_slice());
        grid_rows(refs, cols)
    }

    /// What the rendered children's total height will be for the visible
    /// slice: the spacers plus the rendered rows (and the gaps between the
    /// rendered rows).
    fn rendered_height(rows: &[GridRow], visible: &VisibleRows) -> f32 {
        let slice = &rows[visible.rows.clone()];
        let rows_h: f32 = slice.iter().map(|r| r.height()).sum();
        let gaps = if slice.len() > 1 {
            CELL_GAP * (slice.len() - 1) as f32
        } else {
            0.0
        };
        visible.top_space + rows_h + gaps + visible.bottom_space
    }

    #[test]
    fn grid_rows_split_sections_and_columns() {
        let rows = rows_for(&[("7TV", 10), ("FFZ", 3)], 7);
        // 7TV: heading + 2 cell rows; FFZ: heading + 1 cell row.
        assert_eq!(rows.len(), 5);
        assert!(matches!(rows[0], GridRow::Heading("7TV")));
        assert!(matches!(&rows[1], GridRow::Cells(c) if c.len() == 7));
        assert!(matches!(&rows[2], GridRow::Cells(c) if c.len() == 3));
        assert!(matches!(rows[3], GridRow::Heading("FFZ")));
        assert!(matches!(&rows[4], GridRow::Cells(c) if c.len() == 3));
    }

    #[test]
    fn no_heading_when_section_is_empty() {
        let rows = rows_for(&[("", 9)], 7);
        assert_eq!(rows.len(), 2);
        assert!(matches!(rows[0], GridRow::Cells(_)));
    }

    #[test]
    fn visible_slice_keeps_total_height_exact() {
        let rows = rows_for(&[("7TV", 60), ("FFZ", 40)], 7);
        let total: f32 =
            rows.iter().map(|r| r.height()).sum::<f32>() + CELL_GAP * (rows.len() - 1) as f32;
        for offset in [0.0, 37.0, 200.0, 600.0, 2000.0] {
            for viewport_h in [SCROLL_HEIGHT, 100.0, 1000.0] {
                let v = visible_rows_at(&rows, offset, viewport_h, true);
                assert!(!v.rows.is_empty());
                assert!(
                    (rendered_height(&rows, &v) - total).abs() < 0.01,
                    "offset={offset} viewport={viewport_h}: {:?}",
                    v.rows
                );
            }
        }
    }

    #[test]
    fn only_a_page_of_rows_is_rendered() {
        let rows = rows_for(&[("7TV", 7000)], 7);
        let v = visible_rows_at(&rows, 0.0, SCROLL_HEIGHT, true);
        // 280px viewport with 44px rows: a handful of rows, not ~1000.
        assert!(v.rows.len() <= 10, "rendered {} rows", v.rows.len());
        let v = visible_rows_at(&rows, 5000.0, SCROLL_HEIGHT, true);
        assert!(v.rows.len() <= 10, "rendered {} rows", v.rows.len());
        assert!(v.top_space > 0.0 && v.bottom_space > 0.0);
    }
}
