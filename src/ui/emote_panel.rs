//! The emote panel: a popover opened from the face icon in the message box
//! listing the channel's emotes, the user's own/global emotes, and emoji,
//! with a name search that filters the selected tab.

use gpui_kit::assets::IconName;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::h_flex;
use gpui_kit::component::input::InputState;
use gpui_kit::component::theme::ThemeColor;
use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::chatline::{self, EmoteLayer};
use super::emote_image::{Animate, EmoteImage};
use super::scrolling::Scrolling;
use super::style;

/// Called with the tab clicked in the panel.
pub type OnTabFn = std::rc::Rc<dyn Fn(EmoteTab, &mut Window, &mut App)>;
/// Called with the text to insert (emote name or emoji glyph) when an item is
/// clicked.
pub type OnPickFn = std::rc::Rc<dyn Fn(&str, &mut Window, &mut App)>;
/// Called when the panel is dismissed (click outside).
pub type OnCloseFn = std::rc::Rc<dyn Fn(&mut Window, &mut App)>;
/// The panel's tabs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EmoteTab {
    /// The emotes last sent in the current channel.
    Recent,
    /// The current channel's 7TV / FFZ / BTTV emotes.
    #[default]
    Channel,
    /// The sub emotes of the channels the user is subscribed to, grouped by
    /// channel.
    Mine,
    /// The global emotes: Twitch, 7TV, FFZ, BTTV.
    Global,
    /// The codes of FFZ and BTTV that change the emote next to them.
    Effects,
    /// Emoji.
    Emoji,
}

impl EmoteTab {
    pub const ALL: [EmoteTab; 6] = [
        EmoteTab::Recent,
        EmoteTab::Channel,
        EmoteTab::Mine,
        EmoteTab::Global,
        EmoteTab::Effects,
        EmoteTab::Emoji,
    ];

    pub fn label(self) -> &'static str {
        match self {
            EmoteTab::Recent => "Recent",
            EmoteTab::Channel => "Channel",
            EmoteTab::Mine => "My",
            EmoteTab::Global => "Global",
            EmoteTab::Effects => "Fx",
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
    /// What a search looks in, in lowercase: an emote's name, or an emoji's
    /// keywords.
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
    /// Whether the item matches a lowercase search query: the emoji itself, or
    /// a part of the search words.
    pub fn matches(&self, query_lower: &str) -> bool {
        query_lower.is_empty()
            || self.search.contains(query_lower)
            || self.name.contains(query_lower)
    }
}

/// Called with the skin tone clicked in the emoji tab (0 = none, 1..=5).
pub type OnToneFn = std::rc::Rc<dyn Fn(u8, &mut Window, &mut App)>;

/// Height of the panel's scroll viewport, in pixels.
pub(crate) const SCROLL_HEIGHT: f32 = 280.0;
/// Height of the emoji tab's scroll viewport: it has the skin-tone row above
/// the grid (under the search field), so the viewport is shortened by the row
/// height plus the panel's `gap_2` (8px) to keep the panel the same total
/// height as the other tabs.
const EMOJI_SCROLL_HEIGHT: f32 = SCROLL_HEIGHT - 26.0 - 8.0;
/// Panel width.
const PANEL_WIDTH: f32 = 340.0;
/// Space between the panel edge and the scroll viewport, and
/// the scroll viewport's own padding (`p_1` = 4px).
const PANEL_PAD: f32 = 10.0;
const GRID_PAD: f32 = 4.0;
/// One cell (`w/h(px(40.0))`) and the gap between cells (`gap_1` = 4px).
const CELL: f32 = 40.0;
const CELL_GAP: f32 = 4.0;
/// The box an emote image is fitted into, inside its cell.
const IMAGE: f32 = 32.0;
/// Height of a section heading row (`text_xs` line).
const HEADING_HEIGHT: f32 = 16.0;

/// A row of the emote grid: either a full-width section heading or `cols`
/// cells (the last row of a section may be partially filled).
enum GridRow {
    Heading(SharedString),
    /// Positions in the list of shown items.
    Cells(std::ops::Range<usize>),
}

impl GridRow {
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

/// Splits the shown `items` into grid rows (headings + cell rows).
fn grid_rows<'a>(items: impl Iterator<Item = &'a PanelItem>, cols: usize) -> Vec<GridRow> {
    let mut rows = Vec::new();
    let mut last_section: Option<&str> = None;
    for (ix, item) in items.enumerate() {
        if last_section != Some(item.section.as_str()) {
            if !item.section.is_empty() {
                rows.push(GridRow::Heading(item.section.clone().into()));
            }
            last_section = Some(item.section.as_str());
            rows.push(GridRow::Cells(ix..ix + 1));
            continue;
        }
        match rows.last_mut() {
            Some(GridRow::Cells(cells)) if cells.len() < cols => cells.end = ix + 1,
            _ => rows.push(GridRow::Cells(ix..ix + 1)),
        }
    }
    rows
}

/// The items that match a search, laid out in rows. Kept between frames:
/// going through a large emote set takes a while.
pub struct GridLayout {
    /// The search, in lowercase.
    query: String,
    cols: usize,
    /// The positions of the matching items in the full list.
    matching: Vec<usize>,
    rows: Vec<GridRow>,
}

impl GridLayout {
    /// Brings `layout` up to date with the search and the width of the grid,
    /// and returns whether it changed. The caller clears it when it loads
    /// other `items`.
    pub fn update(
        layout: &mut Option<Self>,
        items: &[PanelItem],
        query: &str,
        scroll: &ScrollHandle,
    ) -> bool {
        Self::update_to(layout, items, query, grid_columns(scroll))
    }

