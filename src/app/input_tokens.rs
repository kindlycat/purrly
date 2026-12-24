//! Emote, emoji and mention tokens inside the message box.

use gpui::prelude::FluentBuilder as _;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::*;

use super::App;
use super::contrast::readable_on;

/// The tooltip for a message-box token: an emoji token's shortcode and
/// category, or an emote token's name and source (from the active tab's
/// registry). Mentions and other tokens have none.
fn token_tip(
    id: &str,
    text: &str,
    weak: &WeakEntity<App>,
    cx: &mut gpui_kit::App,
) -> Option<crate::ui::emote_tip::EmoteTip> {
    if id.starts_with("mention:") {
        return None;
    }
    // An emoji token (`emoji:<code>` or `emoji:<code>:<tone>`).
    if let Some(rest) = id.strip_prefix("emoji:") {
        let (code, tone) = match rest.split_once(':') {
            Some((code, tone)) => (code, tone.parse::<u8>().unwrap_or(0)),
            None => (rest, crate::config::settings().emoji_tone),
        };
        let emoji = crate::emotes::emoji::by_code(code)?;
        let style = crate::emotes::emoji::Style::from_key(&crate::config::settings().emoji_style);
        return Some(crate::ui::emote_tip::EmoteTip::emoji(emoji, tone, style));
    }
    // An emote token: its id/text are the emote name.
    let name = text.to_string();
    let app = weak.upgrade()?;
    let this = app.read(cx);
    let tab = this.tabs.get(this.active)?.read(cx);
    let registry = &tab.registry;
    let emote = registry.by_name.get(&name)?;
    let source = registry
        .source_of(&name)
        .unwrap_or(crate::emotes::EmoteSource::Twitch);
    let scope = registry.twitch_scope_of(&name).cloned();
    let url = crate::images::cache::animated_url(&emote.images.url_2x);
    Some(crate::ui::emote_tip::EmoteTip::emote_scoped(name, source, scope, &url).with_aspect(0, 0))
}

/// Reports a message-box token under the pointer to the shared emote tooltip
/// state (`emote_tip`), which the emote overlay paints during prepaint.
pub(super) fn input_token_hover(
    weak: &WeakEntity<App>,
    event: &gpui_kit::component::input::InlineTokenHoverEvent,
    window: &mut Window,
    cx: &mut gpui_kit::App,
) {
    let Some(tip) = token_tip(event.token().id(), event.token().text(), weak, cx) else {
        return;
    };
    let target = crate::ui::emote_tip::TipTarget {
        bounds: event.bounds(),
        tip,
    };
    if event.is_hovered() {
        crate::ui::emote_tip::set_hovered(Some(target), window, cx);
    } else {
        // Leaving a token: clear its tooltip (only if it is the one shown).
        crate::ui::emote_tip::clear_if(&target, window, cx);
    }
}

/// An invisible layer over a message-box emote or emoji token that keeps its
/// tooltip up for as long as the token is drawn (see `emote_tip::claim`).
fn token_tip_claim(tip: Option<crate::ui::emote_tip::EmoteTip>) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _cx| {
            crate::ui::emote_tip::claim(
                |target| Some(&target.tip) == tip.as_ref() && target.bounds.intersects(&bounds),
                window,
            );
        },
    )
    .absolute()
    .inset_0()
}

