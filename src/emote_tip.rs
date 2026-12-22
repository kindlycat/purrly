//! Hover tooltips for emotes and emoji: a larger preview image (at its
//! natural pixel size, animated for animated emotes), the name (or
//! `:shortcode:`) and where it comes from (7TV / BetterTTV / FrankerFaceZ /
//! Twitch). The preview image comes from the image disk cache: the larger
//! image when it is cached, else the cached chat image (never waiting on a
//! network download to show).
//!
//! Chat lines paint their atoms themselves and the message box draws emote
//! tokens as inline elements, so neither can use a div's `.tooltip()`. The
//! hovered emote/emoji is instead tracked here ([`set_hovered`]) and the
//! tooltip card is rendered by the emote overlay view above the chat
//! ([`visible`] + [`EmoteTip::card`]), positioned just above the emote.

use std::cell::RefCell;
use std::time::Duration;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::v_flex;
use gpui_kit::*;

use crate::emotes::EmoteSource;

/// What a tooltip describes: an emote (name + source) or an emoji (shortcode
/// + category).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TipKind {
    /// An emote image with its name (what it copies as) and its source, plus
    /// for Twitch emotes the set they come from (`None` for third-party
    /// emotes and when the Twitch set is unknown).
    Emote {
        name: String,
        source: EmoteSource,
        scope: Option<crate::twitch::TwitchEmoteScope>,
    },
    /// A unicode emoji (its primary `:shortcode:` and category).
    Emoji {
        /// The primary shortcode (lowercase, `_`-separated).
        shortcode: String,
        /// The category name (`people-body`, `smileys-emotion`, ...).
        category: String,
    },
}

/// A tooltip's content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmoteTip {
    pub kind: TipKind,
    /// URL of the larger version of the emote's image (shown unscaled at its
    /// native pixel size), if there is one.
    pub image: Option<String>,
    /// The image URL used in chat (the smaller 2x image): the preview's box
    /// takes its expected size from this image's scale until the larger image
    /// has been downloaded.
    pub chat_image: Option<String>,
    /// Pixel dimensions of the chat image (from the emote metadata or the
    /// image file), used for the expected preview size.
    pub aspect: Option<(u32, u32)>,
    /// The preview box's pixel size, known at construction time, so the card
    /// is laid out at its final size on the first frame even before the large
    /// image has been downloaded. `None` when the image is not scaled or the
    /// size cannot be derived (then the box uses the image's natural size).
    pub box_dims: Option<(u32, u32)>,
}

/// Picks the preview image to paint: the larger `large` image when it is on
/// the disk cache (`is_cached`), else the cached chat `chat` image (so the
/// tooltip appears at once from the disk cache while the larger image
/// downloads), else `large` itself (which starts its download).
fn choose_preview_url<'a>(
    large: Option<&'a str>,
    chat: Option<&'a str>,
    is_cached: impl Fn(&str) -> bool,
) -> Option<&'a str> {
    if large.is_some_and(&is_cached) {
        return large;
    }
    match chat {
        Some(chat) if is_cached(chat) => Some(chat),
        _ => large,
    }
}

impl EmoteTip {
    /// A tooltip for an emote named `name` from `source`, showing the larger
    /// image derived from the chat image URL `url`. For Twitch emotes,
    /// `scope` says which Twitch emote set it comes from (global or a
    /// channel), shown as `Twitch Global` / `Twitch <channel>`; it is
    /// ignored for non-Twitch sources.
    pub fn emote_scoped(
        name: impl Into<String>,
        source: EmoteSource,
        scope: Option<crate::twitch::TwitchEmoteScope>,
        url: &str,
    ) -> Self {
        let url = crate::image_cache::animated_url(url);
        let url = url.as_ref();
        Self {
            kind: TipKind::Emote {
                name: name.into(),
                source,
                scope: (source == EmoteSource::Twitch).then_some(scope).flatten(),
            },
            image: Some(larger_emote_url(url)),
            chat_image: Some(url.to_string()),
            aspect: None,
            box_dims: None,
        }
    }

    /// A tooltip for the emoji `emoji` (its primary shortcode and category),
    /// with the image of the variant `tone` in `style` (when there is one).
    pub fn emoji(emoji: &crate::emoji::Emoji, tone: u8, style: crate::emoji::Style) -> Self {
        Self {
            kind: TipKind::Emoji {
                shortcode: emoji.names.first().copied().unwrap_or("").to_string(),
                category: human_category(emoji.category),
            },
            image: crate::emoji::variant_image_url(emoji, tone, style),
            chat_image: None,
            aspect: None,
            box_dims: None,
        }
    }

