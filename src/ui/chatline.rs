//! A chat line element: a paragraph of styled text runs and inline image
//! atoms (emotes, badges) that wraps word-by-word across the available width,
//! the way a chat message flows inline after its author's name.
//!
//! Text segments participate in the window text selection: they are registered
//! as selection runs so text can be selected, copied and double-clicked like
//! any other text.

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

use gpui_kit::base::{TextSelectionHandle, TextSelectionRegistration, TextSelectionRun};
use gpui_kit::*;

use super::scrolling::Scrolling;

/// One piece of a chat line.
#[derive(Clone)]
pub enum LineItem {
    Text {
        text: SharedString,
        color: Hsla,
        bold: bool,
        /// OpenType `tnum`: equal-width digits (for timestamps).
        tabular: bool,
        /// When set, the text is a link to this URL and is underlined.
        link: Option<SharedString>,
        /// When set, clicking the text calls the line's `on_tag_click`
        /// callback with this tag (e.g. the nickname opens the moderator
        /// popup).
        tag: Option<SharedString>,
    },
    /// An inline image atom.
    Atom {
        source: ImageSource,
        width: Pixels,
        height: Pixels,
        /// A 7TV zero-width emote: drawn over the preceding emote (same box)
        /// instead of taking its own space.
        overlay: bool,
        /// The text the atom copies as when selected (an emote's name); `None`
        /// for images that copy as nothing (badges, previews).
        text: Option<SharedString>,
        /// When set, clicking the image calls the line's `on_tag_click`
        /// callback with this tag (e.g. a preview opens the image viewer).
        tag: Option<SharedString>,
        /// When set, hovering the atom shows this tooltip (emote name and
        /// source, or emoji shortcode and category).
        tooltip: Option<crate::ui::emote_tip::EmoteTip>,
    },
}

impl LineItem {
    /// Text that is neither a link nor clickable.
    pub fn text(text: impl Into<SharedString>, color: Hsla, bold: bool) -> Self {
        Self::Text {
            text: text.into(),
            color,
            bold,
            tabular: false,
            link: None,
            tag: None,
        }
    }
}

/// Called when a text item tagged with a tag is clicked: the tag, the click
/// position, the modifier keys held and the window.
pub type TagClickFn = Rc<dyn Fn(&str, Point<Pixels>, Modifiers, &mut Window, &mut App)>;

pub struct ChatLine {
    id: ElementId,
    items: Vec<LineItem>,
    nowrap: bool,
    on_tag_click: Option<TagClickFn>,
    /// Animated emote atoms are handed to the emote overlay (an uncached view
    /// painted above the cached chat body) instead of being painted and paced
    /// here: a line inside the cached body must not schedule its own redraw.
    external_emotes: bool,
    scrolling: Scrolling,
    atom_radius: Pixels,
}

impl ChatLine {
    pub fn new(id: impl Into<ElementId>, items: Vec<LineItem>) -> Self {
        Self {
            id: id.into(),
            items,
            nowrap: false,
            on_tag_click: None,
            external_emotes: false,
            scrolling: Scrolling::No,
            atom_radius: Pixels::ZERO,
        }
    }

    /// A single-line variant that never wraps (the caller clips it): used for
    /// list rows whose height must be the same for every row.
    pub fn single_line(id: impl Into<ElementId>, items: Vec<LineItem>) -> Self {
        Self {
            id: id.into(),
            items,
            nowrap: true,
            on_tag_click: None,
            external_emotes: false,
            scrolling: Scrolling::No,
            atom_radius: Pixels::ZERO,
        }
    }

    /// Hand the animated emote atoms to the emote overlay (see
    /// [`paint_registered_emotes`]).
    pub fn external_emotes(mut self, external: bool) -> Self {
        self.external_emotes = external;
        self
    }

    /// How the list the line is in scrolls. Only for a line with
    /// [`Self::external_emotes`].
    pub fn scrolling(mut self, scrolling: Scrolling) -> Self {
        self.scrolling = scrolling;
        self
    }

    /// Rounds the corners of the line's images.
    pub fn rounded_atoms(mut self, radius: impl Into<Pixels>) -> Self {
        self.atom_radius = radius.into();
        self
    }

    /// Called when a text item with a `tag` is clicked.
    pub fn on_tag_click(
        mut self,
        on_tag_click: impl Fn(&str, Point<Pixels>, Modifiers, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_tag_click = Some(Rc::new(on_tag_click));
        self
    }
}

impl IntoElement for ChatLine {
    type Element = ChatLineElement;