/// Draws an inline token in the message box: an emote token (id/text is the
/// emote name) draws the emote image at the input's line height; a mention
/// token (id `mention:<name>`, text `@name`) draws the text in the user's
/// chat colour, as mentions are drawn in chat. Other tokens get the default
/// look.
pub(super) fn render_input_token(
    ctx: &gpui_kit::component::input::InlineTokenContext,
    weak: &WeakEntity<App>,
    cx: &mut gpui_kit::App,
) -> AnyElement {
    use gpui_kit::component::input::InputToken;
    let line_height = ctx.line_height();
    if let Some(name) = ctx.token().id().strip_prefix("mention:") {
        return render_mention_token(ctx, name, weak, cx);
    }
    let tip = token_tip(ctx.token().id(), ctx.token().text(), weak, cx);
    // An emoji token (`emoji:<code>` or `emoji:<code>:<tone>`): drawn as its
    // set image (or its glyph in the native style), one line tall.
    if let Some(rest) = ctx.token().id().strip_prefix("emoji:") {
        return render_emoji_token(ctx, rest, tip, cx);
    }
    let Some(EmoteToken {
        base,
        overlays,
        overlay_only,
    }) = EmoteToken::new(ctx, weak, cx)
    else {
        return InputToken::new(ctx).into_any_element();
    };
    let selected = ctx.is_selected();
    if overlay_only {
        // The overlay is drawn over its base emote (which follows it in
        // token order); this token only holds the place in the text.
        return div()
            .id(("input-emote-overlay", ctx.range().start))
            .h(line_height)
            .w(px(0.0))
            .into_any_element();
    }
    // The slot is as wide as the widest of the base and its overlays; each is
    // centred in it (so overlays centre on the base), as in chat lines.
    let slot = overlays
        .iter()
        .fold(base.width, |w, o| w.max(o.width))
        .max(1.0);
    let lx = |w: f32| px((slot - w) / 2.0);
    div()
        .id(("input-emote-token", ctx.range().start))
        .relative()
        .h(line_height)
        .w(px(slot))
        .rounded(cx.theme().radius)
        .when(selected, |el| el.bg(cx.theme().selection))
        .child(
            div()
                .absolute()
                .top(px((f32::from(line_height) - base.height).max(0.0)))
                .left(lx(base.width))
                // An element id is needed for animated emotes: GPUI keeps the
                // current frame in the element's state across frames.
                .child(emote_img(&base, ("input-emote-img", ctx.range().start), cx)),
        )
        .child(token_tip_claim(tip))
        .children(overlays.iter().enumerate().map(|(k, overlay)| {
            div()
                .absolute()
                .top(px((f32::from(line_height) - overlay.height).max(0.0)))
                .left(lx(overlay.width))
                .child(emote_img(
                    overlay,
                    ("input-emote-overlay-img", ctx.range().start + k + 1),
                    cx,
                ))
        }))
        .into_any_element()
}

/// A mention: its text, in the user's chat colour.
fn render_mention_token(
    ctx: &gpui_kit::component::input::InlineTokenContext,
    name: &str,
    weak: &WeakEntity<App>,
    cx: &mut gpui_kit::App,
) -> AnyElement {
    let name = name.to_lowercase();
    let color = weak.upgrade().and_then(|app| {
        // Like chat lines, mentioning colours follow the
        // `mention_username_colors` setting.
        if !crate::config::settings().mention_username_colors {
            return None;
        }
        let this = app.read(cx);
        let tab = this.tabs.get(this.active)?.read(cx);
        let hex = tab.user_colors.get(&name)?;
        let color = crate::chat::parse_color(hex)?;
        Some(readable_on(
            color,
            crate::ui::style::raised_bg(&cx.theme().colors),
        ))
    });
    let selected = ctx.is_selected();
    div()
        .id(("input-mention-token", ctx.range().start))
        .flex()
        .items_center()
        .h(ctx.line_height())
        .rounded(cx.theme().radius)
        .font_weight(gpui_kit::FontWeight::BOLD)
        .when_some(color, |el, c| el.text_color(c))
        .when(selected, |el| el.bg(cx.theme().selection))
        .child(ctx.token().text().to_string())
        .into_any_element()
}

/// An emoji, from the `<code>` or `<code>:<tone>` in its token's id.
fn render_emoji_token(
    ctx: &gpui_kit::component::input::InlineTokenContext,
    rest: &str,
    tip: Option<crate::ui::emote_tip::EmoteTip>,
    cx: &mut gpui_kit::App,
) -> AnyElement {
    let line_height = ctx.line_height();
    let (code, tone) = match rest.split_once(':') {
        Some((code, tone)) => (code, tone.parse::<u8>().unwrap_or(0)),
        None => (rest, crate::config::settings().emoji_tone),
    };
    let emoji = crate::emotes::emoji::by_code(code);
    let glyph = emoji
        .map(|e| crate::emotes::emoji::resolve_glyph(e, tone))
        .unwrap_or_else(|| crate::emotes::emoji::glyph(code));
    let style = crate::emotes::emoji::Style::from_key(&crate::config::settings().emoji_style);
    let url = emoji.and_then(|e| crate::emotes::emoji::variant_image_url(e, tone, style));
    let selected = ctx.is_selected();
    let size = f32::from(line_height).max(12.0);
    let inner: AnyElement = match url {
        Some(url) => gpui::img(crate::images::cache::image_source(&url, cx))
            .id(("input-emoji-img", ctx.range().start))
            .w(px(size))
            .h(px(size))
            .object_fit(gpui_kit::ObjectFit::Contain)
            .into_any_element(),
        None => div().text_size(px(size)).child(glyph).into_any_element(),
    };
    div()
        .id(("input-emoji-token", ctx.range().start))
        .relative()
        .flex()
        .items_center()
        .justify_center()
        .h(line_height)
        .w(px(size))
        .rounded(cx.theme().radius)
        .when(selected, |el| el.bg(cx.theme().selection))
        .child(inner)
        .child(token_tip_claim(tip))
        .into_any_element()
}