    /// Sets the chat image's pixel dimensions (`width` x `height`, either
    /// from the emote metadata or 0 when unknown), used to size the preview
    /// box correctly before the larger image has been downloaded.
    pub fn with_aspect(mut self, width: u32, height: u32) -> Self {
        if width > 0 && height > 0 {
            self.aspect = Some((width, height));
        } else {
            // Unknown in the metadata: the chat image itself (already on
            // disk, since the emote is displayed) tells its aspect ratio.
            if let Some(chat) = self.chat_image.as_deref() {
                self.aspect = crate::image_cache::image_dims(chat);
            }
        }
        self.box_dims = self
            .image
            .as_deref()
            .filter(|url| Some(*url) != self.chat_image.as_deref())
            .and_then(|url| expected_preview_dims(url, self.chat_image.as_deref(), self.aspect));
        self
    }

    /// The URL of the image to paint in the card: the larger image when it
    /// is already on the disk cache, otherwise the chat (2x) image when that
    /// is cached (so the card shows at once from disk rather than waiting on
    /// a network download), otherwise the larger image (which starts its
    /// download). `None` when there is no image at all.
    fn preview_url(&self) -> Option<&str> {
        choose_preview_url(
            self.image.as_deref(),
            self.chat_image.as_deref(),
            crate::image_cache::is_cached,
        )
    }

    /// The tooltip title: the emote name (as copied) or `:shortcode:`.
    fn title(&self) -> String {
        match &self.kind {
            TipKind::Emote { name, .. } => name.clone(),
            TipKind::Emoji { shortcode, .. } => format!(":{shortcode}:"),
        }
    }

    /// The secondary line: where it comes from.
    fn source_line(&self) -> String {
        match &self.kind {
            TipKind::Emote { source, scope, .. } => source.label_with_scope(scope.as_ref()),
            TipKind::Emoji { category, .. } => format!("Emoji · {category}"),
        }
    }

    /// The tooltip's content: the preview image above the name and source.
    fn content(&self, cx: &mut App) -> Div {
        let title = self.title();
        let source = self.source_line();
        let image = self.preview_url().map(str::to_string);
        v_flex()
            .gap_2()
            .items_center()
            .child(match image {
                // The preview image is drawn at the image's natural pixel
                // size (not scaled) and animates when the emote is animated.
                Some(url) => div()
                    .flex()
                    .justify_center()
                    .child(Preview::new(
                        Some(&url),
                        self.chat_image.as_deref(),
                        self.aspect,
                        self.box_dims,
                    ))
                    .into_any_element(),
                None => div().into_any_element(),
            })
            .child(
                v_flex()
                    .gap_0p5()
                    .items_center()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(cx.theme().popover_foreground)
                            .child(title),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(source),
                    ),
            )
    }

    /// The tooltip card drawn by the emote overlay above the chat: a popover
    /// panel with generous padding around the preview and the text.
    fn card(self, cx: &mut App) -> Div {
        let theme = cx.theme();
        div()
            .flex()
            .p_3()
            .bg(theme.tokens.popover)
            .text_color(theme.popover_foreground)
            .border_1()
            .border_color(theme.border)
            .rounded(theme.radius)
            .shadow_md()
            .text_sm()
            .child(self.content(cx))
    }
}

/// Turns a category slug (`people-body`) into a readable label
/// (`People & Body`).
fn human_category(slug: &str) -> String {
    if slug.is_empty() {
        return String::new();
    }
    let title = |s: &str| {
        let mut chars = s.chars();
        match chars.next() {
            Some(c) => c.to_uppercase().chain(chars).collect::<String>(),
            None => String::new(),
        }
    };
    slug.split('-')
        .map(title)
        .collect::<Vec<_>>()
        .join(" ")
        .replace("Smileys Emotion", "Smileys & Emotion")
        .replace("People Body", "People & Body")
        .replace("Animals Nature", "Animals & Nature")
        .replace("Food Drink", "Food & Drink")
        .replace("Travel Places", "Travel & Places")
}

/// The URL of the largest version of an emote image, given the (2x) URL used
/// in chat: 7TV serves up to 4x, BetterTTV 3x, FrankerFaceZ 4 and Twitch 3.0.
/// An image with a URL of another shape is shown as-is.
pub fn larger_emote_url(url: &str) -> String {
    if let Some((base, rest)) = url.split_once("/emote/") {
        let (id, file) = match rest.split_once('/') {
            Some((id, file)) => (id, file),
            None => return url.to_string(),
        };
        // 7TV: `<id>/<scale>.webp`; BTTV: `<id>/<scale>.webp` (same shape,
        // different host).
        if let Some(scale) = file.strip_suffix(".webp")
            && matches!(scale, "1x" | "2x" | "3x" | "4x")
        {
            let max = if base.contains("betterttv") {
                "3x"
            } else {
                "4x"
            };
            return format!("{base}/emote/{id}/{max}.webp");
        }
        // FFZ: `<id>/<scale>` or `<id>/animated/<scale>`.
        let (prefix, scale) = match file.rsplit_once('/') {
            Some((prefix, scale)) => (Some(prefix), scale),
            None => (None, file),
        };
        if matches!(scale, "1" | "2" | "3" | "4") && prefix.is_none_or(|p| p == "animated") {
            return match prefix {
                Some(p) => format!("{base}/emote/{id}/{p}/4"),
                None => format!("{base}/emote/{id}/4"),
            };
        }
        return url.to_string();
    }
    // Twitch: `.../emoticons/v2/<id>/<theme>/<scale>` (scale 1.0-3.0).
    if url.starts_with("https://static-cdn.jtvnw.net/emoticons/v2/")
        && let Some((head, scale)) = url.rsplit_once('/')
        && matches!(scale, "1.0" | "2.0" | "3.0")
    {
        return format!("{head}/3.0");
    }
    url.to_string()
}