    fn into_element(self) -> Self::Element {
        ChatLineElement {
            id: self.id,
            items: self.items,
            nowrap: self.nowrap,
            on_tag_click: self.on_tag_click,
            external_emotes: self.external_emotes,
            scrolling: self.scrolling,
            atom_radius: self.atom_radius,
        }
    }
}

pub struct ChatLineElement {
    id: ElementId,
    items: Vec<LineItem>,
    nowrap: bool,
    on_tag_click: Option<TagClickFn>,
    external_emotes: bool,
    scrolling: Scrolling,
    atom_radius: Pixels,
}

/// A cached view whose animated emotes are painted by a layer above it, so
/// that an animation step does not redraw the view.
#[derive(Clone, Copy)]
pub enum EmoteLayer {
    /// The chat body, under the emote overlay.
    Body,
    /// The grid of the emote panel.
    Panel,
}

/// An emote drawn inside a cached view, for the layer above it to paint.
struct RegisteredEmote {
    bounds: Bounds<Pixels>,
    /// Where the image is drawn: larger than `bounds` if an effect moves it.
    drawn: Bounds<Pixels>,
    /// The clip region it was drawn in (e.g. the message list's viewport): the
    /// layer clips it the same way.
    clip: Bounds<Pixels>,
    /// What lies over the emote, with the radius of its corners (the buttons of
    /// the message under the pointer, the pinned message): the layer paints
    /// around it.
    covers: Vec<(Bounds<Pixels>, Pixels)>,
    image: std::sync::Arc<RenderImage>,
    radius: Pixels,
    /// Whether the atom is selected (the layer repaints the highlight over
    /// the emote).
    selected: bool,
}

thread_local! {
    /// The registered emotes of each [`EmoteLayer`].
    static REGISTERED_EMOTES: [RefCell<Vec<RegisteredEmote>>; 2] =
        const { [const { RefCell::new(Vec::new()) }; 2] };
}

fn with_registered<R>(layer: EmoteLayer, f: impl FnOnce(&mut Vec<RegisteredEmote>) -> R) -> R {
    REGISTERED_EMOTES.with(|layers| f(&mut layers[layer as usize].borrow_mut()))
}

/// Clears the registered emotes of a layer when its view is drawn anew;
/// what is painted in it registers them again.
pub fn begin_emote_pass(layer: EmoteLayer) {
    with_registered(layer, Vec::clear);
}

/// Hands an emote over to `layer`. Call while painting.
pub fn register_emote(
    layer: EmoteLayer,
    bounds: Bounds<Pixels>,
    image: std::sync::Arc<RenderImage>,
    window: &Window,
) {
    let emote = RegisteredEmote {
        bounds,
        drawn: bounds,
        clip: window.content_mask().bounds,
        covers: Vec::new(),
        image,
        radius: Pixels::ZERO,
        selected: false,
    };
    with_registered(layer, |list| list.push(emote));
}

/// Hides the already registered emotes behind an element painted over the
/// bottom of their lines: the overlay draws above the whole chat body, so it
/// has to clip them itself. Call while painting the covering element; lines
/// painted after it (in panels above it) are not affected.
pub fn cover_emotes(cover: Bounds<Pixels>) {
    with_registered(EmoteLayer::Body, |list| {
        for emote in list {
            emote.clip = clip_above(emote.clip, cover);
        }
    });
}

/// Like [`cover_emotes`], for something with rounded corners that floats over
/// the messages: the emotes stay visible on all sides of it. Its ends are fully
/// round if `radius` is larger than half its height.
pub fn cover_emotes_around(cover: Bounds<Pixels>, radius: Pixels) {
    with_registered(EmoteLayer::Body, |list| {
        for emote in list {
            if emote.drawn.intersects(&cover) {
                emote.covers.push((cover, radius));
            }
        }
    });
}

/// The parts of `clip` around `cover`, whose corners have this radius. They do
/// not overlap. Clips are rectangles, so the corners are followed in rows of a
/// pixel.
fn clips_around(
    clip: Bounds<Pixels>,
    cover: Bounds<Pixels>,
    radius: Pixels,
) -> Vec<Bounds<Pixels>> {
    let part = |left, top, right, bottom| {
        Bounds::from_corners(point(left, top), point(right, bottom)).intersect(&clip)
    };
    let mut parts = vec![
        part(clip.left(), clip.top(), clip.right(), cover.top()),
        part(clip.left(), cover.bottom(), clip.right(), clip.bottom()),
    ];
    let height = f32::from(cover.size.height);
    let radius = f32::from(radius).min(height.min(f32::from(cover.size.width)) / 2.0);
    let mut y = 0.0;
    while y < height {
        // The straight part between the corners is a single row.
        let end = if y >= radius && y < height - radius {
            height - radius
        } else {
            (y + 1.0).min(height)
        };
        let middle = (y + end) / 2.0;
        // How far the row is into the rounded part, and what that cuts off.
        let into = (radius - middle.min(height - middle)).max(0.0);
        let inset = px(radius - (radius * radius - into * into).max(0.0).sqrt());
        let (top, bottom) = (cover.top() + px(y), cover.top() + px(end));
        parts.push(part(clip.left(), top, cover.left() + inset, bottom));
        parts.push(part(cover.right() - inset, top, clip.right(), bottom));
        y = end;
    }
    parts.retain(|part| part.size.width > Pixels::ZERO && part.size.height > Pixels::ZERO);
    parts
}

/// `clip` cut off at the top of `cover`, if the two overlap.
fn clip_above(mut clip: Bounds<Pixels>, cover: Bounds<Pixels>) -> Bounds<Pixels> {
    let overlap = clip.intersect(&cover);
    if overlap.size.width > Pixels::ZERO && overlap.size.height > Pixels::ZERO {
        clip.size.height = (cover.top() - clip.top()).max(Pixels::ZERO);
    }
    clip
}

/// Paints one frame of an atom's image so that it fills `bounds`.
pub(crate) fn paint_atom(
    bounds: Bounds<Pixels>,
    radius: Pixels,
    data: &std::sync::Arc<RenderImage>,
    frame: usize,
    window: &mut Window,
) {
    let image_bounds = crate::images::padding::padded_bounds(bounds, data.size(frame));
    // The transparent border around the image is cut off with the corners.
    let visible = if radius > Pixels::ZERO {
        bounds
    } else {
        image_bounds
    };
    let _ = window.paint_image(
        visible,
        image_bounds,
        Corners::all(radius),
        data.clone(),
        frame,
        false,
    );
}

/// How often the frames of an image that are no longer shown are let go of.
/// Not at every step: GPUI goes through everything on screen for it.
const RELEASE_INTERVAL: std::time::Duration = std::time::Duration::from_millis(250);

/// Lets go of the frames of `data` on the GPU that are no longer shown. Call
/// after painting one: it stays. GPUI would keep up to 64 MB of old frames for
/// the next round, on top of the decoded ones, though sending one again is
/// cheap.
pub(crate) fn release_old_frames(data: &std::sync::Arc<RenderImage>, window: &mut Window) {
    thread_local! {
        /// The images this was done for within the last interval.
        static RELEASED: RefCell<std::collections::HashMap<ImageId, std::time::Instant>> =
            RefCell::default();
    }
    if data.frame_count() <= 1 {
        return;
    }
    let due = RELEASED.with_borrow_mut(|released| {
        let recent = |at: &std::time::Instant| at.elapsed() < RELEASE_INTERVAL;
        if released.get(&data.id).is_some_and(recent) {
            return false;
        }
        released.retain(|_, at| recent(at));
        released.insert(data.id, std::time::Instant::now());
        true
    });
    if due {
        let _ = window.drop_image(data.clone());
    }
}

/// Paints every emote registered for `layer` at its current frame and
/// schedules the next redraw for the view being painted (an uncached view
/// above the cached one).
pub fn paint_registered_emotes(layer: EmoteLayer, window: &mut Window, cx: &mut App) {
    use gpui_kit::component::ActiveTheme as _;
    let selection_color = cx.theme().colors.selection;
    let now = std::time::Instant::now();
    let elapsed = now.duration_since(animation_epoch());
    let animate = crate::config::animate_emotes(window.is_window_active()) && !cx.reduce_motion();
    let mut next_change: Option<std::time::Duration> = None;
    with_registered(layer, |list| {
        for emote in list.iter() {
            // The list's viewport clip when the line was painted: the overlay
            // sits above the tab bar and composer too, so it must clip the
            // emote the way the line was clipped.
            let visible = emote.drawn.intersect(&emote.clip);
            if visible.size.width <= Pixels::ZERO || visible.size.height <= Pixels::ZERO {
                continue;
            }
            let data = &emote.image;
            let (frame_ix, until) = match layer {
                _ if data.frame_count() <= 1 => (0, None),
                EmoteLayer::Panel => panel_animation_frame(data, elapsed, animate),
                EmoteLayer::Body if animate => frame_of(&chat_timeline(data), elapsed),
                EmoteLayer::Body => (0, None),
            };
            let mut clips = vec![emote.clip];
            if !emote.covers.is_empty() {
                // Only the parts that show some of the emote.
                clips = vec![visible];
                for &(cover, radius) in &emote.covers {
                    let around = |clip| clips_around(clip, cover, radius);
                    clips = clips.into_iter().flat_map(around).collect();
                }
            }
            for bounds in clips {
                window.with_content_mask(Some(ContentMask { bounds }), |window| {
                    paint_atom(emote.drawn, emote.radius, data, frame_ix, window);
                    if emote.selected {
                        window.paint_quad(PaintQuad {
                            bounds: emote.bounds,
                            background: selection_color.into(),
                            corner_radii: Corners::default(),
                            border_widths: Edges::default(),
                            border_color: transparent_black(),
                            border_style: BorderStyle::default(),
                        });
                    }
                });
            }
            release_old_frames(data, window);
            if let Some(until) = until {
                next_change = Some(match next_change {
                    Some(c) => c.min(until),
                    None => until,
                });
            }
        }
    });
    if let Some(until) = next_change {
        schedule_animation_notify(now + until, window.current_view(), cx);
    }
}

/// A text segment placed on the line.
pub struct TextPlacement {
    pub text: SharedString,
    pub runs: Vec<TextRun>,
    pub x: Pixels,
    pub y: Pixels,
    /// Text width, measured with the same shaping used to place the
    /// following segment.
    pub width: Pixels,
    pub link: Option<SharedString>,
    pub tag: Option<SharedString>,
}

pub struct AtomPlacement {
    pub item_ix: usize,
    /// Drawn over the atom before it.
    pub over: bool,
    pub x: Pixels,
    pub y: Pixels,
    pub width: Pixels,
    pub height: Pixels,
}

pub struct LineLayout {
    pub size: Size<Pixels>,
    pub texts: Vec<TextPlacement>,
    pub atoms: Vec<AtomPlacement>,
}

/// A virtual position in the line: text bytes are their own positions, and
/// each atom takes one placeholder position (`ATOM_LEN` bytes).
const ATOM_LEN: usize = 1;

/// Horizontal gap after each badge, separating badges from each other and from
/// the nickname.
const BADGE_GAP: Pixels = px(4.0);

/// The gap after an image that copies as `text`: none after an emote, which has
/// only the spaces of its message around it.
fn gap_after(text: &Option<SharedString>) -> Pixels {
    match text {
        Some(_) => Pixels::ZERO,
        None => BADGE_GAP,
    }
}

/// OpenType `tnum`: equal-width digits, so times whose digits differ
/// (00:00 vs 11:11) take the same space in the proportional font.
fn tabular_figures() -> FontFeatures {
    FontFeatures(std::sync::Arc::new(vec![("tnum".into(), 1)]))
}

/// The font a text item is drawn with.
fn item_font(base: &Font, bold: bool, tabular: bool) -> Font {
    let mut font = base.clone();
    if bold {
        font.weight = FontWeight::BOLD;
    }
    if tabular {
        font.features = tabular_figures();
    }
    font
}

/// Adds `text` to the line wrapper's input. The wrapper measures all text in
/// one font, so `extra_width` says how much wider each character is in the
/// font it is drawn with. Elements of zero length add that width without
/// changing the text, so lines still break in the same places.
fn push_text_fragments<'a>(
    fragments: &mut Vec<LineFragment<'a>>,
    text: &'a str,
    extra_width: impl Fn(char) -> Pixels,
) {
    let mut start = 0;
    for (ix, c) in text.char_indices() {
        let extra = extra_width(c);
        if extra != Pixels::ZERO {
            if start < ix {
                fragments.push(LineFragment::text(&text[start..ix]));
            }
            fragments.push(LineFragment::element(extra, 0));
            start = ix;
        }
    }
    if start < text.len() {
        fragments.push(LineFragment::text(&text[start..]));
    }
}

