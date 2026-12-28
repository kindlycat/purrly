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
use std::rc::{Rc, Weak};
use std::time::Duration;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::*;

use crate::emotes::EmoteSource;
use crate::emotes::effects::{EffectCode, Effects};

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
    /// Set for the code of an effect: the tooltip shows a random emote without
    /// and with it.
    pub effect: Option<EffectCode>,
    /// The effects on the emote, which the preview shows too.
    pub effects: Effects,
    /// The emotes drawn over this one, from the lowest: shown below it.
    pub over: Vec<EmoteTip>,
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
        let url = crate::images::cache::animated_url(url);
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
            effect: None,
            effects: Effects::default(),
            over: Vec::new(),
        }
    }

    /// An emote to show an effect on, in its size for the chat: the image is
    /// drawn twice, and some effects make it wider.
    pub fn sample(name: &str, source: EmoteSource, url: &str) -> Self {
        let tip = Self::emote_scoped(name, source, None, url);
        Self {
            image: tip.chat_image.clone(),
            ..tip
        }
    }

    /// One tooltip for emotes drawn over each other, given from the lowest.
    pub fn stacked(tips: impl IntoIterator<Item = EmoteTip>) -> Option<Self> {
        let mut tips = tips.into_iter();
        let mut lowest = tips.next()?;
        lowest.over.extend(tips);
        Some(lowest)
    }

    pub fn with_effect(mut self, effect: Option<EffectCode>) -> Self {
        self.effect = effect;
        self
    }

    pub fn with_effects(mut self, effects: Effects) -> Self {
        self.effects = effects;
        self
    }

    /// A tooltip for the emoji `emoji` (its primary shortcode and category),
    /// with the image of the variant `tone` in `style` (when there is one).
    pub fn emoji(
        emoji: &crate::emotes::emoji::Emoji,
        tone: u8,
        style: crate::emotes::emoji::Style,
    ) -> Self {
        Self {
            kind: TipKind::Emoji {
                shortcode: emoji.names.first().copied().unwrap_or("").to_string(),
                category: human_category(emoji.category),
            },
            image: crate::emotes::emoji::variant_image_url(emoji, tone, style),
            chat_image: None,
            aspect: None,
            box_dims: None,
            effect: None,
            effects: Effects::default(),
            over: Vec::new(),
        }
    }

    /// Sets the chat image's pixel dimensions (`width` x `height`, either
    /// from the emote metadata or 0 when unknown), used to size the preview
    /// box correctly before the larger image has been downloaded.
    pub fn with_aspect(mut self, width: u32, height: u32) -> Self {
        // The chat image file (normally on disk, since the emote is
        // displayed) is the exact size; metadata may describe another scale
        // (FFZ reports the 1x size).
        self.aspect = self
            .chat_image
            .as_deref()
            .and_then(crate::images::cache::image_dims)
            .or_else(|| (width > 0 && height > 0).then_some((width, height)));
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
            crate::images::cache::is_cached,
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
            TipKind::Emote { source, .. } if self.effect.is_some() => {
                format!("{} effect", source.label())
            }
            TipKind::Emote { source, scope, .. } => source.label_with_scope(scope.as_ref()),
            TipKind::Emoji { category, .. } => format!("Emoji · {category}"),
        }
    }

    /// How the code of an effect is written with the emote `name`.
    fn usage(&self, effect: EffectCode, name: &str) -> String {
        let code = self.title();
        if effect.effects.has(Effects::JOINED) {
            format!("{name} {code} {name}")
        } else if effect.before {
            format!("{code} {name}")
        } else {
            format!("{name} {code}")
        }
    }

    /// The content for the code of `effect`: the emote `sample`, with its image
    /// at `url`, without and with it.
    fn effect_content(
        &self,
        effect: EffectCode,
        sample: &EmoteTip,
        url: Option<&str>,
        cx: &mut App,
    ) -> Div {
        let effects = effect.effects;
        let image = |effects| {
            let chat_image = sample.chat_image.as_deref();
            Preview::new(url, chat_image, sample.aspect, None).with_effects(effects)
        };
        // This one is about two emotes.
        let joins = effects.has(Effects::JOINED);
        let picture = |effects: Effects, gap: Pixels| {
            h_flex()
                .gap(gap)
                .child(image(effects))
                .children(joins.then(|| image(effects)))
        };
        let pictures = h_flex()
            .gap_3()
            .child(picture(Effects::default(), px(8.0)))
            .child(div().text_color(cx.theme().muted_foreground).child("→"))
            .child(picture(effects, Pixels::ZERO));
        self.captioned(pictures, self.usage(effect, &sample.title()), cx)
    }

    /// The tooltip's content for one emote: its image, at the URL `preview`
    /// and at most `max_height` high, above the name and source.
    fn content(&self, preview: Option<&str>, max_height: Pixels, cx: &mut App) -> Div {
        let picture = match preview {
            // The preview image is drawn at the image's natural pixel
            // size (not scaled) and animates when the emote is animated.
            Some(url) => {
                let chat_image = self.chat_image.as_deref();
                let preview = Preview::new(Some(url), chat_image, self.aspect, self.box_dims);
                let preview = preview.with_effects(self.effects).fit(max_height);
                div().flex().justify_center().child(preview)
            }
            None => div(),
        };
        self.captioned(picture, self.title(), cx)
    }

    /// `picture` above the `title` and where the emote comes from.
    fn captioned(&self, picture: Div, title: String, cx: &mut App) -> Div {
        let source = self.source_line();
        v_flex().gap_2().items_center().child(picture).child(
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
    /// `previews` are the images to show: the emote's own, or that of `sample`
    /// if there is one (the emote to show the effect on), then those of the
    /// emotes over it. `viewport` is the window's size, which a stack of emotes
    /// has to fit in.
    fn card(
        &self,
        previews: &[Option<String>],
        sample: Option<&EmoteTip>,
        viewport: Size<Pixels>,
        cx: &mut App,
    ) -> Div {
        let max_height = max_preview_height(self.over.len() + 1, viewport.height);
        let preview = |ix: usize| previews.get(ix).and_then(Option::as_deref);
        let lowest = match self.effect.zip(sample) {
            Some((effect, sample)) => self.effect_content(effect, sample, preview(0), cx),
            None => self.content(preview(0), max_height, cx),
        };
        let mut content = v_flex().gap_3().items_center().child(lowest);
        for (ix, tip) in self.over.iter().enumerate() {
            content = content.child(tip.content(preview(ix + 1), max_height, cx));
        }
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
            .child(content)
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
    effects: Effects,
}

/// The most that an effect widens an emote to in a tooltip.
const MAX_CHANGED_WIDTH: f32 = 384.0;

/// The room that an emote of a stack takes in a tooltip besides its image: the
/// name, the source and the gaps.
const CAPTION_HEIGHT: Pixels = px(68.0);
/// The least that an image is made smaller to, for a stack to fit in the window.
const MIN_PREVIEW_HEIGHT: Pixels = px(16.0);

/// How high the images of `count` emotes in one tooltip may be. A single one is
/// never made smaller.
fn max_preview_height(count: usize, viewport_height: Pixels) -> Pixels {
    if count <= 1 {
        return Pixels::MAX;
    }
    (viewport_height / count as f32 - CAPTION_HEIGHT).max(MIN_PREVIEW_HEIGHT)
}

struct PreviewPrepaint {
    data: Option<std::sync::Arc<RenderImage>>,
    /// Where it is drawn: larger than the box if an effect moves it.
    drawn: Bounds<Pixels>,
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
                effects: Effects::default(),
            };
        };
        // The box's pixel size: the expected size computed when the tip was
        // built (from the chat image's aspect and the two CDN scales), so it
        // does not change when the image arrives; the natural size from the
        // on-disk file as a fallback.
        let dims = box_dims
            .or_else(|| crate::images::cache::image_dims(url))
            .or_else(|| expected_preview_dims(url, chat_image, aspect))
            .filter(|&(w, h)| w > 0 && h > 0)
            .map(|(w, h)| size(px(w as f32), px(h as f32)))
            .unwrap_or_else(|| size(px(16.0), px(16.0)));
        Self {
            url: Some(url.to_string()),
            dims,
            effects: Effects::default(),
        }
    }

    fn with_effects(mut self, effects: Effects) -> Self {
        let (w, h) = (self.dims.width.as_f32(), self.dims.height.as_f32());
        let (wide, h) = crate::images::effects::size_with(effects, w, h);
        // An emote that an effect makes very wide is drawn smaller.
        let scale = (MAX_CHANGED_WIDTH.max(w) / wide).min(1.0);
        self.dims = size(px(wide * scale), px(h * scale));
        self.effects = effects;
        self
    }

    /// Draws it smaller if it is higher than `max_height`.
    fn fit(mut self, max_height: Pixels) -> Self {
        if self.dims.height > max_height {
            let scale = max_height / self.dims.height;
            self.dims = size(self.dims.width * scale, max_height);
        }
        self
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

/// The size multiplier of an emote CDN URL relative to the 1x image (7TV
/// `1x`..`4x`, BTTV `1x`..`3x`, FFZ `/1`..`/4`, Twitch `1.0`..`3.0`), if it
/// has one. The top BTTV and Twitch scales are four times the 1x size.
fn emote_url_scale(url: &str) -> Option<f32> {
    let scale = emote_url_scale_label(url)?;
    let bttv_or_twitch = url.starts_with("https://cdn.betterttv.net/")
        || url.starts_with("https://static-cdn.jtvnw.net/");
    Some(if bttv_or_twitch && scale == 3.0 {
        4.0
    } else {
        scale
    })
}

/// The number naming the scale in an emote CDN URL.
fn emote_url_scale_label(url: &str) -> Option<f32> {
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
            flex_shrink: 0.0,
            ..Default::default()
        };
        (window.request_layout(style, None, cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let Some(url) = self.url.as_deref() else {
            return PreviewPrepaint {
                data: None,
                drawn: bounds,
                frame: 0,
                until: None,
            };
        };
        let source = crate::images::cache::image_source(url, cx);
        let source = crate::images::effects::with_effects(source, self.effects);
        let mut drawn = bounds;
        let data = match &source {
            ImageSource::Resource(resource) => {
                drawn = crate::images::effects::drawn_bounds(resource, bounds);
                crate::images::decoded::use_padded(resource, window, cx)
            }
            ImageSource::Render(data) => Some(data.clone()),
            _ => None,
        };
        let Some(data) = data else {
            return PreviewPrepaint {
                data: None,
                drawn,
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
            let elapsed = now.duration_since(crate::ui::chatline::animation_epoch());
            crate::ui::chatline::animation_frame(&data, elapsed)
        };
        PreviewPrepaint {
            data: Some(data),
            drawn,
            frame,
            until,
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
        let Some(data) = prepaint.data.clone() else {
            return;
        };
        // The element is sized to the image's natural pixel size; draw it at
        // that size (no scaling) centred in its box.
        let image_bounds =
            crate::images::padding::padded_bounds(prepaint.drawn, data.size(prepaint.frame));
        let _ = window.paint_image(
            image_bounds,
            image_bounds,
            Corners::default(),
            data.clone(),
            prepaint.frame,
            false,
        );
        crate::ui::chatline::release_old_frames(&data, window);
        if let Some(until) = prepaint.until {
            crate::ui::chatline::schedule_animation_notify(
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
///
/// The tooltip flow is: hover → (after the rest delay) readiness → measure →
/// position → show. Nothing is painted until the card has been fully
/// prepared: while the steps run the overlay simply draws no card (it is
/// notified once the image or the delay is ready, which calls
/// [`visible`] again), and the card appears — already at its final size and
/// position — in one go. There is no intermediate "measured but not drawn"
/// frame and no re-positioning after the fact, so nothing can pop in, vanish
/// and pop in again.
#[derive(Default)]
struct HoverState {
    /// The atom under the pointer as of the last mouse event.
    hovered: Option<TipTarget>,
    /// Whether the pointer has rested on `hovered` long enough that its
    /// tooltip may be prepared (the rest delay has passed, or the previous
    /// tooltip was just closed so switching emotes is instant).
    armed: bool,
    /// Alive while the paint that drew `hovered` is still on screen: its mouse
    /// listeners hold the other end (see [`claim`]).
    owner: Weak<()>,
    /// Pending delayed-show task.
    show_task: Option<Task<()>>,
    /// Pending grace-period task after the pointer left an atom.
    hide_task: Option<Task<()>>,
    /// The card measured and positioned for the current target: drawn at
    /// this place from the first frame it is visible.
    placed: Option<PlacedTip>,
    /// The emote that the tooltip of an effect shows it on: another one each
    /// time.
    sample: Option<EmoteTip>,
}

/// Picks a random emote to show an effect on.
type PickSample = Rc<dyn Fn(&App) -> Option<EmoteTip>>;

/// How long the pointer must rest on an atom before its tooltip appears.
const SHOW_DELAY: Duration = Duration::from_millis(400);
/// How long after leaving an atom the next one shows its tooltip at once.
const GRACE_PERIOD: Duration = Duration::from_millis(300);
/// Gap between the tooltip and the emote it describes.
const GAP: Pixels = px(6.0);

thread_local! {
    static HOVER: RefCell<HoverState> = RefCell::new(HoverState::default());
    static PICK_SAMPLE: RefCell<Option<PickSample>> = const { RefCell::new(None) };
    /// The view that draws the tooltip card (the emote overlay): refreshed on
    /// every call to [`visible`], which is the only caller. Hover changes
    /// notify just this view instead of refreshing the whole window (which
    /// would rebuild the cached chat body and its hover listeners).
    static OVERLAY_VIEW: std::cell::Cell<Option<EntityId>> = const { std::cell::Cell::new(None) };
}

/// Sets where the emotes come from that effects are shown on.
pub fn set_samples(pick: impl Fn(&App) -> Option<EmoteTip> + 'static) {
    PICK_SAMPLE.set(Some(Rc::new(pick)));
}

/// The emote to show the hovered effect on, until the pointer leaves it.
fn sample(cx: &App) -> Option<EmoteTip> {
    if let Some(sample) = with_hover(|state| state.sample.clone()) {
        return Some(sample);
    }
    let pick = PICK_SAMPLE.with_borrow(Clone::clone)?;
    let sample = pick(cx);
    with_hover(|state| state.sample = sample.clone());
    sample
}

/// Notifies the tooltip's view that the hover state changed, so it re-renders
/// (and calls [`visible`]) without invalidating the cached chat body.
fn notify_overlay(cx: &mut App) {
    if let Some(view) = OVERLAY_VIEW.with(|v| v.get()) {
        cx.notify(view);
    }
}

/// Public form for the image cache: after a download completes the tooltip
/// overlay must repaint (its card may be waiting for the file), without
/// refreshing the whole window.
pub fn notify_overlay_view(cx: &mut App) {
    notify_overlay(cx);
}

fn with_hover<R>(f: impl FnOnce(&mut HoverState) -> R) -> R {
    HOVER.with(|cell| f(&mut cell.borrow_mut()))
}

/// Clears the tooltip if `target` is the one currently shown (or waiting to
/// be shown): called when the pointer leaves the atom's line or token, or the
/// window, or a press/scroll happens on it. Leaves another atom's tooltip
/// alone, as several lines' listeners see every mouse event.
pub fn clear_if(target: &TipTarget, cx: &mut App) {
    let clear = with_hover(|state| state.hovered.as_ref().is_some_and(|h| h.same(target)));
    if clear {
        set_hovered(None, cx);
    }
}

/// Ties the tooltip to what is being painted: call while painting anything
/// that can be hovered for one, with `draws` telling whether the hovered
/// target is among it.
///
/// A tooltip nobody claims is dropped after the frame (see [`drop_orphan`]):
/// its atom is gone (a panel closed, the tab changed, the message was sent) or
/// moved, and no mouse event would report that. The claim is held by a mouse
/// listener because GPUI keeps those exactly as long as the paint is on
/// screen, including the frames where a cached view is reused unpainted.
///
/// Returns the handle of this paint, for a hover reported by its listeners.
fn claim(draws: impl Fn(&TipTarget) -> bool, window: &mut Window) -> Rc<()> {
    let owner = Rc::new(());
    with_hover(|state| {
        if state.hovered.as_ref().is_some_and(&draws) {
            state.owner = Rc::downgrade(&owner);
        }
    });
    let held = owner.clone();
    window.on_mouse_event(move |_: &MouseExitEvent, _, _, _| {
        let _ = &held;
    });
    owner
}

/// Drops the tooltip of `target` if, with the frame now drawn, nothing on
/// screen claims it.
fn drop_orphan(target: &TipTarget, cx: &mut App) {
    let dropped = with_hover(|state| {
        let orphan = state.hovered.as_ref().is_some_and(|h| h.same(target))
            && state.owner.strong_count() == 0;
        if orphan {
            *state = HoverState::default();
        }
        orphan
    });
    if dropped {
        notify_overlay(cx);
    }
}

/// Reports the atom under the pointer (or `None`) on a mouse move. Hovering a
/// new atom starts the rest delay (or arms it at once when the tooltip was
/// just showing another atom); leaving hides it and starts the grace period.
pub fn set_hovered(target: Option<TipTarget>, cx: &mut App) {
    with_hover(|state| {
        let same = match (&state.hovered, &target) {
            (Some(a), Some(b)) => a.same(b),
            (None, None) => true,
            _ => false,
        };
        if same {
            return;
        }
        state.sample = None;
        match &target {
            Some(target) => {
                // Switching atoms while the tooltip is up (or right after
                // leaving one) starts preparing immediately; otherwise the
                // rest delay runs.
                let quick = state.placed.is_some() || state.hide_task.is_some();
                state.hovered = Some(target.clone());
                state.hide_task = None;
                state.placed = None;
                state.armed = quick;
                notify_overlay(cx);
                if quick {
                    state.show_task = None;
                } else {
                    let wanted = target.tip.clone();
                    state.show_task = Some(cx.spawn(async move |cx| {
                        cx.background_executor().timer(SHOW_DELAY).await;
                        with_hover(|state| {
                            if state.hovered.as_ref().is_some_and(|h| h.tip == wanted) {
                                state.armed = true;
                                state.show_task = None;
                            }
                        });
                        cx.update(notify_overlay);
                    }));
                }
            }
            None => {
                state.armed = false;
                state.show_task = None;
                state.placed = None;
                notify_overlay(cx);
                if state.hovered.take().is_some() {
                    // Keep the tooltip's "recently visible" grace so moving
                    // back over an atom soon shows it without a delay.
                    state.hide_task = Some(cx.spawn(async move |cx| {
                        cx.background_executor().timer(GRACE_PERIOD).await;
                        with_hover(|state| {
                            state.hide_task = None;
                        });
                        cx.update(notify_overlay);
                    }));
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
    let owner = claim(|h| targets.iter().any(|t| t.same(h)), window);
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
        // A dropped tooltip is no longer in the shared state: report its
        // target again.
        let dropped = target.is_some() && with_hover(|state| state.hovered.is_none());
        if same(previous.as_ref(), target.as_ref()) && !dropped {
            return;
        }
        *reported_move.borrow_mut() = target.clone();
        match target {
            Some(target) => {
                set_hovered(Some(target), cx);
                with_hover(|state| state.owner = Rc::downgrade(&owner));
            }
            None => {
                if let Some(previous) = previous {
                    clear_if(&previous, cx);
                }
            }
        }
    });
    let clear = move |cx: &mut App| {
        let previous = reported.borrow_mut().take();
        if let Some(previous) = previous {
            clear_if(&previous, cx);
        }
    };
    let clear_exit = clear.clone();
    window.on_mouse_event(move |_: &MouseExitEvent, phase, _, cx| {
        if phase.bubble() {
            clear_exit(cx);
        }
    });
    let clear_down = clear.clone();
    window.on_mouse_event(move |_: &MouseDownEvent, phase, _, cx| {
        if phase.bubble() {
            clear_down(cx);
        }
    });
    window.on_mouse_event(move |_: &ScrollEvent, phase, _, cx| {
        if phase.bubble() {
            clear(cx);
        }
    });
}

/// [`track_hover`] for an element that keeps nothing between frames: one target,
/// already reported if its tooltip is the one that is up.
pub fn track_single(target: TipTarget, hitbox: gpui_kit::Hitbox, window: &mut Window) {
    let reported = with_hover(|state| state.hovered.clone()).filter(|h| h.same(&target));
    track_hover(
        Rc::new(vec![target]),
        Some(hitbox),
        Rc::new(RefCell::new(reported)),
        window,
    );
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
/// With `effects`, also with them applied.
fn preview_ready(url: &str, effects: Effects, window: &mut Window, cx: &mut App) -> bool {
    let source = crate::images::cache::image_source(url, cx);
    match &source {
        ImageSource::Resource(resource) => {
            // The asset is registered with this view (`use_padded`), so the
            // asset system notifies it once the load finishes.
            let decoded = crate::images::decoded::use_padded(resource, window, cx).is_some();
            // The card's box size comes from the cached file's pixel size:
            // without it `Preview` would fall back to a placeholder size and
            // the card would be measured too small (and overflow the window
            // once the real image lands).
            let changed = match crate::images::effects::with_effects(source.clone(), effects) {
                ImageSource::Resource(changed) => {
                    changed == *resource
                        || crate::images::decoded::use_padded(&changed, window, cx).is_some()
                }
                _ => true,
            };
            decoded && changed && crate::images::cache::image_dims(url).is_some()
        }
        ImageSource::Render(_) | ImageSource::Image(_) => true,
        ImageSource::Custom(_) => false,
    }
}

/// The tooltip to draw this frame, if it is visible: the tooltip card,
/// centred horizontally on the emote and placed above or below it.
///
/// The tooltip is prepared before it is ever drawn: the preview image is
/// downloaded to the disk cache and decoded, the card is measured at its
/// final size, and its position is computed. `None` is returned while any of
/// those steps is still pending, so the card never appears at a placeholder
/// size or place and then moves. The overlay is notified when the image
/// finishes decoding (and by the rest-delay timer), which calls this again.
///
/// `viewport` is the window's size, the overlay spans the window.
///
/// The card is laid out by the caller's element tree (the emote overlay), so
/// this must be called while rendering/counting/estimating an element — not
/// from a paint pass.
pub fn visible(viewport: Size<Pixels>, window: &mut Window, cx: &mut App) -> Option<AnyElement> {
    OVERLAY_VIEW.with(|v| v.set(Some(window.current_view())));
    // Once this frame is painted, check that something still draws the atom.
    if let Some(target) = with_hover(|state| state.hovered.clone()) {
        window.on_next_frame(move |_, cx| drop_orphan(&target, cx));
    }
    // Hover: the pointer must have rested on the atom long enough (armed).
    let (target_bounds, tip) = with_hover(|state| {
        if !state.armed {
            return None;
        }
        let target = state.hovered.as_ref()?;
        Some((target.bounds, target.tip.clone()))
    })?;
    // Emote panel tips are built without dimensions (a set can hold thousands
    // of emotes), so size the preview box now: otherwise the card is laid out
    // for the chat image and resizes when the larger one lands.
    let tip = if tip.aspect.is_none() && tip.chat_image.is_some() {
        tip.with_aspect(0, 0)
    } else {
        tip
    };
    // What the preview shows: the emote, or the one an effect is shown on.
    let sample = tip.effect.and_then(|_| sample(cx));
    let effect = tip.effect.filter(|_| sample.is_some());
    let effects = effect.map_or(tip.effects, |effect| effect.effects);
    let shown = sample.as_ref().unwrap_or(&tip);
    let shown: Vec<(&EmoteTip, Effects)> = std::iter::once((shown, effects))
        .chain(tip.over.iter().map(|over| (over, over.effects)))
        .collect();
    // Download: the larger (tooltip) image is served from the disk cache; if
    // it is not cached yet the card falls back to the cached chat image (see
    // `EmoteTip::preview_url`), so `image_source` on the larger URL here just
    // starts its background download into the disk cache for next time.
    for large in shown.iter().filter_map(|(shown, _)| shown.image.as_deref()) {
        let _ = crate::images::cache::image_source(large, cx);
    }
    // The preferred preview images: the big (4x/3x) image once it is on disk,
    // else the chat (2x) image, else the big URL (which starts its download).
    let wanted: Vec<Option<String>> = shown
        .iter()
        .map(|(shown, _)| shown.preview_url().map(str::to_string))
        .collect();
    // The placement already on screen for this same target (if any) — it was
    // measured for `placed.previews`, which may be the 2x image while the big
    // one is still decoding. Reusing it keeps the card visible across that
    // swap instead of hiding it for the frames the decode takes.
    let existing = with_hover(|state| {
        state
            .placed
            .as_ref()
            .filter(|p| p.tip == tip && p.target == target_bounds && p.viewport == viewport)
            .map(|p| (p.placement(), p.previews.clone()))
    });
    // The previews to show this frame: the wanted ones if they can all be
    // decoded, else those already placed (still loading a replacement), else
    // the wanted ones (measured once their decodes land).
    let mut wanted_ready = true;
    for (url, (_, effects)) in wanted.iter().zip(&shown) {
        // Asked for each one, so that they all load at once.
        wanted_ready &= url
            .as_deref()
            .is_some_and(|url| preview_ready(url, *effects, window, cx));
    }
    let showing: Vec<Option<String>> = if wanted_ready {
        wanted
    } else {
        match &existing {
            // Keep the previews already on screen while a replacement
            // decodes; the asset notification re-runs this once it lands.
            Some((_, placed_previews)) => placed_previews.clone(),
            // Nothing on screen yet: wait for the images before measuring.
            None => return None,
        }
    };
    let matched = existing
        .as_ref()
        .filter(|(_, placed_previews)| *placed_previews == showing)
        .map(|(placement, _)| Placement {
            left: placement.left,
            bottom: placement.bottom,
        });
    let placement = match matched {
        Some(placement) => placement,
        None => {
            // Not measured for this preview (first show, or the preview
            // swapped to the decoded big image): measure the card and compute
            // where it goes, then draw it right here — the measurement and
            // this frame's card are the same element, so there is no hidden
            // in-between frame.
            let card = tip.card(&showing, sample.as_ref(), viewport, cx);
            let mut probe = card.into_any_element();
            let size = probe.layout_as_root(gpui_kit::AvailableSpace::min_size(), window, cx);
            let placement = place(target_bounds, size, viewport);
            with_hover(|state| {
                state.placed = Some(PlacedTip {
                    tip: tip.clone(),
                    target: target_bounds,
                    viewport,
                    previews: showing.clone(),
                    left: placement.left,
                    bottom: placement.bottom,
                });
            });
            placement
        }
    };
    // Show: the card has been measured and positioned; draw it there with the
    // preview it was measured for.
    Some(
        tip.card(&showing, sample.as_ref(), viewport, cx)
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
    /// The preview image URLs the card's size was measured with.
    previews: Vec<Option<String>>,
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
        EffectCode, Effects, EmoteTip, GAP, choose_preview_url, emote_url_scale,
        expected_preview_dims, human_category, max_preview_height, place,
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
    fn a_stack_has_its_emotes_from_the_lowest() {
        let tip = |name: &str| {
            let url = "https://cdn.7tv.app/emote/1/2x.webp";
            EmoteTip::emote_scoped(name, EmoteSource::SevenTv, None, url)
        };
        assert_eq!(EmoteTip::stacked([]), None);
        assert_eq!(EmoteTip::stacked([tip("a")]), Some(tip("a")));
        let stack = EmoteTip::stacked([tip("a"), tip("b"), tip("c")]).unwrap();
        assert_eq!(stack.title(), "a");
        assert_eq!(stack.over, [tip("b"), tip("c")]);
    }

    #[test]
    fn only_a_stack_is_made_smaller_to_fit() {
        assert!(max_preview_height(1, px(100.0)) > px(1000.0));
        assert_eq!(max_preview_height(2, px(800.0)), px(332.0));
        assert_eq!(max_preview_height(50, px(800.0)), px(16.0));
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
    fn an_effect_tip_tells_where_to_write_the_code() {
        let url = "https://cdn.betterttv.net/emote/1/2x.webp";
        let title = |code: &str, source, before| {
            let effect = EffectCode {
                effects: Effects::FLIP_X,
                before,
                paid: false,
            };
            let tip = EmoteTip::emote_scoped(code, source, None, url).with_effect(Some(effect));
            (tip.usage(effect, "Kappa"), tip.source_line())
        };
        assert_eq!(
            title("h!", EmoteSource::Bttv, true),
            ("h! Kappa".to_string(), "BetterTTV effect".to_string())
        );
        assert_eq!(
            title("ffzX", EmoteSource::Ffz, false),
            ("Kappa ffzX".to_string(), "FrankerFaceZ effect".to_string())
        );
        let effect = EffectCode {
            effects: Effects::JOINED,
            before: true,
            paid: false,
        };
        let tip = EmoteTip::emote_scoped("z!", EmoteSource::Bttv, None, url);
        assert_eq!(tip.usage(effect, "Kappa"), "Kappa z! Kappa");
        // An emote for an effect is shown in its chat size.
        let sample = EmoteTip::sample("Kappa", EmoteSource::Bttv, url);
        assert_eq!(sample.image.as_deref(), Some(url));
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
        crate::emotes::emoji::ensure_test_catalogue();
        let emoji = crate::emotes::emoji::shortcode("point_right").unwrap();
        let tip = EmoteTip::emoji(emoji, 0, crate::emotes::emoji::Style::Twitter);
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
        // BTTV: 3x is four times 1x, so twice the 2x chat image.
        assert_eq!(
            expected_preview_dims(
                "https://cdn.betterttv.net/emote/x/3x.webp",
                Some("https://cdn.betterttv.net/emote/x/2x.webp"),
                Some((64, 64))
            ),
            Some((128, 128))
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
        // Twitch: 3.0 is four times 1.0, so twice the 2.0 chat image.
        assert_eq!(
            expected_preview_dims(
                "https://static-cdn.jtvnw.net/emoticons/v2/25/default/dark/3.0",
                Some("https://static-cdn.jtvnw.net/emoticons/v2/25/default/dark/2.0"),
                Some((112, 112))
            ),
            Some((224, 224))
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