// ── the preview image ──────────────────────────────────────────────────────

/// Paints the tooltip's preview image at its natural pixel size (never
/// scaled), stepping through an animated image's frames at their own delays
/// like chat lines and the emote panel do.
///
/// Until the larger preview has been downloaded (the chat has only the small
/// 2x image) the box holds the expected size from the CDN metadata, taken
/// from the chat image's aspect ratio, so the card is laid out at its final
/// size from the first frame instead of growing when the image lands.
struct Preview {
    /// The URL whose image is painted; `None` while there is none to paint.
    url: Option<String>,
    /// Size of the box the image is painted in (its natural pixel size; a
    /// placeholder of the final size until the image is available).
    dims: Size<Pixels>,
}

struct PreviewPrepaint {
    data: Option<std::sync::Arc<RenderImage>>,
    frame: usize,
    until: Option<std::time::Duration>,
}

impl Preview {
    /// The preview for the larger `tip_image` URL, placed in a box of the
    /// final size derived from the chat image's `aspect` (dims from the
    /// emote metadata or the chat image itself). `None` when there is no
    /// larger image to show.
    fn new(
        tip_image: Option<&str>,
        chat_image: Option<&str>,
        aspect: Option<(u32, u32)>,
        box_dims: Option<(u32, u32)>,
    ) -> Self {
        let Some(url) = tip_image else {
            return Self {
                url: None,
                dims: size(Pixels::ZERO, Pixels::ZERO),
            };
        };
        // The box's pixel size: the expected size computed when the tip was
        // built (from the chat image's aspect and the two CDN scales), so it
        // does not change when the image arrives; the natural size from the
        // on-disk file as a fallback.
        let dims = box_dims
            .or_else(|| crate::image_cache::image_dims(url))
            .or_else(|| expected_preview_dims(url, chat_image, aspect))
            .filter(|&(w, h)| w > 0 && h > 0)
            .map(|(w, h)| size(px(w as f32), px(h as f32)))
            .unwrap_or_else(|| size(px(16.0), px(16.0)));
        Self {
            url: Some(url.to_string()),
            dims,
        }
    }
}

/// The pixel size a larger emote image (`url`, one of the scaled CDN URLs
/// handled by [`larger_emote_url`]) will have, derived from the chat image
/// `chat_image` and its `aspect` (from emote metadata or the image file).
/// `None` when the scale of either URL is not one the CDNs use.
fn expected_preview_dims(
    url: &str,
    chat_image: Option<&str>,
    aspect: Option<(u32, u32)>,
) -> Option<(u32, u32)> {
    let (w, h) = aspect?;
    let (max_w, max_h) = (w.max(1), h.max(1));
    // The larger image is the same picture at a known multiple of the chat
    // image's scale: 2x chat -> 4x preview is the same size; otherwise scale
    // the aspect box by the ratio of the two scales.
    let preview_scale = emote_url_scale(url)?;
    let chat_scale = chat_image.and_then(emote_url_scale).unwrap_or(2.0);
    let ratio = preview_scale / chat_scale;
    Some((
        (max_w as f32 * ratio).round() as u32,
        (max_h as f32 * ratio).round() as u32,
    ))
}

/// The scale factor in an emote CDN URL (7TV/BTTV `1x`..`4x`, FFZ `/1`..`/4`,
/// Twitch `1.0`..`3.0`), if it has one.
fn emote_url_scale(url: &str) -> Option<f32> {
    if let Some((_, rest)) = url.split_once("/emote/") {
        let (_, file) = rest.split_once('/')?;
        if let Some(scale) = file.strip_suffix(".webp")
            && let Some(n) = scale.strip_suffix('x')
        {
            return n.parse::<f32>().ok();
        }
        // FFZ: `<id>/<scale>` or `<id>/animated/<scale>`.
        let scale = file.rsplit('/').next()?;
        return scale.parse::<f32>().ok();
    }
    if url.starts_with("https://static-cdn.jtvnw.net/emoticons/v2/") {
        let scale = url.rsplit('/').next()?;
        return scale.parse::<f32>().ok();
    }
    None
}