impl ChatLineElement {
    pub fn layout(
        items: &[LineItem],
        wrap_width: Pixels,
        text_style: &TextStyle,
        font_size: Pixels,
        line_height: Pixels,
        window: &mut Window,
        cx: &mut App,
    ) -> LineLayout {
        let mut virtual_len = 0usize;
        let mut item_ranges: Vec<Range<usize>> = Vec::with_capacity(items.len());
        for item in items {
            let len = match item {
                LineItem::Text { text, .. } => text.len(),
                LineItem::Atom { .. } => ATOM_LEN,
            };
            item_ranges.push(virtual_len..virtual_len + len);
            virtual_len += len;
        }

        // A slot holding a base emote and the zero-width (overlay) emotes
        // drawn over it is as wide as the widest of them, so a wide overlay
        // never spills over neighbouring text: the base is centred in it.
        let mut slot_widths: Vec<Pixels> = vec![px(0.0); items.len()];
        for ix in (0..items.len()).rev() {
            if let LineItem::Atom {
                width,
                overlay: false,
                ..
            } = &items[ix]
            {
                let mut w = *width;
                let mut j = ix + 1;
                while let Some(LineItem::Atom {
                    width: ow,
                    overlay: true,
                    ..
                }) = items.get(j)
                {
                    w = w.max(*ow);
                    j += 1;
                }
                slot_widths[ix] = w;
            }
        }

        let base_font = text_style.font();
        let text_system = window.text_system();
        let base_font_id = text_system.resolve_font(&base_font);
        let mut fragments: Vec<LineFragment> = Vec::with_capacity(items.len());
        for (ix, item) in items.iter().enumerate() {
            match item {
                LineItem::Text {
                    text,
                    bold,
                    tabular,
                    ..
                } => {
                    let font_id = text_system.resolve_font(&item_font(&base_font, *bold, *tabular));
                    if font_id == base_font_id {
                        fragments.push(LineFragment::text(text.as_str()));
                    } else {
                        push_text_fragments(&mut fragments, text, |c| {
                            text_system.layout_width(font_id, font_size, c)
                                - text_system.layout_width(base_font_id, font_size, c)
                        });
                    }
                }
                LineItem::Atom { overlay: true, .. } => {
                    fragments.push(LineFragment::element(px(0.0), ATOM_LEN));
                }
                LineItem::Atom { text, .. } => {
                    fragments.push(LineFragment::element(
                        slot_widths[ix] + gap_after(text),
                        ATOM_LEN,
                    ));
                }
            }
        }

        let mut wrapper = cx.text_system().line_wrapper(base_font.clone(), font_size);
        let mut boundaries: Vec<usize> = wrapper
            .wrap_line(&fragments, wrap_width, IndentAdjustment::SameIndent)
            .map(|b| b.ix)
            .collect();
        if boundaries.last().copied() != Some(virtual_len) {
            boundaries.push(virtual_len);
        }

        let mut texts: Vec<TextPlacement> = Vec::new();
        let mut atoms: Vec<AtomPlacement> = Vec::new();
        let mut line_y = Pixels::ZERO;
        let mut max_width = Pixels::ZERO;
        let mut line_start = 0usize;

        for line_end in boundaries {
            if line_end < line_start {
                continue;
            }
            // A line with an inline image taller than the text grows to fit
            // it; text and images are centered within that row.
            let mut row_height = line_height;
            let mut has_base = false;
            for (ix, item) in items.iter().enumerate() {
                let item_range = item_ranges[ix].clone();
                let start = line_start.max(item_range.start);
                let end = line_end.min(item_range.end);
                if start >= end {
                    continue;
                }
                if let LineItem::Atom {
                    height, overlay, ..
                } = item
                {
                    // An overlay with no base acts like an ordinary atom.
                    if !*overlay || !has_base {
                        row_height = row_height.max(*height);
                    }
                    if !*overlay {
                        has_base = true;
                    }
                }
            }

            let mut x = Pixels::ZERO;
            let mut base_atom: Option<usize> = None;
            for (ix, item) in items.iter().enumerate() {
                let item_range = item_ranges[ix].clone();
                let start = line_start.max(item_range.start);
                let end = line_end.min(item_range.end);
                if start >= end {
                    continue;
                }
                match item {
                    LineItem::Text {
                        text,
                        color,
                        bold,
                        tabular,
                        link,
                        tag,
                        ..
                    } => {
                        let seg: SharedString = text
                            [start - item_range.start..end - item_range.start]
                            .to_string()
                            .into();
                        if seg.is_empty() {
                            continue;
                        }
                        let mut run = text_style.to_run(seg.len());
                        run.color = *color;
                        run.font = item_font(&base_font, *bold, *tabular);
                        if link.is_some() {
                            run.underline = Some(UnderlineStyle {
                                thickness: px(1.0),
                                color: Some(*color),
                                wavy: false,
                            });
                        }
                        let width = window
                            .text_system()
                            .shape_line(seg.clone(), font_size, &[run.clone()], None)
                            .width();
                        texts.push(TextPlacement {
                            text: seg,
                            runs: vec![run],
                            x,
                            y: (line_y + (row_height - line_height) / 2.0).round(),
                            width,
                            link: link.clone(),
                            tag: tag.clone(),
                        });
                        x += width;
                    }
                    LineItem::Atom {
                        width,
                        height,
                        overlay,
                        text,
                        ..
                    } => {
                        if *overlay && let Some(base_ix) = base_atom {
                            // Overlay keeps its own size, centered
                            // horizontally on the base emote and
                            // bottom-aligned with it (as the Twitch web
                            // player does).
                            let base = &atoms[base_ix];
                            let base_w = base.width;
                            let base_h = base.height;
                            let (base_x, base_y) = (base.x, base.y);
                            atoms.push(AtomPlacement {
                                item_ix: ix,
                                over: true,
                                x: (base_x + (base_w - *width) / 2.0).round(),
                                y: (base_y + base_h - *height).round(),
                                width: *width,
                                height: *height,
                            });
                            continue;
                        }
                        // Centre the emote in its slot (widened to fit any
                        // overlay drawn over it) and snap to a whole pixel so
                        // the bitmap is not resampled at a half-pixel offset
                        // (which reads as blur).
                        let slot = slot_widths[ix];
                        atoms.push(AtomPlacement {
                            item_ix: ix,
                            over: false,
                            x: (x + (slot - *width) / 2.0).round(),
                            y: (line_y + (row_height - *height) / 2.0).round(),
                            width: *width,
                            height: *height,
                        });
                        base_atom = Some(atoms.len() - 1);
                        x += slot + gap_after(text);
                    }
                }
            }
            if x > max_width {
                max_width = x;
            }
            line_y += row_height;
            line_start = line_end;
        }

        LineLayout {
            size: size(max_width.ceil(), line_y),
            texts,
            atoms,
        }
    }
}

/// Persistent selection state kept with the element across frames.
struct OwnedSelection {
    handle: TextSelectionHandle,
    _refresh: Subscription,
}

/// The parts of the items that affect the layout (text, weight and atom
/// sizes — not colours or image sources).
#[derive(Clone, PartialEq)]
enum LayoutItem {
    Text {
        text: SharedString,
        color: Hsla,
        bold: bool,
        tabular: bool,
    },
    Atom {
        width: Pixels,
        height: Pixels,
        overlay: bool,
        gap: Pixels,
    },
}

/// Everything the measured layout depends on.
#[derive(Clone, PartialEq)]
struct LayoutKey {
    items: Vec<LayoutItem>,
    wrap_width: Pixels,
    font_size: Pixels,
    line_height: Pixels,
    scale: f32,
    font_family: SharedString,
}

fn layout_key(
    items: &[LineItem],
    wrap_width: Pixels,
    font_size: Pixels,
    line_height: Pixels,
    scale: f32,
    font_family: SharedString,
) -> LayoutKey {
    LayoutKey {
        items: items
            .iter()
            .map(|item| match item {
                LineItem::Text {
                    text,
                    color,
                    bold,
                    tabular,
                    ..
                } => LayoutItem::Text {
                    text: text.clone(),
                    color: *color,
                    bold: *bold,
                    tabular: *tabular,
                },
                LineItem::Atom {
                    width,
                    height,
                    overlay,
                    text,
                    ..
                } => LayoutItem::Atom {
                    width: *width,
                    height: *height,
                    overlay: *overlay,
                    gap: gap_after(text),
                },
            })
            .collect(),
        wrap_width,
        font_size,
        line_height,
        scale,
        font_family,
    }
}

/// The last computed layout of a line, kept across frames so unchanged lines
/// do not re-wrap and re-shape their text every frame.
#[derive(Default)]
pub struct LayoutCache {
    key: Option<LayoutKey>,
    layout: Option<Rc<LineLayout>>,
}

/// Per-element state retained across frames.
struct ElementState {
    selection: OwnedSelection,
    cache: Rc<RefCell<LayoutCache>>,
    /// The selected text (with emote names) as of the last paint; read by
    /// the selection's copy callback.
    copy_text: Rc<RefCell<String>>,
    /// The atom whose tooltip this line last reported to
    /// [`crate::ui::emote_tip`] (kept across frames so the line only clears the
    /// tooltip it owns).
    reported_tip: Rc<RefCell<Option<crate::ui::emote_tip::TipTarget>>>,
}

/// Prepared per-segment text layouts and their selection runs.
pub struct PreparedSegment {
    text: SharedString,
    layout: TextLayout,
    bounds: Bounds<Pixels>,
    order: u64,
    /// The StyledText element for painting (its own layout).
    element: Option<AnyElement>,
    /// The URL this segment links to, if it is a link.
    link: Option<SharedString>,
    /// The tag this segment is clickable as, if any.
    tag: Option<SharedString>,
}

impl Element for ChatLineElement {
    type RequestLayoutState = (
        Rc<RefCell<LayoutCache>>,
        TextSelectionHandle,
        Rc<RefCell<String>>,
        Rc<RefCell<Option<crate::ui::emote_tip::TipTarget>>>,
    );
    type PrepaintState = PreparedState;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let text_style = window.text_style();
        let font_size = text_style.font_size.to_pixels(window.rem_size());
        let line_height = window.line_height();
        let scale = window.scale_factor();
        let items = self.items.clone();
        let key_items = layout_key(
            &items,
            Pixels::ZERO,
            font_size,
            line_height,
            scale,
            text_style.font_family.clone(),
        );

