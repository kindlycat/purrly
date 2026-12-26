//! Emote, emoji and mention tokens inside the message box.

use gpui::prelude::FluentBuilder as _;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::input::{InlineTokenSpan, TextareaState};
use gpui_kit::*;

use super::App;
use super::contrast::name_on;
use crate::chat::Fragment;
use crate::emotes::effects::Effects;
use crate::twitch::{EmoteRegistry, KnownEmote};
use crate::ui::emote_image::{Animate, EmoteImage};

/// The tooltip for a message-box token: an emoji token's shortcode and
/// category, or an emote token's name and source (from the emotes of
/// `input`). Mentions and other tokens have none.
fn token_tip(
    id: &str,
    text: &str,
    input: &Entity<TextareaState>,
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
    // An emote token: its text is the emote's name, with the codes of the effects
    // on it.
    let app = weak.upgrade()?;
    let this = app.read(cx);
    let registry = this.emotes_in(input, cx)?;
    let user_id = this.config.user_id.as_deref().unwrap_or_default();
    let (known, effects) = token_emote(text, user_id, registry)?;
    let (source, scope) = (known.source, known.scope.clone());
    let name = text.trim().to_string();
    let tip = crate::ui::emote_tip::EmoteTip::emote_scoped(name, source, scope, &known.url());
    Some(
        tip.with_effect(known.effect)
            .with_effects(effects)
            .with_aspect(0, 0),
    )
}

/// The emote or code that a token with this text stands for, and the effects on
/// it.
fn token_emote<'a>(
    text: &str,
    user_id: &str,
    registry: &'a EmoteRegistry,
) -> Option<(&'a KnownEmote, Effects)> {
    if let Some(known) = registry.get(text) {
        return Some((known, Effects::default()));
    }
    let emotes = crate::chat::text_emotes(text, user_id, registry);
    let [Fragment::Emote { name, effects, .. }] = emotes.as_slice() else {
        return None;
    };
    Some((registry.get(name)?, *effects))
}

/// An invisible layer over a message-box emote or emoji token that shows its
/// tooltip while the pointer is on it.
fn token_tip_area(tip: Option<crate::ui::emote_tip::EmoteTip>) -> impl IntoElement {
    canvas(
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        move |bounds, hitbox, window, _| {
            if let Some(tip) = tip {
                let target = crate::ui::emote_tip::TipTarget { bounds, tip };
                crate::ui::emote_tip::track_single(target, hitbox, window);
            }
        },
    )
    .absolute()
    .inset_0()
}