impl Element for Preview {
    type RequestLayoutState = ();
    type PrepaintState = PreviewPrepaint;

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
            size: size(self.dims.width.into(), self.dims.height.into()),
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
        let Some(url) = self.url.as_deref() else {
            return PreviewPrepaint {
                data: None,
                frame: 0,
                until: None,
            };
        };
        let source = crate::image_cache::image_source(url, cx);
        let data = match &source {
            ImageSource::Resource(resource) => {
                crate::image_cache::use_premultiplied(resource, window, cx)
            }
            ImageSource::Render(data) => Some(data.clone()),
            _ => None,
        };
        let Some(data) = data else {
            return PreviewPrepaint {
                data: None,
                frame: 0,
                until: None,
            };
        };
        let animate =
            crate::config::animate_emotes(window.is_window_active()) && !cx.reduce_motion();
        let (frame, until) = if data.frame_count() <= 1 || !animate {
            (0, None)
        } else {
            let now = std::time::Instant::now();
            let elapsed = now.duration_since(crate::chatline::animation_epoch());
            crate::chatline::animation_frame(&data, elapsed)
        };
        PreviewPrepaint {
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
        // The element is sized to the image's natural pixel size; draw it at
        // that size (no scaling) centred in its box.
        let image_bounds = crate::image_cache::padded_bounds(bounds, data.size(prepaint.frame));
        let _ = window.paint_image(
            image_bounds,
            image_bounds,
            Corners::default(),
            data,
            prepaint.frame,
            false,
        );
        if let Some(until) = prepaint.until {
            crate::chatline::schedule_animation_notify(
                std::time::Instant::now() + until,
                window.current_view(),
                cx,
            );
        }
    }
}

// ── hover state ────────────────────────────────────────────────────────────

/// An emote/emoji under the pointer with its window bounds: what the tooltip
/// describes and where it is anchored.
#[derive(Clone)]
pub struct TipTarget {
    pub bounds: Bounds<Pixels>,
    pub tip: EmoteTip,
}

impl TipTarget {
    /// Whether `self` and `other` describe the same hover target (same place,
    /// same tip).
    fn same(&self, other: &TipTarget) -> bool {
        self.bounds == other.bounds && self.tip == other.tip
    }
}

/// Per-window hover state of the emote tooltip. (The app shows one chat
/// panel at a time, so a thread-local keyed by nothing is enough.)
#[derive(Default)]
struct HoverState {
    /// The atom under the pointer as of the last mouse event.
    hovered: Option<TipTarget>,
    /// Whether the tooltip is visible (show delay passed).
    shown: bool,
    /// Pending delayed-show task.
    show_task: Option<Task<()>>,
    /// Pending grace-period task after the pointer left an atom.
    hide_task: Option<Task<()>>,
    /// The card measured and positioned for the current target: drawn at
    /// this place from the very first frame it is shown.
    placed: Option<PlacedTip>,
}

/// How long the pointer must rest on an atom before its tooltip shows.
const SHOW_DELAY: Duration = Duration::from_millis(400);
/// How long after leaving an atom the next one shows its tooltip at once.
const GRACE_PERIOD: Duration = Duration::from_millis(300);
/// Gap between the tooltip and the emote it describes.
const GAP: Pixels = px(6.0);

thread_local! {
    static HOVER: RefCell<HoverState> = RefCell::new(HoverState::default());
}

fn with_hover<R>(f: impl FnOnce(&mut HoverState) -> R) -> R {
    HOVER.with(|cell| f(&mut cell.borrow_mut()))
}

/// Clears the tooltip if `target` is the one currently shown (or waiting to
/// be shown): called when the pointer leaves the atom's line or token, or the
/// window, or a press/scroll happens on it. Leaves another atom's tooltip
/// alone, as several lines' listeners see every mouse event.
pub fn clear_if(target: &TipTarget, window: &mut Window, cx: &mut App) {
    let clear = with_hover(|state| state.hovered.as_ref().is_some_and(|h| h.same(target)));
    if clear {
        set_hovered(None, window, cx);
    }
}

/// Reports the atom under the pointer (or `None`) on a mouse move. Starts the
/// show-delay countdown on entering an atom, hides on leaving and shows at
/// once when switching to another atom within the grace period.
pub fn set_hovered(target: Option<TipTarget>, window: &mut Window, cx: &mut App) {
    with_hover(|state| {
        let same = match (&state.hovered, &target) {
            (Some(a), Some(b)) => a.same(b),
            (None, None) => true,
            _ => false,
        };
        if same {
            return;
        }
        match &target {
            Some(target) => {
                // Switching atoms while the tooltip is up (or right after
                // leaving one) shows the new tooltip at once.
                let quick = state.shown || state.hide_task.is_some();
                state.hovered = Some(target.clone());
                state.hide_task = None;
                state.placed = None;
                if quick {
                    state.shown = true;
                    state.show_task = None;
                } else {
                    state.shown = false;
                    let wanted = target.tip.clone();
                    state.show_task = Some(cx.spawn(async move |cx| {
                        cx.background_executor().timer(SHOW_DELAY).await;
                        with_hover(|state| {
                            if state.hovered.as_ref().is_some_and(|h| h.tip == wanted) {
                                state.shown = true;
                                state.show_task = None;
                            }
                        });
                        cx.update(|cx| cx.refresh_windows());
                    }));
                }
                window.refresh();
            }
            None => {
                state.show_task = None;
                if state.hovered.take().is_some() {
                    state.shown = false;
                    state.placed = None;
                    // Keep the tooltip's "recently visible" grace so moving
                    // back over an atom soon shows it without a delay.
                    state.hide_task = Some(cx.spawn(async move |cx| {
                        cx.background_executor().timer(GRACE_PERIOD).await;
                        with_hover(|state| {
                            state.hide_task = None;
                        });
                        cx.update(|cx| cx.refresh_windows());
                    }));
                    window.refresh();
                }
            }
        }
    });
}