        let (handle, cache, copy_text, reported_tip) = window.with_element_state(
            global_id.expect("ChatLine must have a stable element id"),
            |retained: Option<ElementState>, window| {
                let retained = retained.unwrap_or_else(|| {
                    let handle = TextSelectionHandle::new("", cx);
                    let refresh = handle.refresh_window_on_change(window, cx);
                    // The copy text is computed during paint (it includes
                    // emote names); the selection copies through this callback.
                    let copy_text: Rc<RefCell<String>> = Rc::new(RefCell::new(String::new()));
                    let copy_for_callback = copy_text.clone();
                    handle.copy_with(move |_| copy_for_callback.borrow().clone(), cx);
                    ElementState {
                        selection: OwnedSelection {
                            handle,
                            _refresh: refresh,
                        },
                        cache: Rc::new(RefCell::new(LayoutCache::default())),
                        copy_text,
                        reported_tip: Rc::new(RefCell::new(None)),
                    }
                });
                (
                    (
                        retained.selection.handle.clone(),
                        retained.cache.clone(),
                        retained.copy_text.clone(),
                        retained.reported_tip.clone(),
                    ),
                    retained,
                )
            },
        );

        let nowrap = self.nowrap;
        let measure_cache = cache.clone();
        let layout_id = window.request_measured_layout(Style::default(), {
            move |known_dimensions, available_space, window, cx| {
                let wrap_width = if nowrap {
                    px(1_000_000.0)
                } else {
                    known_dimensions
                        .width
                        .or(match available_space.width {
                            AvailableSpace::Definite(width) => Some(width),
                            _ => None,
                        })
                        .unwrap_or(px(100000.0))
                };
                let key = LayoutKey {
                    wrap_width,
                    ..key_items.clone()
                };
                if let Ok(cache) = measure_cache.try_borrow()
                    && cache.key.as_ref() == Some(&key)
                    && let Some(layout) = &cache.layout
                {
                    return layout.size;
                }
                let result = Rc::new(ChatLineElement::layout(
                    &items,
                    wrap_width,
                    &text_style,
                    font_size,
                    line_height,
                    window,
                    cx,
                ));
                let size = result.size;
                if let Ok(mut cache) = measure_cache.try_borrow_mut() {
                    cache.key = Some(key);
                    cache.layout = Some(result);
                }
                size
            }
        });

        (layout_id, (cache, handle, copy_text, reported_tip))
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let text_style = window.text_style();
        let font_size = text_style.font_size.to_pixels(window.rem_size());
        let line_height = window.line_height();

        let cached = request_layout.0.borrow().layout.clone();
        let layout: Rc<LineLayout> = match cached {
            Some(layout) => layout,
            None => Rc::new(ChatLineElement::layout(
                &self.items,
                if self.nowrap {
                    px(1_000_000.0)
                } else {
                    bounds.size.width
                },
                &text_style,
                font_size,
                line_height,
                window,
                cx,
            )),
        };