struct EmoteImage {
    url: String,
    width: f32,
    height: f32,
}

/// Which emote image(s) this token draws, and how: a zero-width emote
/// that follows an emote overlays it, like in a chat line. The base
/// emote draws the overlays on top of it (the overlay token itself draws
/// nothing), with its slot widened to the widest of them so nothing
/// spills over neighbouring text.
struct EmoteToken {
    base: EmoteImage,
    overlays: Vec<EmoteImage>,
    /// The token is itself an overlay, drawn by its base emote's token.
    overlay_only: bool,
}

impl EmoteToken {
    /// `None` when the token names no emote of the active tab.
    fn new(
        ctx: &gpui_kit::component::input::InlineTokenContext,
        weak: &WeakEntity<App>,
        cx: &gpui_kit::App,
    ) -> Option<Self> {
        let app = weak.upgrade()?;
        let this = app.read(cx);
        let tab = this.tabs.get(this.active)?.read(cx);
        let registry = &tab.registry;
        let line_height_f = f32::from(ctx.line_height());
        let emote_image = |name: &str| -> Option<EmoteImage> {
            let emote = registry.by_name.get(name)?;
            let raw = &emote.images.url_2x;
            if raw.is_empty() {
                return None;
            }
            let url = crate::images::cache::animated_url(raw).into_owned();
            let (w, h) = registry.emote_dims(name).unwrap_or((0, 0));
            // Natural pixel height, capped at the line height (smaller
            // emotes are not upscaled), keeping the aspect ratio.
            let height = if h > 0 {
                (h as f32).min(line_height_f)
            } else {
                line_height_f
            };
            let width = if w > 0 && h > 0 {
                height * w as f32 / h as f32
            } else {
                height
            };
            Some(EmoteImage { url, width, height })
        };
        let name = ctx.token().text().to_string();
        let current = emote_image(&name)?;

        let input = this.message_input.read(cx);
        let spans = input.tokens();
        let text = input.value().to_string();
        let range = ctx.range();
        let ix = spans.iter().position(|s| s.range() == range)?;
        // A token is an overlay when it is a zero-width emote and the token
        // right before it is an emote (with only whitespace between them).
        let is_overlay = |i: usize| -> bool {
            if i == 0 {
                return false;
            }
            let span = &spans[i];
            let name = span.token().text();
            if !registry.zero_width.contains(name.as_ref()) {
                return false;
            }
            let prev = &spans[i - 1];
            if prev.token().id().strip_prefix("mention:").is_some() {
                return false;
            }
            let prev_name = prev.token().text();
            if !registry.by_name.contains_key(prev_name.as_ref()) {
                return false;
            }
            let between = prev.range().end.min(text.len())..span.range().start.min(text.len());
            between.start <= between.end
                && text
                    .get(between)
                    .is_some_and(|s| s.chars().all(char::is_whitespace))
        };
        if is_overlay(ix) {
            // Drawn by the base emote's token: take no space of its own.
            return Some(Self {
                base: current,
                overlays: Vec::new(),
                overlay_only: true,
            });
        }
        // Consecutive overlay tokens following this emote are drawn over it.
        let mut overlays = Vec::new();
        let mut j = ix + 1;
        while j < spans.len() && is_overlay(j) {
            if let Some(image) = emote_image(spans[j].token().text()) {
                overlays.push(image);
            }
            j += 1;
        }
        Some(Self {
            base: current,
            overlays,
            overlay_only: false,
        })
    }
}

fn emote_img(
    image: &EmoteImage,
    id: (&'static str, usize),
    cx: &mut gpui_kit::App,
) -> gpui::Stateful<gpui::Img> {
    // Explicit size: the box is exactly one line tall (the token slot),
    // sized from the emote's aspect ratio, so the image never exceeds it.
    gpui::img(crate::images::cache::image_source(&image.url, cx))
        .id(id)
        .w(px(image.width))
        .h(px(image.height))
        .object_fit(gpui_kit::ObjectFit::Contain)
}