/// Tracks the pointer over a set of tooltip targets (elements that paint
/// themselves and so cannot use a div's `.tooltip()`: chat-line atoms, the
/// emote panel's cells). The hovered target is reported to the shared hover
/// state; leaving it, leaving the window, clicking and scrolling clear it.
/// `hitbox` is the area the targets live in, or `None` when the pointer is
/// inside it by construction. `reported` is the target this owner last
/// reported to [`set_hovered`], kept across frames (the element's retained
/// state, or the panel's field) so one owner only clears its own tooltip:
/// every owner's listeners see every mouse event.
pub fn track_hover(
    targets: std::rc::Rc<Vec<TipTarget>>,
    hitbox: Option<gpui_kit::Hitbox>,
    reported: std::rc::Rc<RefCell<Option<TipTarget>>>,
    window: &mut Window,
) {
    if targets.is_empty() {
        return;
    }
    let same = |a: Option<&TipTarget>, b: Option<&TipTarget>| match (a, b) {
        (Some(a), Some(b)) => a.same(b),
        (None, None) => true,
        _ => false,
    };
    let targets_move = targets.clone();
    let hitbox_move = hitbox.clone();
    let reported_move = reported.clone();
    window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
        if !phase.bubble() {
            return;
        }
        let inside = hitbox_move.as_ref().is_none_or(|h| h.is_hovered(window));
        let target = if inside {
            targets_move
                .iter()
                .find(|t| t.bounds.contains(&event.position))
                .cloned()
        } else {
            None
        };
        let previous = reported_move.borrow().clone();
        if same(previous.as_ref(), target.as_ref()) {
            return;
        }
        *reported_move.borrow_mut() = target.clone();
        match target {
            Some(target) => set_hovered(Some(target), window, cx),
            None => {
                if let Some(previous) = previous {
                    clear_if(&previous, window, cx);
                }
            }
        }
    });
    let clear = move |window: &mut Window, cx: &mut App| {
        let previous = reported.borrow_mut().take();
        if let Some(previous) = previous {
            clear_if(&previous, window, cx);
        }
    };
    let clear_exit = clear.clone();
    window.on_mouse_event(move |_: &MouseExitEvent, phase, window, cx| {
        if phase.bubble() {
            clear_exit(window, cx);
        }
    });
    let clear_down = clear.clone();
    window.on_mouse_event(move |_: &MouseDownEvent, phase, window, cx| {
        if phase.bubble() {
            clear_down(window, cx);
        }
    });
    window.on_mouse_event(move |_: &ScrollEvent, phase, window, cx| {
        if phase.bubble() {
            clear(window, cx);
        }
    });
}

/// Where the tooltip card goes for a given emote and card size: just above
/// the emote (centred on it), or just below it when the card does not fit
/// above the top of the window. Centring is shifted towards the window when
/// the centred card would stick out of the left or right window edge.
fn place(bounds: Bounds<Pixels>, card_size: Size<Pixels>, viewport: Size<Pixels>) -> Placement {
    let above = bounds.top() - card_size.height - GAP;
    // Centre the card on the emote: its left edge is the emote's centre
    // minus half the card width; keep it inside the window.
    let centred = bounds.center().x - card_size.width / 2.0;
    let max_left = (viewport.width - card_size.width).max(px(0.0));
    let left = centred.clamp(px(0.0), max_left);
    let mut bottom = if above >= px(0.0) {
        // Bottom edge `GAP` above the emote's top edge.
        viewport.height - bounds.top() + GAP
    } else {
        // No room above: just below the emote.
        viewport.height - bounds.bottom() - GAP - card_size.height
    };
    // Never let the card stick out of the window (a tall card near the top
    // or bottom edge: shift it inside instead of clipping it).
    let max_bottom = (viewport.height - card_size.height).max(px(0.0));
    bottom = bottom.clamp(px(0.0), max_bottom);
    Placement { left, bottom }
}

/// Positioning of the tooltip card inside the overlay (which spans the
/// window): `left` from the window's left edge and `bottom` from its bottom
/// edge.
struct Placement {
    left: Pixels,
    bottom: Pixels,
}