        let handle = &request_layout.1;
        let origin = bounds.origin;
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);

        // Lay out each text segment as a single-line StyledText at its
        // position, keeping its TextLayout for selection geometry and paint.
        let mut segments = Vec::new();
        for (order, text) in layout.texts.iter().enumerate() {
            let seg_bounds = Bounds::new(
                point(origin.x + text.x, origin.y + text.y),
                size(px(0.), line_height),
            );
            let styled = StyledText::new(text.text.clone()).with_runs(text.runs.clone());
            let seg_layout = styled.layout().clone();
            let mut el = styled.into_any_element();
            // Lay the segment out as a single line: give it a very wide
            // available width so it never wraps here (wrapping was already
            // decided by the line wrapper).
            el.layout_as_root(size(px(100000.0), line_height).into(), window, cx);
            el.prepaint_at(seg_bounds.origin, window, cx);
            let width = text.width;
            let seg_bounds = Bounds::new(seg_bounds.origin, size(width, line_height));
            segments.push(PreparedSegment {
                text: text.text.clone(),
                layout: seg_layout,
                bounds: seg_bounds,
                order: order as u64,
                element: Some(el),
                link: text.link.clone(),
                tag: text.tag.clone(),
            });
        }

        // Atoms.
        let mut atoms: Vec<PreparedAtom> = Vec::new();
        for atom in layout.atoms.iter() {
            if let Some(LineItem::Atom { source, text, .. }) = self.items.get(atom.item_ix) {
                let (atom_w, atom_h) = (atom.width, atom.height);
                let atom_origin = point(origin.x + atom.x, origin.y + atom.y);
                let bounds = Bounds::new(atom_origin, size(atom_w, atom_h));
                let copy_text = text.clone();
                if let ImageSource::Resource(resource) = source {
                    // Decoded and padded through the asset system (which
                    // notifies the view when loading finishes); skipped until
                    // loaded. We paint it ourselves so animation frames are
                    // paced by the image's own delays.
                    let data = if self.external_emotes {
                        let (length, loads) = self.scrolling.limits();
                        crate::images::decoded::use_opening_first(
                            resource, length, loads, window, cx,
                        )
                    } else {
                        crate::images::decoded::use_padded(resource, window, cx)
                    };
                    if let Some(data) = data {
                        atoms.push(PreparedAtom {
                            item_ix: atom.item_ix,
                            bounds,
                            drawn: crate::images::effects::drawn_bounds(resource, bounds),
                            text: copy_text,
                            kind: PreparedAtomKind::Image(data),
                        });
                    }
                    continue;
                }
                // Other image sources: fall back to the GPUI img element.
                let mut element = gpui::img(source.clone())
                    .w(atom_w)
                    .h(atom_h)
                    .object_fit(ObjectFit::Contain)
                    .into_any_element();
                element.layout_as_root(size(atom_w, atom_h).into(), window, cx);
                element.prepaint_at(atom_origin, window, cx);
                atoms.push(PreparedAtom {
                    item_ix: atom.item_ix,
                    bounds,
                    drawn: bounds,
                    text: copy_text,
                    kind: PreparedAtomKind::Element(element),
                });
            }
        }

        let text_bounds = segments.iter().map(|s| s.bounds).collect::<Vec<_>>();
        handle.register(
            TextSelectionRegistration::new(hitbox.clone(), bounds)
                .with_text_bounds(text_bounds)
                .with_rendered_element(handle, window, cx),
            window,
            cx,
        );

        // The hoverable atoms of this line (emote / emoji atoms with a
        // tooltip), in window coordinates. The tooltip itself is requested in
        // prepaint by the emote overlay view (`emote_tip::paint`): GPUI
        // collects tooltip requests for the frame during prepaint and draws
        // them before the element paint pass, so a request made while
        // painting would be a frame late.
        let tooltips: Rc<Vec<crate::ui::emote_tip::TipTarget>> = Rc::new(
            layout
                .atoms
                .chunk_by(|_, next| next.over)
                .filter_map(|stack| {
                    // Emotes drawn over each other share one tooltip, which is
                    // up while the pointer is anywhere over them.
                    let tips =
                        stack
                            .iter()
                            .filter_map(|atom| match self.items.get(atom.item_ix)? {
                                LineItem::Atom { tooltip, .. } => tooltip.clone(),
                                LineItem::Text { .. } => None,
                            });
                    let tip = crate::ui::emote_tip::EmoteTip::stacked(tips)?;
                    let bounds = stack
                        .iter()
                        .map(|atom| {
                            Bounds::new(
                                point(origin.x + atom.x, origin.y + atom.y),
                                size(atom.width, atom.height),
                            )
                        })
                        .reduce(|all, bounds| all.union(&bounds))?;
                    Some(crate::ui::emote_tip::TipTarget { bounds, tip })
                })
                .collect(),
        );
        PreparedState {
            handle: handle.clone(),
            copy_text: request_layout.2.clone(),
            reported_tip: request_layout.3.clone(),
            tooltips,
            segments,
            atoms,
            hitbox,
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
        cx: &mut App,
    ) {
        let runs: Vec<TextSelectionRun> = prepaint
            .segments
            .iter()
            .map(|seg| {
                TextSelectionRun::new(seg.text.clone(), seg.layout.clone(), seg.bounds)
                    .with_document_order(seg.order)
            })
            .collect();
        let projection = prepaint.handle.update_runs(&runs, cx);
        // The copy text of the current selection (the selected text plus the
        // names of the emotes it spans) and which image atoms it selects.
        let selected_atoms = {
            let segments: Vec<(Bounds<Pixels>, &str)> = prepaint
                .segments
                .iter()
                .map(|seg| (seg.bounds, seg.text.as_ref()))
                .collect();
            let atoms: Vec<(Bounds<Pixels>, Option<&str>)> = prepaint
                .atoms
                .iter()
                .map(|atom| (atom.bounds, atom.text.as_deref()))
                .collect();
            let (copy, selected_atoms) = selected_copy_text(&segments, projection.ranges(), &atoms);
            *prepaint.copy_text.borrow_mut() = copy;
            selected_atoms
        };

        use gpui_kit::component::ActiveTheme as _;
        let selection_color = cx.theme().colors.selection;

        let view_id = window.current_view();
        for (seg, range) in prepaint.segments.iter_mut().zip(projection.ranges()) {
            if let Some(range) = range.clone() {
                paint_selection(&seg.layout, range, seg.bounds, selection_color, window);
            }
            if let Some(element) = &mut seg.element {
                element.paint(window, cx);
            }
        }
        let now = std::time::Instant::now();
        let elapsed = now.duration_since(animation_epoch());
        // Emote animations only run while the window is active and motion is
        // not reduced: otherwise a static frame is shown and no repaint is
        // scheduled.
        let animate =
            crate::config::animate_emotes(window.is_window_active()) && !cx.reduce_motion();
        // The visible region (clipped by the message list): atoms wholly
        // outside it are skipped for animation timing so the list's overdraw
        // does not keep off-screen emotes ticking.
        let visible = window.content_mask().bounds;
        let mut next_change: Option<std::time::Duration> = None;
        for (atom_ix, atom) in prepaint.atoms.iter_mut().enumerate() {
            let (bounds, drawn) = (&atom.bounds, atom.drawn);
            let selected = selected_atoms.get(atom_ix).copied().unwrap_or(false);
            match &mut atom.kind {
                PreparedAtomKind::Image(data) => {
                    let count = data.frame_count();
                    let on_screen = drawn.intersects(&visible);
                    if self.external_emotes {
                        // The emote overlay paints the animated atoms above the
                        // cached body; lines here only hand them over (the
                        // overlay also paints their selection highlight).
                        if count > 1 && on_screen {
                            with_registered(EmoteLayer::Body, |list| {
                                list.push(RegisteredEmote {
                                    bounds: *bounds,
                                    drawn,
                                    clip: visible,
                                    covers: Vec::new(),
                                    image: data.clone(),
                                    radius: self.atom_radius,
                                    selected,
                                });
                            });
                            continue;
                        }
                        paint_atom(drawn, self.atom_radius, data, 0, window);
                    } else {
                        let (frame_ix, until) = if count <= 1 || !animate || !on_screen {
                            (0, None)
                        } else {
                            animation_frame(data, elapsed)
                        };
                        paint_atom(drawn, self.atom_radius, data, frame_ix, window);
                        release_old_frames(data, window);
                        if let Some(until) = until {
                            next_change = Some(match next_change {
                                Some(c) => c.min(until),
                                None => until,
                            });
                        }
                    }
                }
                PreparedAtomKind::Element(element) => element.paint(window, cx),
            }
            // A selected image atom (emote, badge) is highlighted with the
            // selection colour, like selected text.
            if selected {
                window.paint_quad(PaintQuad {
                    bounds: *bounds,
                    background: selection_color.into(),
                    corner_radii: Corners::default(),
                    border_widths: Edges::default(),
                    border_color: transparent_black(),
                    border_style: BorderStyle::default(),
                });
            }
        }
        if let Some(until) = next_change {
            schedule_animation_notify(now + until, view_id, cx);
        }

        // Emote/emoji tooltips: while the pointer rests on an atom with a
        // tooltip, report it to the shared hover state; moving off the atom
        // clears it. (The line paints its atoms itself, so it cannot use a
        // div's `.tooltip()`.)
        crate::ui::emote_tip::track_hover(
            prepaint.tooltips.clone(),
            Some(prepaint.hitbox.clone()),
            prepaint.reported_tip.clone(),
            window,
        );

        // Clickable text: links (click opens the URL) and tagged text (e.g.
        // the nickname: click calls `on_tag_click`). Pointer cursor on hover.
        #[derive(Clone, PartialEq)]
        enum Hit {
            Link(SharedString),
            Tag(SharedString),
        }
        let on_tag_click = self.on_tag_click.clone();
        let hits: Vec<(Bounds<Pixels>, Hit)> = prepaint
            .segments
            .iter()
            .filter_map(|seg| {
                if let Some(url) = &seg.link {
                    return Some((seg.bounds, Hit::Link(url.clone())));
                }
                if on_tag_click.is_some()
                    && let Some(tag) = &seg.tag
                {
                    return Some((seg.bounds, Hit::Tag(tag.clone())));
                }
                None
            })
            .collect();
        let mut hits: Vec<(Bounds<Pixels>, Hit)> = hits;
        if on_tag_click.is_some() {
            for atom in &prepaint.atoms {
                if let Some(LineItem::Atom { tag: Some(tag), .. }) = self.items.get(atom.item_ix) {
                    hits.push((atom.bounds, Hit::Tag(tag.clone())));
                }
            }
        }
        if !hits.is_empty() {
            fn hit_at(hits: &[(Bounds<Pixels>, Hit)], pos: Point<Pixels>) -> Option<Hit> {
                hits.iter()
                    .find(|(bounds, _)| bounds.contains(&pos))
                    .map(|(_, hit)| hit.clone())
            }
            let hits = Rc::new(hits);
            let hitbox = prepaint.hitbox.clone();
            let hovered = if hitbox.is_hovered(window) {
                hit_at(&hits, window.mouse_position())
            } else {
                None
            };
            if hovered.is_some() {
                window.set_cursor_style(CursorStyle::PointingHand, &hitbox);
            }
            // Repaint when the hovered target changes so the cursor follows
            // the pointer.
            let mut last_hover = hovered;
            let hitbox_move = hitbox.clone();
            let hits_move = hits.clone();
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                if !phase.bubble() {
                    return;
                }
                let current = if hitbox_move.is_hovered(window) {
                    hit_at(&hits_move, event.position)
                } else {
                    None
                };
                if current != last_hover {
                    last_hover = current;
                    cx.notify(view_id);
                }
            });
            // The click handler runs on mouse down rather than up: by the
            // time the button is released, a text selection drag started on
            // the press has already set a selection, which a click on a
            // nickname after selecting text would otherwise see as the end
            // of a drag and ignore. A press that starts a drag clears the
            // selection and does not trigger this, and a plain click clears
            // any earlier selection on the press before it reaches here.
            let hitbox_click = hitbox.clone();
            let hits_click = hits.clone();
            window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                if !phase.bubble() {
                    return;
                }
                if !matches!(event.button, MouseButton::Left | MouseButton::Middle) {
                    return;
                }
                if !hitbox_click.is_hovered(window) {
                    return;
                }
                let Some(hit) = hit_at(&hits_click, event.position) else {
                    return;
                };
                // Ctrl+Option+click is the chat row's moderation gesture;
                // leave it to the row instead of opening links or tags.
                let mod_click = event.modifiers.control && event.modifiers.alt;
                match hit {
                    Hit::Link(url) => {
                        // Cmd+click is not for opening links.
                        if event.modifiers.platform || mod_click {
                            return;
                        }
                        // A press that starts a text selection (Shift extends
                        // one) must not also open the link.
                        if event.modifiers.shift
                            || gpui_kit::base::TextSelection::has_selection(window, cx)
                        {
                            return;
                        }
                        cx.stop_propagation();
                        cx.open_url(&url);
                    }
                    Hit::Tag(tag) => {
                        if mod_click {
                            return;
                        }
                        // Shift+click can start (or extend) a text selection
                        // drag, so only treat it as a click when nothing is
                        // selected; the tag callback decides what Shift does.
                        if gpui_kit::base::TextSelection::has_selection(window, cx) {
                            return;
                        }
                        if let Some(on_tag_click) = &on_tag_click {
                            cx.stop_propagation();
                            on_tag_click(&tag, event.position, event.modifiers, window, cx);
                        }
                    }
                }
            });
        }
    }
}

/// The text copied for the current selection within this line: the selected
/// parts of the text runs, with the copyable text of the atoms (emote names)
/// between them. An atom is included when the selection runs through it —
/// the nearest text before it is selected to its end and the nearest text
/// after it from its start.
fn selected_copy_text(
    segments: &[(Bounds<Pixels>, &str)],
    ranges: &[Option<Range<usize>>],
    atoms: &[(Bounds<Pixels>, Option<&str>)],
) -> (String, Vec<bool>) {
    enum Piece {
        Text(usize),
        Atom(usize),
    }
    // Reading order: top to bottom, left to right by each piece's centre.
    // Text and atoms in a row differ in height and are centred in the row,
    // so their top edges do not line up; a zero-width overlay is centred on
    // its base emote, so the two share a centre — the base comes first in
    // `atoms` and the sort is stable.
    let mut pieces: Vec<((Pixels, Pixels), Piece)> =
        Vec::with_capacity(segments.len() + atoms.len());
    let centre = |bounds: &Bounds<Pixels>| {
        (
            bounds.origin.y + bounds.size.height / 2.0,
            bounds.origin.x + bounds.size.width / 2.0,
        )
    };
    for (ix, (bounds, _)) in segments.iter().enumerate() {
        pieces.push((centre(bounds), Piece::Text(ix)));
    }
    for (ix, (bounds, _)) in atoms.iter().enumerate() {
        pieces.push((centre(bounds), Piece::Atom(ix)));
    }
    pieces.sort_by_key(|(key, _)| *key);

    let range_of = |ix: &usize| ranges.get(*ix).and_then(|r| r.as_ref());
    let mut out = String::new();
    let mut selected_atoms = vec![false; atoms.len()];
    for (i, (_, piece)) in pieces.iter().enumerate() {
        match piece {
            Piece::Text(ix) => {
                if let Some(range) = range_of(ix) {
                    out.push_str(&segments[*ix].1[range.clone()]);
                }
            }
            Piece::Atom(ix) => {
                let prev = pieces[..i].iter().rev().find_map(|(_, p)| match p {
                    Piece::Text(ix) => Some(*ix),
                    Piece::Atom(_) => None,
                });
                let next = pieces[i + 1..].iter().find_map(|(_, p)| match p {
                    Piece::Text(ix) => Some(*ix),
                    Piece::Atom(_) => None,
                });
                let left_in = prev
                    .is_none_or(|ix| range_of(&ix).is_some_and(|r| r.end == segments[ix].1.len()));
                let right_in = next.is_none_or(|ix| range_of(&ix).is_some_and(|r| r.start == 0));
                let any_selected = prev.is_some_and(|ix| range_of(&ix).is_some())
                    || next.is_some_and(|ix| range_of(&ix).is_some());
                if left_in && right_in && any_selected {
                    selected_atoms[*ix] = true;
                    if let Some(text) = atoms[*ix].1 {
                        out.push_str(text);
                    }
                }
            }
        }
    }
    (out, selected_atoms)
}