    fn update_to(layout: &mut Option<Self>, items: &[PanelItem], query: &str, cols: usize) -> bool {
        if matches!(layout, Some(l) if l.query == query && l.cols == cols) {
            return false;
        }
        let all = items.iter().enumerate();
        let matching: Vec<usize> = all
            .filter(|(_, item)| item.matches(query))
            .map(|(ix, _)| ix)
            .collect();
        *layout = Some(Self {
            query: query.to_string(),
            cols,
            rows: grid_rows(matching.iter().map(|&ix| &items[ix]), cols),
            matching,
        });
        true
    }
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

/// Height of the grid's scroll viewport in a tab.
fn scroll_height(tab: EmoteTab) -> f32 {
    if tab == EmoteTab::Emoji {
        EMOJI_SCROLL_HEIGHT
    } else {
        SCROLL_HEIGHT
    }
}

/// Renders the emote panel (search field, tab bar, item grid). No tab is marked
/// while `searching`, which looks in all of them.
///
/// `grid` is the view that renders [`render_grid`]. It is not drawn anew for
/// an animation step: a layer above it paints the animated emotes. With
/// `redraw`, what it shows has changed.
#[allow(clippy::too_many_arguments)]
pub fn render_panel(
    tab: EmoteTab,
    searching: bool,
    search_input: &Entity<InputState>,
    grid: AnyView,
    redraw: bool,
    colors: &ThemeColor,
    on_tab: &OnTabFn,
    on_close: &OnCloseFn,
    on_tone: &OnToneFn,
    keep_open_bounds: Bounds<Pixels>,
) -> AnyElement {
    let tone_row = (tab == EmoteTab::Emoji).then(|| render_tone_row(colors, on_tone));
    let on_close = on_close.clone();
    let grid = if redraw {
        grid.into_any_element()
    } else {
        grid.cached(StyleRefinement::default().size_full())
            .into_any_element()
    };
    style::popup(colors)
        .id("emote-panel")
        .w(px(PANEL_WIDTH))
        .gap_2()
        .p(px(PANEL_PAD))
        .capture_any_mouse_down(|_, window, _| window.prevent_default())
        .on_mouse_down_out(move |event: &MouseDownEvent, window, cx| {
            // Clicks in the message box itself leave the panel up.
            if keep_open_bounds.contains(&event.position) {
                return;
            }
            on_close(window, cx);
        })
        .child(style::search_field(search_input, colors))
        .child(render_tabs((!searching).then_some(tab), colors, on_tab))
        .children(tone_row)
        .child(
            div()
                .relative()
                .w_full()
                .h(px(scroll_height(tab)))
                .child(grid)
                // After the grid, whose paint registers the emotes.
                .child(
                    canvas(
                        |_, _, _| {},
                        |_, (), window, cx| {
                            chatline::paint_registered_emotes(EmoteLayer::Panel, window, cx);
                        },
                    )
                    .absolute()
                    .size_0(),
                ),
        )
        .into_any_element()
}

/// Renders the scrolling grid of the items in `layout`, for a view of its own.
#[allow(clippy::too_many_arguments)]
pub fn render_grid(
    tab: EmoteTab,
    items: &[PanelItem],
    layout: &GridLayout,
    scroll: &ScrollHandle,
    scrolling: Scrolling,
    on_pick: &OnPickFn,
    window: &Window,
    cx: &mut App,
) -> AnyElement {
    let colors = &cx.theme().colors.clone();
    let visible = visible_rows(scroll, &layout.rows, scroll_height(tab));
    let children = if layout.matching.is_empty() {
        vec![
            div()
                .py_4()
                .text_xs()
                .text_color(colors.muted_foreground)
                .child(if !layout.query.is_empty() {
                    "No matches."
                } else if tab == EmoteTab::Recent {
                    "Emotes you send here show up in this tab."
                } else {
                    "No emotes available."
                })
                .into_any_element(),
        ]
    } else {
        render_rows(items, layout, visible, scrolling, colors, on_pick, cx)
    };
    // The extent needed to map scroll offsets to the visible item band is
    // only known after the grid is laid out: draw it once more when it changes
    // (first layout, or a tab/search change). Scrolling redraws it by itself.
    let extent = scroll.max_offset().y;
    let laid_out = scroll.clone();
    let view = window.current_view();
    div()
        .on_children_prepainted(move |_, _, cx| {
            if laid_out.max_offset().y != extent {
                cx.defer(move |cx| cx.notify(view));
            }
        })
        .id("emote-panel-scroll")
        .size_full()
        .overflow_y_scroll()
        .track_scroll(scroll)
        // Only the rows in view are rendered (spacers above/below keep the
        // scroll extent), so a large emote set neither builds thousands of
        // elements nor decodes all of its images at once.
        .flex()
        .flex_col()
        .gap_0()
        .p(px(GRID_PAD))
        .children(children)
        .into_any_element()
}

/// The panel's tabs: joined buttons, with the open one filled. Each is as wide
/// as its label and an equal share of the room that is left.
fn render_tabs(tab: Option<EmoteTab>, colors: &ThemeColor, on_tab: &OnTabFn) -> Div {
    style::capsule(colors)
        .w_full()
        .p(px(2.0))
        .children(EmoteTab::ALL.into_iter().map(|t| {
            let on_tab = on_tab.clone();
            h_flex()
                .id(("emote-tab", t as usize))
                .flex_auto()
                .h(px(22.0))
                .justify_center()
                .rounded_full()
                .text_xs()
                .map(|el| {
                    if Some(t) == tab {
                        el.bg(colors.primary).text_color(colors.primary_foreground)
                    } else {
                        el.hover(|s| s.bg(colors.secondary_hover))
                    }
                })
                .map(|el| match t {
                    EmoteTab::Recent => el.child(Icon::new(IconName::Clock).xsmall()),
                    _ => el.child(t.label()),
                })
                .on_click(move |_, window, cx| on_tab(t, window, cx))
        }))
}

/// The skin tone choices of the emoji tab.
fn render_tone_row(colors: &ThemeColor, on_tone: &OnToneFn) -> AnyElement {
    let current = crate::config::settings().emoji_tone;
    h_flex()
        .gap_1()
        .items_center()
        .children((0u8..=5).map(|tone| {
            let on_tone = on_tone.clone();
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
                .rounded(px(8.0))
                .cursor_pointer()
                .text_lg()
                .when(selected, |el| el.bg(colors.secondary_hover))
                .hover(|s| s.bg(colors.secondary))
                .child(glyph)
                .on_click(move |_, window, cx| on_tone(tone, window, cx))
        }))
        .into_any_element()
}

/// The first frame of an emote, until all of it is downloaded.
fn still_image(still: std::sync::Arc<gpui_kit::RenderImage>) -> AnyElement {
    EmoteImage::new(
        ImageSource::Render(still),
        size(px(IMAGE), px(IMAGE)),
        Animate::Layer(EmoteLayer::Panel),
    )
    .into_any_element()
}

/// One grid cell (an emote image, which is blank until something of it is loaded,
/// or its name if there is none, or an emoji glyph).
fn render_cell(
    ix: usize,
    item: &PanelItem,
    scrolling: Scrolling,
    colors: &ThemeColor,
    on_pick: &OnPickFn,
    cx: &mut App,
) -> AnyElement {
    let on_pick = on_pick.clone();
    let text = item.text.clone();
    let tooltip = item.tooltip.clone();
    let content: AnyElement = match &item.image {
        Some(url) => {
            // What only flies past is not downloaded.
            let flies = matches!(scrolling, Scrolling::Fast(_));
            let source = (!flies || crate::images::cache::is_cached(url)).then(|| {
                crate::images::decoded::in_panel(|| crate::images::cache::image_source(url, cx))
            });
            match source {
                Some(source @ ImageSource::Resource(Resource::Path(_) | Resource::Embedded(_))) => {
                    EmoteImage::new(
                        source,
                        size(px(IMAGE), px(IMAGE)),
                        Animate::Layer(EmoteLayer::Panel),
                    )
                    .scrolling(scrolling)
                    .into_any_element()
                }
                _ => match crate::images::decoded::still(url) {
                    Some(still) => still_image(still),
                    None if crate::images::cache::is_unavailable(url) => div()
                        .w_full()
                        .px_0p5()
                        .text_xs()
                        .text_color(colors.muted_foreground)
                        .truncate()
                        .child(item.name.clone())
                        .into_any_element(),
                    None => div().into_any_element(),
                },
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
        .rounded(px(8.0))
        .cursor_pointer()
        .hover(|s| s.bg(colors.secondary))
        .child(content)
        .on_click(move |_, window, cx| on_pick(&text, window, cx));
    // The tooltip hover area sits over the cell. (`EmoteOverlay` paints the
    // tooltip above the popups.)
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
}

/// The visible rows as a fixed-column grid; a spacer above and below reserves
/// the height of the rows scrolled out of view (so the scrollbar's extent and
/// the scroll position stay exact).
fn render_rows(
    items: &[PanelItem],
    layout: &GridLayout,
    visible: VisibleRows,
    scrolling: Scrolling,
    colors: &ThemeColor,
    on_pick: &OnPickFn,
    cx: &mut App,
) -> Vec<AnyElement> {
    let cells = layout.rows[visible.rows.clone()]
        .iter()
        .flat_map(|row| match row {
            GridRow::Heading(_) => 0..0,
            GridRow::Cells(cells) => cells.clone(),
        });
    let urls = cells.filter_map(|ix| items[layout.matching[ix]].image.as_deref());
    crate::images::decoded::panel_shows(urls, cx);
    let mut grid_children: Vec<AnyElement> = Vec::new();
    for row in &layout.rows[visible.rows.clone()] {
        match row {
            GridRow::Heading(section) => grid_children.push(
                div()
                    .col_span_full()
                    .w_full()
                    .h(px(HEADING_HEIGHT))
                    .px_1()
                    .text_xs()
                    .text_color(colors.muted_foreground)
                    .child(section.clone())
                    .into_any_element(),
            ),
            GridRow::Cells(cells) => {
                for ix in cells.clone() {
                    let item = &items[layout.matching[ix]];
                    grid_children.push(render_cell(ix, item, scrolling, colors, on_pick, cx));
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
            .grid_cols(layout.cols as u16)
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
}

#[cfg(test)]
mod grid_tests {
    use super::{
        CELL_GAP, GridLayout, GridRow, PanelItem, SCROLL_HEIGHT, VisibleRows, grid_rows,
        visible_rows_at,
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

    fn rows_for(sections: &[(&str, usize)], cols: usize) -> Vec<GridRow> {
        let items: Vec<PanelItem> = sections
            .iter()
            .flat_map(|(s, n)| (0..*n).map(move |_| item(s)))
            .collect();
        grid_rows(items.iter(), cols)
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
        assert!(matches!(&rows[0], GridRow::Heading(s) if s == "7TV"));
        assert!(matches!(&rows[1], GridRow::Cells(c) if c.len() == 7));
        assert!(matches!(&rows[2], GridRow::Cells(c) if c.len() == 3));
        assert!(matches!(&rows[3], GridRow::Heading(s) if s == "FFZ"));
        assert!(matches!(&rows[4], GridRow::Cells(c) if c.len() == 3));
    }

    #[test]
    fn no_heading_when_section_is_empty() {
        let rows = rows_for(&[("", 9)], 7);
        assert_eq!(rows.len(), 2);
        assert!(matches!(rows[0], GridRow::Cells(_)));
    }

    #[test]
    fn layout_is_rebuilt_only_when_it_changes() {
        let named = |name: &str| PanelItem {
            search: name.into(),
            ..item("7TV")
        };
        let items = [named("cat"), named("dog"), named("catjam")];
        let mut layout = None;
        assert!(GridLayout::update_to(&mut layout, &items, "", 2));
        assert_eq!(layout.as_ref().unwrap().rows.len(), 3);
        assert!(!GridLayout::update_to(&mut layout, &items, "", 2));
        // Another search.
        assert!(GridLayout::update_to(&mut layout, &items, "cat", 2));
        let l = layout.as_ref().unwrap();
        assert_eq!((l.matching.as_slice(), l.rows.len()), (&[0, 2][..], 2));
        // Another width.
        assert!(GridLayout::update_to(&mut layout, &items, "cat", 1));
        assert_eq!(layout.as_ref().unwrap().rows.len(), 3);
        // Other items: the caller clears it.
        layout = None;
        assert!(GridLayout::update_to(&mut layout, &items[..1], "cat", 1));
        assert_eq!(layout.unwrap().matching, [0]);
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