/// Whether the tooltip's preview image at `url` is ready to be laid out and
/// painted: downloaded to the image cache (so its pixel size is known and the
/// card is measured at its final size) and decoded (so it paints at once).
/// Starts the download/load otherwise; the view is notified when it lands,
/// which re-renders and calls [`visible`] again.
fn preview_ready(url: &str, window: &mut Window, cx: &mut App) -> bool {
    let source = crate::image_cache::image_source(url, cx);
    match &source {
        ImageSource::Resource(resource) => {
            // The asset is registered with this view (`use_asset`), so the
            // asset system notifies it once the load finishes.
            let decoded = window
                .use_asset::<crate::image_cache::PremultipliedLoader>(resource, cx)
                .is_some_and(|r| r.is_ok());
            // The card's box size comes from the cached file's pixel size:
            // without it `Preview` would fall back to a placeholder size and
            // the card would be measured too small (and overflow the window
            // once the real image lands).
            decoded && crate::image_cache::image_dims(url).is_some()
        }
        ImageSource::Render(_) | ImageSource::Image(_) => true,
        ImageSource::Custom(_) => false,
    }
}

/// The tooltip to draw this frame, if it is visible: the tooltip card,
/// centred horizontally on the emote and placed above or below it. `None`
/// until the card has been measured and positioned: the first pass measures
/// the card (without drawing it) and schedules a fresh layout, and the card
/// is only drawn on the next pass, already at its final place, so it never
/// appears in one spot and moves to another.
/// `viewport` is the window's size, the overlay spans the window.
///
/// The card is laid out by the caller's element tree (the emote overlay), so
/// this must be called while rendering/counting/estimating an element — not
/// from a paint pass.
pub fn visible(viewport: Size<Pixels>, window: &mut Window, cx: &mut App) -> Option<AnyElement> {
    let (target_bounds, tip) = with_hover(|state| {
        if !state.shown {
            return None;
        }
        let target = state.hovered.as_ref()?;
        Some((target.bounds, target.tip.clone()))
    })?;
    // The larger (tooltip) image is loaded from the disk cache; when it is
    // not cached yet the card falls back to the cached chat image (see
    // `EmoteTip::preview_url`), so `image_source` on the larger URL here just
    // starts its background download into the disk cache for next time.
    if let Some(large) = tip.image.as_deref() {
        let _ = crate::image_cache::image_source(large, cx);
    }
    // The preview image the card is (or will be) showing: it determines the
    // card's size, so a placement is only valid for the same preview image.
    // Without this, when the larger image finishes downloading and the card
    // switches from the cached chat image to it, the card keeps the smaller
    // card's placement and, near a window edge, sticks out and is clipped.
    let preview = tip.preview_url().map(str::to_string);
    // A placement is only valid for the card of the target it was measured
    // for (the tip content, the emote's position, its visible area and the
    // preview image).
    let cached = with_hover(|state| {
        state
            .placed
            .as_ref()
            .filter(|p| {
                p.tip == tip
                    && p.target == target_bounds
                    && p.viewport == viewport
                    && p.preview == preview
            })
            .map(|p| p.placement())
    });
    // Wait until the preview image is decoded (from the disk cache) before
    // measuring the card: the card's size depends on the image, and measuring
    // it while the image is still loading would place/size it for a
    // placeholder and clip it at the window edge when the real image lands.
    // (Once placed, the cached placement is used directly.)
    if cached.is_none()
        && let Some(url) = preview.as_deref()
        && !preview_ready(url, window, cx)
    {
        return None;
    }
    let placement = match cached {
        Some(placement) => placement,
        None => {
            // Not measured yet: measure the card now and come back on the
            // next layout pass. Nothing is drawn this frame.
            let mut probe = tip.clone().card(cx).into_any_element();
            let size = probe.layout_as_root(gpui_kit::AvailableSpace::min_size(), window, cx);
            let placement = place(target_bounds, size, viewport);
            with_hover(|state| {
                state.placed = Some(PlacedTip {
                    tip: tip.clone(),
                    target: target_bounds,
                    viewport,
                    preview: preview.clone(),
                    left: placement.left,
                    bottom: placement.bottom,
                });
            });
            window.refresh();
            return None;
        }
    };
    Some(
        tip.card(cx)
            .absolute()
            .left(placement.left)
            .bottom(placement.bottom)
            .into_any_element(),
    )
}

/// A measured tooltip card: which tip it is, the emote's bounds it was laid
/// out for, the preview image its size was measured with (the card grows when
/// the larger preview replaces the cached chat image, and must then be placed
/// again or it sticks out of the window at an edge), and where it goes (left
/// and bottom offsets in the overlay).
struct PlacedTip {
    tip: EmoteTip,
    target: Bounds<Pixels>,
    viewport: Size<Pixels>,
    /// The preview image URL the card's size was measured with.
    preview: Option<String>,
    left: Pixels,
    bottom: Pixels,
}