pub struct PreparedState {
    handle: TextSelectionHandle,
    copy_text: Rc<RefCell<String>>,
    reported_tip: Rc<RefCell<Option<crate::ui::emote_tip::TipTarget>>>,
    /// The atoms whose tooltips this line owns (see
    /// [`crate::ui::emote_tip`]), in window coordinates.
    tooltips: Rc<Vec<crate::ui::emote_tip::TipTarget>>,
    segments: Vec<PreparedSegment>,
    atoms: Vec<PreparedAtom>,
    hitbox: Hitbox,
}

/// An image atom prepared for painting.
pub struct PreparedAtom {
    /// The index of the `LineItem::Atom` this was prepared from.
    item_ix: usize,
    /// The atom's window-coordinate bounds.
    bounds: Bounds<Pixels>,
    /// Where its image is drawn (see [`RegisteredEmote::drawn`]).
    drawn: Bounds<Pixels>,
    /// The text the atom copies as when selected (an emote's name).
    text: Option<SharedString>,
    kind: PreparedAtomKind,
}

pub enum PreparedAtomKind {
    /// Decoded image data painted by us: animated images step their frames at
    /// the frames' own delays (GPUI's `img` element would request a redraw on
    /// every display frame while any animated image is visible).
    Image(std::sync::Arc<RenderImage>),
    /// Fallback for non-resource image sources: a GPUI `img` element.
    Element(AnyElement),
}

pub(crate) fn animation_epoch() -> std::time::Instant {
    static EPOCH: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    *EPOCH.get_or_init(std::time::Instant::now)
}

/// Grid the animation clock is sampled on: hardly any emote is faster than
/// 50fps, so this grid shows every frame at its native pace while emotes
/// changing at about the same time share a redraw.
const MIN_ANIMATION_INTERVAL: std::time::Duration = std::time::Duration::from_millis(20);

/// The frame to show at `elapsed` since the animation epoch and how long
/// until the next frame is due.
///
/// Sampling is quantised to [`MIN_ANIMATION_INTERVAL`]: `elapsed` is snapped
/// down to a grid so no frame is shown for less than that interval, and the
/// returned wait ends at the first grid boundary that shows another frame.
pub(crate) fn animation_frame(
    data: &RenderImage,
    elapsed: std::time::Duration,
) -> (usize, Option<std::time::Duration>) {
    frame_of(&frame_timeline(data), elapsed)
}

/// [`animation_frame`] in the emote panel, where an animation goes on after its
/// opening and starts with something to see. Unless it is to `animate`, it stays
/// on the first frame that is not empty.
fn panel_animation_frame(
    data: &RenderImage,
    elapsed: std::time::Duration,
    animate: bool,
) -> (usize, Option<std::time::Duration>) {
    let timeline = panel_timeline(data, elapsed.as_nanos());
    if animate {
        frame_of(&timeline, elapsed)
    } else {
        (timeline.first, None)
    }
}

fn frame_of(
    timeline: &FrameTimeline,
    elapsed: std::time::Duration,
) -> (usize, Option<std::time::Duration>) {
    if timeline.total == 0 {
        return (0, None);
    }
    let (frame, until) = timeline.frame(elapsed.as_nanos());
    (
        frame,
        until.map(|until| std::time::Duration::from_nanos(until as u64)),
    )
}

/// The frame of a loop of `delays` (adding up to `total`, not zero) to show at
/// `elapsed`, if it started `skip` into the loop, and the time until the next
/// one; all in nanoseconds.
fn frame_at(delays: &[u128], total: u128, skip: u128, elapsed: u128) -> (usize, u128) {
    let grid = MIN_ANIMATION_INTERVAL.as_nanos();
    let past_grid = elapsed % grid;
    let mut t = (elapsed - past_grid + skip) % total;
    for (i, &d) in delays.iter().enumerate() {
        if t < d {
            // At least one grid step, so the wait is never zero.
            return (i, (d - t).div_ceil(grid) * grid - past_grid);
        }
        t -= d;
    }
    unreachable!("the position is within the loop")
}

/// Per-frame delays of a `RenderImage`, flattened: `delays[i]` is frame `i`'s
/// duration, `total` the loop length. All in nanoseconds.
#[derive(Debug, PartialEq)]
struct FrameTimeline {
    delays: Vec<u128>,
    total: u128,
    /// When it started on the animation clock: 0 outside the emote panel, so
    /// that emotes made to play together do, but for an opening and what goes on
    /// after it.
    start: u128,
    /// The frame it started with: in the emote panel, the first one that is not
    /// empty.
    first: usize,
    /// Whether it is the opening of an animation, which is not repeated.
    opening: bool,
}

impl FrameTimeline {
    fn new(data: &RenderImage) -> Self {
        let delays: Vec<u128> = (0..data.frame_count())
            .map(|i| std::time::Duration::from(data.delay(i)).as_nanos())
            .collect();
        Self {
            total: delays.iter().sum(),
            delays,
            start: 0,
            first: 0,
            opening: false,
        }
    }

    /// The frame to show at `elapsed`, and the time until the next one, if any.
    fn frame(&self, elapsed: u128) -> (usize, Option<u128>) {
        let elapsed = elapsed.saturating_sub(self.start);
        if self.opening && elapsed >= self.total {
            return (self.delays.len() - 1, None);
        }
        let skip = self.delays[..self.first].iter().sum();
        let (frame, until) = frame_at(&self.delays, self.total, skip, elapsed);
        (frame, Some(until))
    }

    /// Goes on at `now` where `opening` is, or was when it ended.
    fn go_on(&mut self, opening: &Self, now: u128) {
        self.start = opening
            .start
            .max(on_grid(now.saturating_sub(opening.total)));
    }
}

/// The last step of the animation clock's grid at `elapsed` nanoseconds.
fn on_grid(elapsed: u128) -> u128 {
    elapsed - elapsed % MIN_ANIMATION_INTERVAL.as_nanos()
}

type Timelines = RefCell<std::collections::HashMap<ImageId, std::rc::Rc<FrameTimeline>>>;

thread_local! {
    /// The timelines by image id. Avoids summing the delays of every animated
    /// emote on every paint.
    static TIMELINES: Timelines = RefCell::default();
    /// Those of whole animations in the emote panel. Apart from the others: the
    /// chat may show the same image.
    static PANEL_TIMELINES: Timelines = RefCell::default();
    /// Those of whole animations in the chat that went on after their opening,
    /// until they come into view again (see [`play_with_others`]).
    static CHAT_TIMELINES: Timelines = RefCell::default();
}

fn set_timeline(data: &RenderImage, timeline: FrameTimeline) -> std::rc::Rc<FrameTimeline> {
    set_timeline_in(&TIMELINES, data, timeline)
}

fn set_timeline_in(
    timelines: &'static std::thread::LocalKey<Timelines>,
    data: &RenderImage,
    timeline: FrameTimeline,
) -> std::rc::Rc<FrameTimeline> {
    let timeline = std::rc::Rc::new(timeline);
    timelines.with_borrow_mut(|timelines| {
        // An image decoded again has a new id: forget the old ones now and
        // then.
        if timelines.len() >= 5000 {
            timelines.clear();
        }
        timelines.insert(data.id, timeline.clone());
    });
    timeline
}

fn frame_timeline(data: &RenderImage) -> std::rc::Rc<FrameTimeline> {
    TIMELINES
        .with_borrow(|timelines| timelines.get(&data.id).cloned())
        .unwrap_or_else(|| set_timeline(data, FrameTimeline::new(data)))
}

/// The timeline of `data` in the emote panel at `now`. Without an opening to go
/// on after, only an animation that starts empty has one of its own.
fn panel_timeline(data: &RenderImage, now: u128) -> std::rc::Rc<FrameTimeline> {
    if let Some(timeline) = PANEL_TIMELINES.with_borrow(|t| t.get(&data.id).cloned()) {
        return timeline;
    }
    let shared = frame_timeline(data);
    if shared.opening {
        return shared;
    }
    let first = crate::images::decoded::empty_frames(data);
    let timeline = FrameTimeline {
        start: if first > 0 { on_grid(now) } else { 0 },
        first,
        ..FrameTimeline::new(data)
    };
    set_timeline_in(&PANEL_TIMELINES, data, timeline)
}