/// Draws an inline token of `input`, the message box or the answer to a whisper,
/// whose images `animate` moves: an emote token (id/text is the
/// emote name, with the codes of its effects) draws the emote image with these
/// effects at the input's line height; a mention
/// token (id `mention:<name>`, text `@name`) draws the text in the user's
/// chat colour, as mentions are drawn in chat. Other tokens get the default
/// look.
pub(super) fn render_input_token(
    ctx: &gpui_kit::component::input::InlineTokenContext,
    input: &Entity<TextareaState>,
    animate: Animate,
    weak: &WeakEntity<App>,
    cx: &mut gpui_kit::App,
) -> AnyElement {
    use gpui_kit::component::input::InputToken;
    let line_height = ctx.line_height();
    if let Some(name) = ctx.token().id().strip_prefix("mention:") {
        return render_mention_token(ctx, name, weak, cx);
    }
    let tip = token_tip(ctx.token().id(), ctx.token().text(), input, weak, cx);
    // An emoji token (`emoji:<code>` or `emoji:<code>:<tone>`): drawn as its
    // set image (or its glyph in the native style), one line tall.
    if let Some(rest) = ctx.token().id().strip_prefix("emoji:") {
        return render_emoji_token(ctx, rest, tip, animate, cx);
    }
    let Some(EmoteToken {
        base,
        overlays,
        overlay_only,
    }) = EmoteToken::new(ctx, input, weak, cx)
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
                .child(emote_img(&base, animate, cx)),
        )
        .child(token_tip_area(tip))
        .children(overlays.iter().map(|overlay| {
            div()
                .absolute()
                .top(px((f32::from(line_height) - overlay.height).max(0.0)))
                .left(lx(overlay.width))
                .child(emote_img(overlay, animate, cx).on_top())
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
        let colors = cx.theme().colors;
        Some(name_on(
            color,
            crate::ui::style::content_bg(&colors),
            crate::ui::style::raised_bg(&colors),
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
    animate: Animate,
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
        Some(url) => EmoteImage::new(
            crate::images::cache::image_source(&url, cx),
            gpui_kit::size(px(size), px(size)),
            animate,
        )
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
        .child(token_tip_area(tip))
        .into_any_element()
}

struct TokenImage {
    url: String,
    effects: Effects,
    width: f32,
    height: f32,
}

/// Which emote image(s) this token draws, and how: a zero-width emote
/// that follows an emote overlays it, like in a chat line. The base
/// emote draws the overlays on top of it (the overlay token itself draws
/// nothing), with its slot widened to the widest of them so nothing
/// spills over neighbouring text.
struct EmoteToken {
    base: TokenImage,
    overlays: Vec<TokenImage>,
    /// The token is itself an overlay, drawn by its base emote's token.
    overlay_only: bool,
}

impl EmoteToken {
    /// `None` when the token names no emote that can be written in `input`.
    fn new(
        ctx: &gpui_kit::component::input::InlineTokenContext,
        input: &Entity<TextareaState>,
        weak: &WeakEntity<App>,
        cx: &gpui_kit::App,
    ) -> Option<Self> {
        let app = weak.upgrade()?;
        let this = app.read(cx);
        let registry = this.emotes_in(input, cx)?;
        let line_height_f = f32::from(ctx.line_height());
        let user_id = this.config.user_id.as_deref().unwrap_or_default();
        let emote_image = |known: &KnownEmote, effects: Effects| -> Option<TokenImage> {
            let url = known.url().into_owned();
            if url.is_empty() {
                return None;
            }
            let (w, h) = known.dims().unwrap_or((0, 0));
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
            let (width, height) = crate::images::effects::size_with(effects, width, height);
            Some(TokenImage {
                url,
                effects,
                width,
                height,
            })
        };
        let (known, effects) = token_emote(ctx.token().text(), user_id, registry)?;
        let mut current = emote_image(known, effects)?;

        let input = input.read(cx);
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
            let emote =
                |span: &InlineTokenSpan| token_emote(span.token().text(), user_id, registry);
            if !emote(span).is_some_and(|(known, _)| known.zero_width) {
                return false;
            }
            let prev = &spans[i - 1];
            if prev.token().id().strip_prefix("mention:").is_some() {
                return false;
            }
            if !emote(prev).is_some_and(|(known, _)| known.effect.is_none()) {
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
            j += 1;
        }
        // An effect after an overlay is also one on what is below it.
        if j > ix + 1 {
            let end = spans[j - 1].range().end;
            let together = text.get(range.start..end).unwrap_or_default();
            let mut images = crate::chat::text_emotes(together, user_id, registry)
                .into_iter()
                .filter_map(|fragment| match fragment {
                    Fragment::Emote { name, effects, .. } => {
                        emote_image(registry.get(&name)?, effects)
                    }
                    _ => None,
                });
            if let Some(base) = images.next() {
                current = base;
            }
            overlays.extend(images);
        }
        Some(Self {
            base: current,
            overlays,
            overlay_only: false,
        })
    }
}

/// The image fills its box, which is at most a line tall and has the emote's
/// aspect ratio.
fn emote_img(image: &TokenImage, animate: Animate, cx: &mut gpui_kit::App) -> EmoteImage {
    let source = crate::images::cache::image_source(&image.url, cx);
    EmoteImage::new(
        crate::images::effects::with_effects(source, image.effects),
        size(px(image.width), px(image.height)),
        animate,
    )
}