impl PlacedTip {
    fn placement(&self) -> Placement {
        Placement {
            left: self.left,
            bottom: self.bottom,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        EmoteTip, GAP, choose_preview_url, emote_url_scale, expected_preview_dims, human_category,
        place,
    };
    use crate::emotes::EmoteSource;
    use crate::twitch::TwitchEmoteScope;
    use gpui_kit::{Bounds, point, px, size};

    #[test]
    fn tooltip_preview_prefers_the_cached_big_image() {
        let large = "https://cdn.7tv.app/emote/abc/4x.webp";
        let chat = "https://cdn.7tv.app/emote/abc/2x.webp";
        let large_only = |url: &str| url == large;
        let chat_only = |url: &str| url == chat;
        let none = |_: &str| false;
        // The big image is on the disk cache: use it.
        assert_eq!(
            choose_preview_url(Some(large), Some(chat), large_only),
            Some(large)
        );
        // Not cached yet, but the chat (2x) image is: use the cached chat
        // image so the tooltip shows at once from disk.
        assert_eq!(
            choose_preview_url(Some(large), Some(chat), chat_only),
            Some(chat)
        );
        // Neither cached: the large URL (starts its download).
        assert_eq!(
            choose_preview_url(Some(large), Some(chat), none),
            Some(large)
        );
        // No chat image (emoji): only the large/own image.
        assert_eq!(choose_preview_url(Some(large), None, none), Some(large));
        assert_eq!(choose_preview_url(None, Some(chat), chat_only), Some(chat));
        assert_eq!(choose_preview_url(None, None, chat_only), None);
    }

    #[test]
    fn emote_tip_shows_name_and_source() {
        let tip = EmoteTip::emote_scoped(
            "Kappa",
            EmoteSource::Twitch,
            Some(TwitchEmoteScope::Global),
            "https://static-cdn.jtvnw.net/emoticons/v2/25/default/dark/2.0",
        );
        assert_eq!(tip.title(), "Kappa");
        assert_eq!(tip.source_line(), "Twitch Global");
        let tip = EmoteTip::emote_scoped(
            "Kappa7",
            EmoteSource::SevenTv,
            None,
            "https://cdn.7tv.app/emote/1/2x.webp",
        );
        assert_eq!(tip.source_line(), "7TV");
        let tip = EmoteTip::emote_scoped(
            "pepe",
            EmoteSource::Bttv,
            None,
            "https://cdn.betterttv.net/emote/1/2x.webp",
        );
        assert_eq!(tip.source_line(), "BetterTTV");
        let tip = EmoteTip::emote_scoped(
            "pepe",
            EmoteSource::Ffz,
            None,
            "https://cdn.frankerfacez.com/emote/1/2",
        );
        assert_eq!(tip.source_line(), "FrankerFaceZ");
    }

    #[test]
    fn twitch_tip_names_the_channel_or_global_set() {
        let url = "https://static-cdn.jtvnw.net/emoticons/v2/25/default/dark/2.0";
        let tip = EmoteTip::emote_scoped(
            "Kappa",
            EmoteSource::Twitch,
            Some(TwitchEmoteScope::Global),
            url,
        );
        assert_eq!(tip.source_line(), "Twitch Global");
        let tip = EmoteTip::emote_scoped(
            "subhype",
            EmoteSource::Twitch,
            Some(TwitchEmoteScope::Channel("xqc".into())),
            url,
        );
        assert_eq!(tip.source_line(), "Twitch xqc");
        // A Twitch emote whose set is unknown shows the plain source label.
        let tip = EmoteTip::emote_scoped("mystery", EmoteSource::Twitch, None, url);
        assert_eq!(tip.source_line(), "Twitch");
        // The scope is only kept for Twitch emotes: a third-party emote
        // never grows a `Twitch ...` line (nor a dangling scope).
        let tip = EmoteTip::emote_scoped(
            "Kappa7",
            EmoteSource::SevenTv,
            Some(TwitchEmoteScope::Global),
            "https://cdn.7tv.app/emote/1/2x.webp",
        );
        assert_eq!(tip.source_line(), "7TV");
    }

    #[test]
    fn emoji_tip_shows_shortcode_and_category() {
        crate::emoji::ensure_test_catalogue();
        let emoji = crate::emoji::shortcode("point_right").unwrap();
        let tip = EmoteTip::emoji(emoji, 0, crate::emoji::Style::Twitter);
        assert_eq!(tip.title(), ":point_right:");
        assert_eq!(tip.source_line(), "Emoji · Smileys & Emotion");
    }

    #[test]
    fn category_slugs_become_readable() {
        assert_eq!(human_category("smileys-emotion"), "Smileys & Emotion");
        assert_eq!(human_category("people-body"), "People & Body");
        assert_eq!(human_category("food-drink"), "Food & Drink");
        assert_eq!(human_category("objects"), "Objects");
        assert_eq!(human_category(""), "");
    }

    #[test]
    fn preview_size_is_known_before_the_larger_image_lands() {
        // 7TV: a 64x64 2x chat image -> 128x128 4x preview.
        let url = "https://cdn.7tv.app/emote/abc/4x.webp";
        assert_eq!(emote_url_scale(url), Some(4.0));
        assert_eq!(
            emote_url_scale("https://cdn.7tv.app/emote/abc/2x.webp"),
            Some(2.0)
        );
        assert_eq!(
            expected_preview_dims(
                url,
                Some("https://cdn.7tv.app/emote/abc/2x.webp"),
                Some((64, 64))
            ),
            Some((128, 128))
        );
        // A wide emote keeps its aspect.
        assert_eq!(
            expected_preview_dims(
                url,
                Some("https://cdn.7tv.app/emote/abc/2x.webp"),
                Some((80, 40))
            ),
            Some((160, 80))
        );
        // BTTV: 2x chat -> 3x preview (1.5x).
        assert_eq!(
            expected_preview_dims(
                "https://cdn.betterttv.net/emote/x/3x.webp",
                Some("https://cdn.betterttv.net/emote/x/2x.webp"),
                Some((64, 64))
            ),
            Some((96, 96))
        );
        // FFZ animated: `/4` comes from `/2`.
        assert_eq!(
            expected_preview_dims(
                "https://cdn.frankerfacez.com/emote/9/animated/4",
                Some("https://cdn.frankerfacez.com/emote/9/2"),
                Some((28, 28))
            ),
            Some((56, 56))
        );
        // Twitch: 2.0 -> 3.0 (1.5x).
        assert_eq!(
            expected_preview_dims(
                "https://static-cdn.jtvnw.net/emoticons/v2/25/default/dark/3.0",
                Some("https://static-cdn.jtvnw.net/emoticons/v2/25/default/dark/2.0"),
                Some((112, 112))
            ),
            Some((168, 168))
        );
        // Unknown URL shapes and unknown aspect give no guess.
        assert_eq!(
            expected_preview_dims("https://example.com/a.png", None, Some((10, 10))),
            None
        );
        assert_eq!(expected_preview_dims(url, None, None), None);
    }

    #[test]
    fn tooltip_is_centred_but_stays_inside_the_window() {
        let viewport = size(px(800.0), px(600.0));
        let card = size(px(120.0), px(100.0));
        let emote = |cx: f32, top: f32| {
            Bounds::new(point(px(cx - 16.0), px(top)), size(px(32.0), px(32.0)))
        };
        // Plenty of room: centred on the emote, above it.
        let p = place(emote(400.0, 300.0), card, viewport);
        assert_eq!(p.left, px(340.0));
        assert_eq!(p.bottom, px(600.0 - 300.0) + GAP);
        // Close to the left edge: shifted right so the card stays inside.
        let p = place(emote(20.0, 300.0), card, viewport);
        assert_eq!(p.left, px(0.0));
        // Close to the right edge: shifted left so the card stays inside.
        let p = place(emote(790.0, 300.0), card, viewport);
        assert_eq!(p.left, px(800.0 - 120.0));
        // Near the top: the card goes below the emote.
        let p = place(emote(400.0, 20.0), card, viewport);
        assert_eq!(p.left, px(340.0));
        assert_eq!(p.bottom, px(600.0 - (20.0 + 32.0) - 100.0) - GAP);
        // A tall card near the top (below the emote would push it past the
        // window's bottom) is pulled up so its bottom edge sits on the
        // window's bottom edge (`bottom = 0`).
        let tall = size(px(120.0), px(560.0));
        let p = place(emote(400.0, 20.0), tall, viewport);
        assert_eq!(p.bottom, px(0.0));
        // Near the bottom, the card stays inside the bottom edge too.
        let p = place(emote(400.0, 560.0), tall, viewport);
        assert_eq!(p.bottom, px(0.0));
    }

    #[test]
    fn larger_emote_url_picks_each_cdn_max_scale() {
        use super::larger_emote_url;
        assert_eq!(
            larger_emote_url("https://cdn.7tv.app/emote/abc/2x.webp"),
            "https://cdn.7tv.app/emote/abc/4x.webp"
        );
        assert_eq!(
            larger_emote_url("https://cdn.betterttv.net/emote/abc/2x.webp"),
            "https://cdn.betterttv.net/emote/abc/3x.webp"
        );
        assert_eq!(
            larger_emote_url("https://cdn.frankerfacez.com/emote/9/2"),
            "https://cdn.frankerfacez.com/emote/9/4"
        );
        assert_eq!(
            larger_emote_url("https://cdn.frankerfacez.com/emote/9/animated/2"),
            "https://cdn.frankerfacez.com/emote/9/animated/4"
        );
        assert_eq!(
            larger_emote_url("https://static-cdn.jtvnw.net/emoticons/v2/25/default/dark/2.0"),
            "https://static-cdn.jtvnw.net/emoticons/v2/25/default/dark/3.0"
        );
        // Unknown shapes are left as they are.
        assert_eq!(
            larger_emote_url("https://example.com/a.png"),
            "https://example.com/a.png"
        );
    }

    #[test]
    fn emote_tip_carries_the_larger_image() {
        let tip = EmoteTip::emote_scoped(
            "Kappa7",
            EmoteSource::SevenTv,
            None,
            "https://cdn.7tv.app/emote/1/2x.webp",
        );
        assert_eq!(
            tip.image.as_deref(),
            Some("https://cdn.7tv.app/emote/1/4x.webp")
        );
    }
}