/// The timeline of `data` in the chat.
fn chat_timeline(data: &RenderImage) -> std::rc::Rc<FrameTimeline> {
    CHAT_TIMELINES
        .with_borrow(|timelines| timelines.get(&data.id).cloned())
        .unwrap_or_else(|| frame_timeline(data))
}

/// Lets `whole`, which comes into view in the chat, play on the clock that all
/// emotes share, no matter when its opening started.
pub(crate) fn play_with_others(whole: &RenderImage) {
    CHAT_TIMELINES.with_borrow_mut(|timelines| timelines.remove(&whole.id));
}

/// How long the frames of `data` take together.
pub(crate) fn animation_length(data: &RenderImage) -> std::time::Duration {
    std::time::Duration::from_nanos(frame_timeline(data).total as u64)
}

/// Plays `opening`, the start of an animation, once from now on, or from when it
/// came into view, `waited` ago. So emotes that came into view together play
/// together, unless one took long to decode.
pub(crate) fn play_opening(opening: &RenderImage, waited: std::time::Duration) {
    const SHORT_WAIT: std::time::Duration = std::time::Duration::from_millis(100);
    let mut start = animation_epoch().elapsed();
    if waited < SHORT_WAIT {
        start = start.saturating_sub(waited);
    }
    let timeline = FrameTimeline {
        start: on_grid(start.as_nanos()),
        opening: true,
        ..FrameTimeline::new(opening)
    };
    set_timeline(opening, timeline);
}

/// Lets `opening` go on where `short`, less of the same opening, is.
pub(crate) fn play_opening_on(short: &RenderImage, opening: &RenderImage) {
    let mut timeline = FrameTimeline {
        opening: true,
        ..FrameTimeline::new(opening)
    };
    let now = animation_epoch().elapsed().as_nanos();
    timeline.go_on(&frame_timeline(short), now);
    set_timeline(opening, timeline);
}

/// Lets `whole` go on where its `opening` is, in the emote panel and the chat. An opening
/// leaves out the empty frames at the start.
pub(crate) fn play_on(opening: &RenderImage, whole: &RenderImage) {
    let mut timeline = FrameTimeline {
        first: crate::images::decoded::empty_frames(whole),
        ..FrameTimeline::new(whole)
    };
    let now = animation_epoch().elapsed().as_nanos();
    timeline.go_on(&frame_timeline(opening), now);
    let timeline = set_timeline_in(&PANEL_TIMELINES, whole, timeline);
    CHAT_TIMELINES.with_borrow_mut(|timelines| {
        if timelines.len() >= 5000 {
            timelines.clear();
        }
        timelines.insert(whole.id, timeline);
    });
}

/// Requests a redraw of `view` at `deadline` (one pending timer per view; an
/// earlier deadline replaces a later one).
pub(crate) fn schedule_animation_notify(
    deadline: std::time::Instant,
    view: EntityId,
    cx: &mut App,
) {
    use std::cell::RefCell;
    use std::time::Instant;
    thread_local! {
        static PENDING: RefCell<std::collections::HashMap<EntityId, (Instant, Task<()>)>> =
            RefCell::new(std::collections::HashMap::new());
    }
    let now = Instant::now();
    PENDING.with(|pending| {
        let mut pending = pending.borrow_mut();
        // A timer that fires no later than `deadline` is already pending (one
        // whose deadline already passed may have fired: replace it).
        if let Some((d, _)) = pending.get(&view)
            && *d <= deadline
            && *d > now
        {
            return;
        }
        let delay = deadline.saturating_duration_since(now);
        let task = cx.spawn(async move |cx: &mut AsyncApp| {
            cx.background_executor().timer(delay).await;
            cx.update(|cx| cx.notify(view));
        });
        pending.insert(view, (deadline, task));
    });
}

fn paint_selection(
    layout: &TextLayout,
    range: Range<usize>,
    bounds: Bounds<Pixels>,
    color: Hsla,
    window: &mut Window,
) {
    let (Some(start), Some(end)) = (
        layout.position_for_index(range.start),
        layout.position_for_index(range.end),
    ) else {
        return;
    };
    let line_height = layout.line_height();
    for quad in selection_quad_bounds(start, end, bounds, line_height) {
        window.paint_quad(PaintQuad {
            bounds: quad,
            background: color.into(),
            corner_radii: Corners::default(),
            border_widths: Edges::default(),
            border_color: transparent_black(),
            border_style: BorderStyle::default(),
        });
    }
}

fn selection_quad_bounds(
    start: Point<Pixels>,
    end: Point<Pixels>,
    bounds: Bounds<Pixels>,
    line_height: Pixels,
) -> Vec<Bounds<Pixels>> {
    if start.y == end.y {
        return vec![Bounds::from_corners(
            start,
            Point::new(end.x, end.y + line_height),
        )];
    }

    let mut quads = vec![Bounds::from_corners(
        start,
        Point::new(bounds.right(), start.y + line_height),
    )];
    if end.y > start.y + line_height {
        quads.push(Bounds::from_corners(
            Point::new(bounds.left(), start.y + line_height),
            Point::new(bounds.right(), end.y),
        ));
    }
    quads.push(Bounds::from_corners(
        Point::new(bounds.left(), end.y),
        Point::new(end.x, end.y + line_height),
    ));
    quads
}

#[cfg(test)]
mod tests {

    use gpui_kit::{Bounds, point, px, size};

    fn copy_text_of(
        segments: &[(Bounds<gpui_kit::Pixels>, &str)],
        ranges: &[Option<std::ops::Range<usize>>],
        atoms: &[(Bounds<gpui_kit::Pixels>, Option<&str>)],
    ) -> String {
        super::selected_copy_text(segments, ranges, atoms).0
    }

    fn b(x: f32, y: f32, w: f32, h: f32) -> Bounds<gpui_kit::Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
    }

    #[test]
    fn covered_emotes_are_clipped_at_the_cover() {
        let rect = |x: f32, y: f32, w: f32, h: f32| {
            gpui_kit::Bounds::new(
                gpui_kit::point(gpui_kit::px(x), gpui_kit::px(y)),
                gpui_kit::size(gpui_kit::px(w), gpui_kit::px(h)),
            )
        };
        let list = rect(0.0, 40.0, 300.0, 400.0);
        let bar = rect(0.0, 414.0, 300.0, 26.0);
        assert_eq!(super::clip_above(list, bar), rect(0.0, 40.0, 300.0, 374.0));
        // A list beside the cover keeps its clip.
        let aside = rect(400.0, 40.0, 300.0, 400.0);
        assert_eq!(super::clip_above(aside, bar), aside);
    }

    #[test]
    fn emotes_are_painted_on_all_sides_of_a_strip() {
        let emote = b(100.0, 40.0, 60.0, 40.0);
        let strip = b(120.0, 48.0, 80.0, 24.0);
        let parts = super::clips_around(emote, strip, px(999.0));
        let covers = |x: f32, y: f32| {
            parts
                .iter()
                .filter(|p| p.contains(&point(px(x), px(y))))
                .count()
        };
        // Above, below and beside the strip, and in the corner of its round end.
        for (x, y) in [(150.5, 41.5), (150.5, 78.5), (105.5, 60.5), (120.5, 48.5)] {
            assert_eq!(covers(x, y), 1, "at {x}, {y}");
        }
        // Under the strip, up to the tip of its round end.
        for (x, y) in [(140.5, 48.5), (140.5, 71.5), (121.5, 60.5), (159.5, 60.5)] {
            assert_eq!(covers(x, y), 0, "at {x}, {y}");
        }
        // Nothing is painted outside the emote.
        assert!(parts.iter().all(|part| part.intersect(&emote) == *part));
        // An emote that the strip covers whole is not painted.
        assert!(super::clips_around(b(140.0, 50.0, 20.0, 20.0), strip, px(999.0)).is_empty());
    }

    #[test]
    fn emotes_are_painted_around_the_corners_of_a_card() {
        let b = |x, y, w, h| Bounds::new(point(px(x), px(y)), size(px(w), px(h)));
        let card = b(10.0, 0.0, 200.0, 80.0);
        let around = |emote| super::clips_around(emote, card, px(8.0));
        let shown = |parts: &[Bounds<super::Pixels>], x, y| {
            parts.iter().any(|part| part.contains(&point(px(x), px(y))))
        };
        // Half below the card, at its lower left corner.
        let parts = around(b(10.0, 60.0, 40.0, 40.0));
        assert!(shown(&parts, 30.0, 90.0));
        assert!(shown(&parts, 10.5, 79.5));
        assert!(!shown(&parts, 30.0, 79.5));
        assert!(!shown(&parts, 10.5, 65.0));
        assert!(around(b(20.0, 20.0, 40.0, 40.0)).is_empty());
    }

    #[test]
    fn copy_includes_emote_names_inside_the_selection() {
        // Text is line-height tall and centred; the emote is taller and
        // centred in the same row, so its top edge is above the text's.
        let segments = [
            (b(0., 6., 40., 20.), "hello "),
            (b(80., 6., 40., 20.), " world"),
        ];
        let atoms = [(b(50., 0., 20., 32.), Some("Kappa"))];

        // Fully selected: the emote name is included between the texts.
        assert_eq!(
            copy_text_of(&segments, &[Some(0..6), Some(0..6)], &atoms),
            "hello Kappa world"
        );
        // Selection ends inside the first text: no emote.
        assert_eq!(
            copy_text_of(&segments, &[Some(0..5), None], &atoms),
            "hello"
        );
        // Selection starts at the second text: no emote.
        assert_eq!(
            copy_text_of(&segments, &[None, Some(1..6)], &atoms),
            "world"
        );
        // A selection spanning several lines: atoms between are included.
        let segments = [(b(0., 0., 20., 20.), "a "), (b(0., 32., 20., 20.), "b ")];
        let atoms = [
            (b(10., 0., 20., 20.), Some("One")),
            (b(10., 32., 20., 20.), Some("Two")),
        ];
        assert_eq!(
            copy_text_of(&segments, &[Some(0..2), Some(0..2)], &atoms),
            "a Oneb Two"
        );
        // Atoms without text (badges) add nothing.
        let atoms = [(b(50., 0., 20., 32.), None)];
        assert_eq!(
            copy_text_of(&segments, &[Some(0..2), Some(0..2)], &atoms),
            "a b "
        );
    }

    #[test]
    fn selection_marks_the_covered_atoms() {
        let segments = [
            (b(0., 6., 40., 20.), "hello "),
            (b(80., 6., 40., 20.), " world"),
        ];
        let atoms = [(b(50., 0., 20., 32.), Some("Kappa"))];
        let (_, selected) = super::selected_copy_text(&segments, &[Some(0..6), Some(0..6)], &atoms);
        assert!(selected[0]);
        let (_, selected) = super::selected_copy_text(&segments, &[Some(0..5), None], &atoms);
        assert!(!selected[0]);
    }

    #[test]
    fn copy_keeps_the_space_around_a_zero_width_emote() {
        // "test wires 67 test": wires is an emote, 67 a zero-width overlay
        // (its name carries the leading space the display hid) drawn over it.
        let segments = [
            (b(0., 6., 40., 20.), "test "),
            (b(120., 6., 40., 20.), " test"),
        ];
        let atoms = [
            (b(40., 0., 32., 32.), Some("wires")),
            (b(40., 0., 40., 32.), Some(" 67")),
        ];
        assert_eq!(
            copy_text_of(&segments, &[Some(0..5), Some(0..5)], &atoms),
            "test wires 67 test"
        );
    }

    #[test]
    fn an_animation_goes_on_where_its_opening_is() {
        const MS: u128 = 1_000_000;
        let timeline = |frames: usize, start, opening| super::FrameTimeline {
            delays: vec![100 * MS; frames],
            total: frames as u128 * 100 * MS,
            start,
            first: 0,
            opening,
        };
        let opening = timeline(3, 1000 * MS, true);
        assert_eq!(opening.frame(1000 * MS), (0, Some(100 * MS)));
        assert_eq!(opening.frame(1240 * MS), (2, Some(60 * MS)));
        // It stays on its last frame.
        assert_eq!(opening.frame(5000 * MS), (2, None));

        let mut whole = timeline(10, 0, false);
        whole.go_on(&opening, 1240 * MS);
        assert_eq!(whole.frame(1240 * MS), (2, Some(60 * MS)));
        assert_eq!(whole.frame(2040 * MS), (0, Some(60 * MS)));
        // The opening had ended.
        whole.go_on(&opening, 5000 * MS);
        assert_eq!(whole.frame(5000 * MS), (3, Some(100 * MS)));

        // Its opening left out two empty frames.
        whole.first = 2;
        whole.go_on(&opening, 1240 * MS);
        assert_eq!(whole.frame(1240 * MS), (4, Some(60 * MS)));

        // A longer opening goes on after a short one, and ends too.
        let mut longer = timeline(5, 0, true);
        longer.go_on(&timeline(1, 1000 * MS, true), 3000 * MS);
        assert_eq!(longer.frame(3000 * MS), (1, Some(100 * MS)));
        assert_eq!(longer.frame(9000 * MS), (4, None));
    }

    #[test]
    fn an_animation_goes_on_after_its_opening_until_it_comes_into_view_again() {
        let image = |alphas: &[u8]| {
            let frame = |&alpha: &u8| {
                let buffer = image::RgbaImage::from_pixel(1, 1, image::Rgba([9, 9, 9, alpha]));
                let delay = image::Delay::from_numer_denom_ms(100, 1);
                image::Frame::from_parts(buffer, 0, 0, delay)
            };
            super::RenderImage::new(alphas.iter().map(frame).collect::<Vec<_>>())
        };
        let ms = std::time::Duration::from_millis;
        // Where all emotes play together.
        let in_chat = |data| super::animation_frame(data, ms(1000)).0;
        let in_panel = |data| super::panel_animation_frame(data, ms(1000), true).0;

        // Decoded in the panel, after an opening that began just now.
        let (opening, whole) = (image(&[255]), image(&[255; 7]));
        super::play_opening(&opening, ms(0));
        super::play_on(&opening, &whole);
        assert_eq!(in_chat(&whole), 3);
        let start = super::panel_timeline(&whole, 0).start;
        assert_eq!(start, super::frame_timeline(&opening).start);
        assert_eq!(super::frame_timeline(&whole).start, 0);
        // The chat goes on after the opening too, until the emote comes into view
        // again.
        assert_eq!(super::chat_timeline(&whole).start, start);
        super::play_with_others(&whole);
        assert_eq!(super::chat_timeline(&whole).start, 0);

        // It starts empty: the panel skips that, also while nothing moves.
        let late = image(&[0, 0, 255, 255, 255, 255, 255]);
        assert_eq!((in_chat(&late), in_panel(&late)), (3, 2));
        assert_eq!(super::panel_animation_frame(&late, ms(1300), true).0, 5);
        assert_eq!(super::panel_animation_frame(&late, ms(1300), false).0, 2);
        // Without that, both play it alike.
        let plain = image(&[255; 7]);
        assert_eq!((in_chat(&plain), in_panel(&plain)), (3, 3));
    }

    #[test]
    fn an_emote_redraws_only_when_its_frame_changes() {
        const MS: u128 = 1_000_000;
        // Two frames of 90 ms, on a grid of 20 ms.
        let at = |ms| super::frame_at(&[90 * MS, 90 * MS], 180 * MS, 0, ms * MS);
        assert_eq!(at(0), (0, 100 * MS));
        assert_eq!(at(99), (0, MS));
        assert_eq!(at(100), (1, 80 * MS));
        assert_eq!(at(180), (0, 100 * MS));
        // An emote of 50 frames a second shows every one of them.
        let fast = [20 * MS; 5];
        for i in 0..5 {
            let now = i as u128 * 20 * MS;
            assert_eq!(super::frame_at(&fast, 100 * MS, 0, now), (i, 20 * MS));
        }
        // Following the waits shows every frame, none for less than the grid.
        let delays = [40 * MS, 0, 70 * MS, 20 * MS, 100 * MS];
        let (mut now, mut shown) = (0, Vec::new());
        while now < 10_000 * MS {
            let (frame, wait) = super::frame_at(&delays, 230 * MS, 0, now);
            assert!(wait >= 20 * MS);
            shown.push(frame);
            now += wait;
        }
        for frame in [0, 2, 3, 4] {
            assert!(shown.contains(&frame), "{frame}");
        }
    }

    #[test]
    fn wider_characters_add_their_width_but_no_text() {
        use gpui_kit::LineFragment;
        let mut fragments = Vec::new();
        super::push_text_fragments(&mut fragments, "a éb", |c| match c {
            'é' => px(2.),
            'b' => px(1.),
            _ => px(0.),
        });
        let (mut text, mut extra) = (String::new(), Vec::new());
        for fragment in fragments {
            match fragment {
                LineFragment::Text { text: part } => text.push_str(part),
                LineFragment::Element { width, len_utf8 } => {
                    assert_eq!(len_utf8, 0);
                    extra.push((text.len(), width));
                }
            }
        }
        assert_eq!(text, "a éb");
        assert_eq!(extra, [(2, px(2.)), (4, px(1.))]);
    }

    #[test]
    fn layout_cache_key_tracks_the_font_family() {
        // Switching the UI font family must invalidate a line's cached wrap
        // and shape, or existing messages would stay in the old font.
        let key =
            |family: &str| super::layout_key(&[], px(200.), px(15.), px(20.), 1.0, family.into());
        assert!(key("Apple Chancery") == key("Apple Chancery"));
        assert!(key("Apple Chancery") != key("Helvetica"));
    }

    #[test]
    fn layout_cache_key_tracks_the_text_colour() {
        // The shaped text holds its colour, so a mention would keep the old one
        // when its user's colour becomes known or the setting is changed.
        let key = |color| {
            let items = [super::LineItem::text("@user", color, true)];
            super::layout_key(&items, px(200.), px(15.), px(20.), 1.0, "Helvetica".into())
        };
        assert!(key(gpui_kit::red()) == key(gpui_kit::red()));
        assert!(key(gpui_kit::red()) != key(gpui_kit::blue()));
    }
}
