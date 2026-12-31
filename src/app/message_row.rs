//! Rendering one chat message.

use gpui::prelude::FluentBuilder as _;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::theme::ThemeColor;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::*;

use super::chat_view::{AutoModActionFn, ChatHandlers, ChatRowStyles, LineRow, OnThreadFn};
use super::contrast::{name_on, readable_on};
use super::live_events::AutoModAction;
use super::moderation::ModTarget;
use crate::chat::{self, Fragment, ReplyTarget};
use crate::config;
use crate::images::preview::Found;
use crate::ui::scrolling::Scrolling;
use crate::ui::style::{self, BLOCK_RADIUS, PILL};
use crate::ui::theme;

/// A Twitch clip preview card: the thumbnail with the clip's title,
/// "<streamer> playing <game>" and "Clipped <date> by <user> – <num> views"
/// to its right, on a rounded panel as wide as the message. It is the clip `n` of
/// the message `ix`.
fn render_clip_card(
    (ix, n): (usize, usize),
    clip: &crate::images::preview::ClipInfo,
    card_bg: Hsla,
    external_emotes: bool,
    cx: &mut gpui_kit::App,
) -> AnyElement {
    let colors = cx.theme().colors;
    let text_color = readable_on(colors.foreground, card_bg);
    let muted_color = readable_on(colors.muted_foreground, card_bg);
    let (w, h) = crate::images::preview::CLIP_THUMBNAIL_SIZE;
    let thumbnail = crate::ui::chatline::LineItem::Atom {
        source: crate::images::cache::image_source(&clip.thumbnail_url, cx),
        width: px(w),
        height: px(h),
        overlay: false,
        text: None,
        tag: None,
        tooltip: None,
    };
    let views = match clip.view_count {
        1 => "1 view".to_string(),
        n => format!("{n} views"),
    };
    let date = crate::images::preview::format_date(&clip.created_at);
    let meta = h_flex()
        .gap_1()
        .child(
            div()
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .child(clip.broadcaster.clone()),
        )
        .when(!clip.game.is_empty(), |el| {
            el.child(
                div()
                    .text_color(muted_color)
                    .child(format!("playing {}", clip.game)),
            )
        });
    h_flex()
        .mt(px(5.0))
        .w_full()
        .items_center()
        .gap_3()
        .p_2()
        .bg(card_bg)
        .rounded(BLOCK_RADIUS)
        .child(
            crate::ui::chatline::ChatLine::new(
                ElementId::Name(format!("chat-clip-thumb-{ix}-{n}").into()),
                vec![thumbnail],
            )
            .external_emotes(external_emotes)
            .rounded_atoms(px(6.0)),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .text_sm()
                .text_color(text_color)
                .child(
                    div()
                        .line_height(relative(1.5))
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .child(clip.title.clone()),
                )
                .child(meta.line_height(relative(1.5)))
                .child(
                    div()
                        .line_height(relative(1.5))
                        .text_color(muted_color)
                        .child(format!("Clipped {date} by {} – {views}", clip.creator)),
                ),
        )
        .into_any_element()
}

/// Builds the inline items of a message row — badges, the coloured nickname
/// and the message fragments (mentions, links, emotes) — with text colours
/// adjusted to stay readable on `row_bg`. Shared by the chat list and the
/// reply-to-mention autocomplete popup.
pub(super) fn line_items(
    row: &LineRow,
    row_bg: Hsla,
    user_colors: &std::collections::HashMap<String, String>,
    link_color: Hsla,
    cx: &mut gpui_kit::App,
) -> Vec<crate::ui::chatline::LineItem> {
    use crate::ui::chatline::LineItem;
    // Message text uses the theme's foreground (the "Text" colour in the
    // Theme settings), kept readable on the row background.
    let text_color = readable_on(cx.theme().colors.foreground, row_bg);
    let link_color = readable_on(link_color, row_bg);
    let chat_bg = style::content_bg(&cx.theme().colors);
    let name_color = name_on(
        row.color
            .as_deref()
            .and_then(chat::parse_color)
            .unwrap_or(gpui::hsla(0.0, 0.0, 0.7, 1.0)),
        chat_bg,
        row_bg,
    );

    let mut items: Vec<LineItem> = Vec::new();
    // The message's time of day in the configured format, muted grey,
    // before the badges.
    let timestamp_format =
        crate::chat::TimestampFormat::from_key(&config::settings().timestamp_format);
    if row.ts != 0 && timestamp_format != crate::chat::TimestampFormat::Disabled {
        let time_color = readable_on(cx.theme().colors.muted_foreground, row_bg);
        // Plain proportional text: no fixed column.
        items.push(LineItem::Text {
            text: format!("{} ", chat::format_time_with(row.ts, timestamp_format)).into(),
            color: time_color,
            bold: false,
            tabular: true,
            link: None,
            tag: None,
        });
    }
    if row.system {
        // A moderation notice: muted, no name prefix, no badges.
        let muted = readable_on(gpui::hsla(0.0, 0.0, 0.55, 1.0), row_bg);
        items.push(LineItem::text(row.text.clone(), muted, false));
        return items;
    }
    // An event without a message (a raid, a gift): only its description.
    if let Some(event) = &row.event
        && row.text.is_empty()
    {
        items.push(LineItem::text(event.clone(), text_color, false));
        return items;
    }
    for url in &row.badges {
        items.push(LineItem::Atom {
            source: crate::images::cache::image_source(url, cx),
            width: px(18.0),
            height: px(18.0),
            overlay: false,
            text: None,
            tag: None,
            tooltip: None,
        });
    }
    // `/me` actions have no colon after the name and are coloured like the
    // name (the whole message is the sender's emote).
    let message_color = if row.action { name_color } else { text_color };
    // The sender's name is clickable: clicking it inserts a mention of them
    // into the message box at the cursor (the tag `name:<name>` carries the message id and text for Shift+click, which starts a
    // reply, and is handled by `on_name_click`). The `: ` (or space for `/me`)
    // after it is separate so only the name itself is clickable.
    let name_style = chat::NameStyle::current();
    if row.login.is_empty() {
        let separator = if row.action { " " } else { ": " };
        let name = format!("{}{separator}", row.display_name);
        items.push(LineItem::text(name, name_color, true));
    } else {
        items.push(LineItem::Text {
            text: name_style.full(&row.display_name, &row.login).into(),
            color: name_color,
            bold: true,
            tabular: false,
            link: None,
            // The short name (with its original casing) is what gets
            // mentioned when the name is clicked; the message id and body
            // follow (separated by `\u{1f}`, which cannot occur in chat
            // text) for Shift+click to reply.
            tag: Some(
                format!(
                    "name:{}\u{1f}{}\u{1f}{}",
                    name_style.short(&row.display_name, &row.login),
                    row.id,
                    row.text
                )
                .into(),
            ),
        });
        items.push(LineItem::text(
            if row.action { " " } else { ": " },
            name_color,
            true,
        ));
    }
    // Blocked terms of a held AutoMod message are highlighted in red.
    let (blocked, blocked_color) = match &row.automod {
        Some(automod) if !automod.blocked.is_empty() => (
            automod.blocked.clone(),
            Some(readable_on(cx.theme().colors.red, row_bg)),
        ),
        _ => (Vec::new(), None),
    };
    push_fragments(
        &mut items,
        &row.fragments,
        message_color,
        link_color,
        user_colors,
        row_bg,
        &blocked,
        blocked_color,
        cx,
    );
    items
}

/// Builds the inline items of a text outside the chat, in `color` on `bg`.
pub(super) fn fragment_items(
    fragments: &[Fragment],
    color: Hsla,
    bg: Hsla,
    cx: &mut gpui_kit::App,
) -> Vec<crate::ui::chatline::LineItem> {
    let link_color = readable_on(cx.theme().colors.link, bg);
    let user_colors = Default::default();
    let mut items = Vec::new();
    push_fragments(
        &mut items,
        fragments,
        color,
        link_color,
        &user_colors,
        bg,
        &[],
        None,
        cx,
    );
    items
}

/// Splits `text` into runs of plain text and the occurrences of any of
/// `terms` (case-insensitive), marking the matched runs `true`.
fn split_highlighted(text: &str, terms: &[String]) -> Vec<(String, bool)> {
    let chars: Vec<char> = text.chars().collect();
    let terms: Vec<Vec<char>> = terms
        .iter()
        .filter(|t| !t.is_empty())
        .map(|t| t.chars().collect())
        .collect();
    let mut out: Vec<(String, bool)> = Vec::new();
    let mut plain = String::new();
    let mut i = 0;
    while i < chars.len() {
        // The longest one: a term may be the start of another.
        let matched = terms
            .iter()
            .map(|term| term.len())
            .zip(&terms)
            .filter(|(len, term)| {
                i + len <= chars.len()
                    && (0..*len).all(|k| chars[i + k].to_lowercase().eq(term[k].to_lowercase()))
            })
            .map(|(len, _)| len)
            .max();
        match matched {
            Some(len) => {
                if !plain.is_empty() {
                    out.push((std::mem::take(&mut plain), false));
                }
                out.push((chars[i..i + len].iter().collect(), true));
                i += len;
            }
            None => {
                plain.push(chars[i]);
                i += 1;
            }
        }
    }
    if !plain.is_empty() {
        out.push((plain, false));
    }
    if out.is_empty() && !text.is_empty() {
        out.push((text.to_string(), false));
    }
    out
}

/// Adds a message's fragments (text, links, mentions, emotes) as inline
/// items; mentions take the mentioned user's chat colour.
#[allow(clippy::too_many_arguments)]
fn push_fragments(
    items: &mut Vec<crate::ui::chatline::LineItem>,
    fragments: &[Fragment],
    message_color: Hsla,
    link_color: Hsla,
    user_colors: &std::collections::HashMap<String, String>,
    row_bg: Hsla,
    blocked: &[String],
    blocked_color: Option<Hsla>,
    cx: &mut gpui_kit::App,
) {
    use crate::ui::chatline::LineItem;
    // Blocked terms (and links) of an AutoMod hold are highlighted.
    let highlight = blocked_color.filter(|_| !blocked.is_empty());
    let push_text = |items: &mut Vec<LineItem>, text: &str, color, link: Option<SharedString>| {
        let pieces = match highlight {
            Some(_) => split_highlighted(text, blocked),
            None => vec![(text.to_string(), false)],
        };
        for (piece, hit) in pieces {
            items.push(LineItem::Text {
                text: piece.into(),
                color: highlight.filter(|_| hit).unwrap_or(color),
                bold: hit,
                tabular: false,
                link: link.clone(),
                tag: None,
            });
        }
    };
    let chat_bg = style::content_bg(&cx.theme().colors);
    for frag in fragments {
        match frag {
            Fragment::Text(t) => push_text(items, t, message_color, None),
            Fragment::Link { url, text } => {
                push_text(items, text, link_color, Some(url.clone().into()));
            }
            Fragment::Mention { text, login } => {
                // An @mention is shown bold in the mentioned user's chat
                // colour when that user has been seen in chat (unless the
                // setting turns that off); otherwise it keeps the ordinary
                // message text colour.
                let color = if crate::config::settings().mention_username_colors {
                    user_colors
                        .get(login)
                        .and_then(|c| chat::parse_color(c))
                        .map(|c| name_on(c, chat_bg, row_bg))
                        .unwrap_or(message_color)
                } else {
                    message_color
                };
                items.push(LineItem::text(text.clone(), color, true));
            }
            Fragment::Emote {
                name,
                text,
                url,
                width,
                height,
                zero_width,
                source: source_kind,
                scope,
                effects,
                effect,
            } => {
                // Twitch does not tell the size of an emote: it is known once
                // the image is there, which may be after the message.
                let (width, height) = if *width > 0 && *height > 0 {
                    (*width, *height)
                } else {
                    crate::images::cache::image_dims(url).unwrap_or((0, 0))
                };
                // Emotes display at their natural pixel height, capped at
                // 32px (upscaling smaller ones), keeping their aspect ratio.
                let (w, h) = if width > 0 && height > 0 {
                    let h = (height as f32).min(32.0);
                    (h * width as f32 / height as f32, h)
                } else {
                    (32.0, 32.0)
                };
                let (w, h) = crate::images::effects::size_with(*effects, w, h);
                // Without an image URL, or when its image is not available
                // locally yet / never downloaded (e.g. the emote set could not
                // be fetched because of connection problems), show the emote's
                // plain name as text instead of an empty atom, with the codes of
                // its effects.
                if let Some(source) = crate::images::cache::ready_source(url, cx) {
                    items.push(LineItem::Atom {
                        source: crate::images::effects::with_effects(source, *effects),
                        width: px(w),
                        height: px(h),
                        overlay: *zero_width,
                        text: Some(text.clone().into()),
                        tag: None,
                        tooltip: Some(
                            crate::ui::emote_tip::EmoteTip::emote_scoped(
                                if effects.is_empty() {
                                    name.clone()
                                } else {
                                    text.trim().to_string()
                                },
                                *source_kind,
                                scope.clone(),
                                url,
                            )
                            .with_effect(*effect)
                            .with_effects(*effects)
                            .with_aspect(width, height),
                        ),
                    })
                } else {
                    items.push(LineItem::text(text.clone(), message_color, false))
                }
            }
            Fragment::Emoji { code, tone } => {
                let Some(emoji) = crate::emotes::emoji::by_code(code) else {
                    items.push(LineItem::text(
                        crate::emotes::emoji::glyph(code),
                        message_color,
                        false,
                    ));
                    continue;
                };
                let glyph = crate::emotes::emoji::resolve_glyph(emoji, *tone);
                let style =
                    crate::emotes::emoji::Style::from_key(&crate::config::settings().emoji_style);
                // Native style (or an emoji without an image): draw the
                // unicode glyph as text, like the emote panel does.
                let Some(url) = crate::emotes::emoji::variant_image_url(emoji, *tone, style) else {
                    items.push(LineItem::text(glyph, message_color, false));
                    continue;
                };
                if let Some(source) = crate::images::cache::ready_source(&url, cx) {
                    // Emoji images are square and drawn at 1.5× the chat font
                    // size (the FFZ convention), so they scale with the text.
                    let h = (crate::config::settings().font_size * 1.5).max(8.0);
                    items.push(LineItem::Atom {
                        source,
                        width: px(h),
                        height: px(h),
                        overlay: false,
                        text: Some(glyph.into()),
                        tag: None,
                        tooltip: Some(crate::ui::emote_tip::EmoteTip::emoji(emoji, *tone, style)),
                    })
                } else {
                    // Until the image lands (or if it never does), fall back
                    // to the glyph so the message is readable.
                    items.push(LineItem::text(glyph, message_color, false));
                }
            }
        }
    }
}

/// The theme/settings-derived colours and toggles a chat row is rendered
/// with. Computed once per row, shared by the headers, the message and the
/// row background so they cannot drift apart.
struct RowStyle {
    /// The background painted behind the message text (base background with
    /// any highlight blended in); used to keep text colours readable.
    row_bg: Hsla,
    /// What is painted over the chat's background: a highlight tint, or the
    /// background of an alternating or hovered row (not part of `row_bg`).
    fill: Option<Hsla>,
    /// Background of a card in the message.
    card_bg: Hsla,
    /// The label above the message, and its colour.
    label: Option<(&'static str, Hsla)>,
    link_color: Hsla,
}

/// What all rows of a list are drawn with.
pub(super) struct LineCtx<'a> {
    pub(super) handlers: &'a ChatHandlers,
    pub(super) user_colors: &'a std::collections::HashMap<String, String>,
    pub(super) styles: ChatRowStyles,
    /// Whether animated emotes are painted by the layer above the chat.
    pub(super) external_emotes: bool,
    /// Whether the list is a reply thread.
    pub(super) in_thread: bool,
    /// How the list scrolls, which decides how much of its emotes is loaded.
    pub(super) scrolling: Scrolling,
}

/// The colour of an announcement.
fn announcement_color(line: &chat::Line, colors: &ThemeColor) -> Option<Hsla> {
    line.announcement.as_deref().map(|name| match name {
        "BLUE" => colors.blue,
        "GREEN" => colors.green,
        // Peach and Teal in the theme file.
        "ORANGE" => colors.yellow_light,
        "PURPLE" => colors.magenta,
        _ => colors.green_light,
    })
}

/// The tint that highlights a message: announcements win, then events
/// (subscriptions, raids, …), AutoMod, our own message, first-time chatter and
/// mentions.
fn highlight_tint(
    line: &chat::Line,
    settings: &config::Settings,
    colors: &ThemeColor,
) -> Option<Hsla> {
    if let Some(color) = announcement_color(line, colors) {
        Some(color.opacity(0.22))
    } else if line.raid {
        Some(colors.blue.opacity(0.22))
    } else if line.event.is_some() {
        Some(colors.magenta_light.opacity(0.18))
    } else if line.automod.is_some() {
        Some(colors.blue.opacity(0.18))
    } else if line.own && settings.highlight_own {
        Some(theme::own_color(settings, colors).opacity(0.18))
    } else if !line.own && line.first_msg {
        Some(colors.magenta.opacity(0.18))
    } else if !line.own && line.mentions_me && settings.highlight_mentions {
        Some(theme::mention_color(settings, colors).opacity(0.20))
    } else {
        None
    }
}

/// Background of a card in a message. No colour stands out on every highlight,
/// so on a message with a background of its own the card shows the chat's.
fn card_bg(on_background: bool, colors: &ThemeColor) -> Hsla {
    if on_background {
        style::content_bg(colors)
    } else {
        style::raised_bg(colors)
    }
}

/// The row background: a highlight's tint, or else the alternating row.
fn row_style(
    row: &LineRow,
    hovered: bool,
    styles: ChatRowStyles,
    cx: &mut gpui_kit::App,
) -> RowStyle {
    let settings = config::settings();
    let colors = cx.theme().colors;
    let base_bg = style::content_bg(&colors);
    let tint = highlight_tint(row, &settings, &colors);
    let alternating = settings.alternating_rows;
    let row_bg = tint.map_or(base_bg, |t| base_bg.blend(t));
    let alternate = alternating && row.stream_ix % 2 == 1;
    let fill = tint.or(match (alternate, hovered) {
        (true, false) => Some(styles.alt_bg),
        (true, true) => Some(styles.alt_hover_bg),
        (false, true) => Some(styles.hover_bg),
        (false, false) => None,
    });
    RowStyle {
        row_bg,
        fill,
        card_bg: card_bg(tint.is_some() || alternate, &colors),
        label: announcement_color(row, &colors)
            .map(|color| ("Announcement", color))
            .or(row.raid.then_some(("Raid", colors.blue))),
        link_color: styles.link,
    }
}

/// Header for a reply: clicking the sender name opens the thread; the message
/// text is not a link.
fn reply_header(
    ix: usize,
    reply: &chat::ReplyRef,
    muted_color: Hsla,
    link_color: Hsla,
    on_thread: &OnThreadFn,
) -> AnyElement {
    let thread_id = reply.thread_id.clone();
    let on_thread = on_thread.clone();
    div()
        .w_full()
        .min_w_0()
        .truncate()
        .pb(px(2.0))
        .text_xs()
        .text_color(muted_color)
        .flex()
        .gap_1()
        .items_center()
        .child(
            div()
                .flex_none()
                .child(gpui_kit::component::Icon::new(
                    gpui_kit::assets::IconName::MessageCircleReply,
                ))
                .text_color(muted_color),
        )
        .child(
            div()
                .id(("reply-header-name", ix))
                .flex_none()
                .cursor_pointer()
                .hover(|s| s.text_color(link_color))
                .child(format!(
                    "Replying to {}:",
                    chat::NameStyle::current().short(&reply.display_name, &reply.login)
                ))
                .on_click(move |_: &ClickEvent, window, cx| {
                    on_thread(thread_id.clone(), window, cx)
                }),
        )
        .child(div().min_w_0().truncate().child(reply.body.clone()))
        .into_any_element()
}

/// AutoMod header above a held message: the reason and the review buttons
/// (green allow, yellow deny, red ban). Once it is decided
/// the buttons are replaced by the resulting status.
fn automod_header(
    ix: usize,
    automod: &chat::AutoModInfo,
    row_bg: Hsla,
    muted_color: Hsla,
    on_automod: &AutoModActionFn,
    cx: &mut gpui_kit::App,
) -> AnyElement {
    use gpui_kit::component::button::ButtonCustomVariant;
    let colors = cx.theme().colors;
    let reason = automod.reason.replace('_', " ");
    let header = h_flex()
        .w_full()
        .min_w_0()
        .gap_1()
        .items_center()
        .pb(px(2.0))
        .text_xs()
        .text_color(muted_color)
        .child(
            h_flex()
                .min_w_0()
                .gap_1()
                .items_center()
                .child(
                    div()
                        .flex_none()
                        .text_color(readable_on(colors.magenta, row_bg))
                        .child("Automod"),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .child(format!("held a message for reason: {reason}")),
                ),
        )
        .child(div().flex_1());
    let colored = |label: &'static str, id, color: Hsla, action: AutoModAction| {
        let msg_id = automod.msg_id.clone();
        let on_action = on_automod.clone();
        let variant = ButtonCustomVariant::new(cx)
            .color(color)
            // The kit fills the button with a fifth of its colour.
            .foreground(readable_on(color, row_bg.blend(color.opacity(0.2))))
            .hover(color.opacity(0.35))
            .active(color.opacity(0.5));
        Button::new(id)
            .xsmall()
            .px(px(9.0))
            .rounded(PILL)
            .label(label)
            .custom(variant)
            .on_click(move |_: &ClickEvent, window, cx| on_action(&msg_id, action, window, cx))
    };
    match automod.status {
        chat::AutoModStatus::Pending => header
            .child(colored(
                "Allow",
                ("automod-allow", ix),
                colors.green,
                AutoModAction::Allow,
            ))
            .child(colored(
                "Deny",
                ("automod-deny", ix),
                colors.yellow,
                AutoModAction::Deny,
            ))
            .child(colored(
                "Ban",
                ("automod-ban", ix),
                colors.red,
                AutoModAction::Ban,
            )),
        status => header.child(match status {
            chat::AutoModStatus::Allowed => "Allowed",
            chat::AutoModStatus::Denied => "Denied",
            chat::AutoModStatus::Expired => "Expired",
            chat::AutoModStatus::Pending => "",
        }),
    }
    .into_any_element()
}

/// The coloured label above a highlighted message, such as "Announcement" or
/// "Raid".
fn label_header(label: &'static str, color: Hsla, row_bg: Hsla) -> AnyElement {
    div()
        .w_full()
        .min_w_0()
        .pb(px(2.0))
        .text_xs()
        .text_color(readable_on(color, row_bg))
        .child(label)
        .into_any_element()
}

/// Twitch's description of an event, above the message sent with it.
fn event_header(event: &str, muted_color: Hsla) -> AnyElement {
    div()
        .w_full()
        .min_w_0()
        .pb(px(2.0))
        .text_xs()
        .text_color(muted_color)
        .child(event.to_string())
        .into_any_element()
}

/// Full-width badge above a first-time chatter's message.
fn first_msg_header(muted_color: Hsla) -> AnyElement {
    div()
        .w_full()
        .min_w_0()
        .truncate()
        .pb(px(2.0))
        .text_xs()
        .text_color(muted_color)
        .child("First time chatter")
        .into_any_element()
}

/// What a click on the sender's name in a line does: it inserts a mention of
/// them into the message box at the cursor; Shift+click starts a reply to their
/// message instead, unless it was deleted.
pub(super) fn name_click(
    handlers: &ChatHandlers,
    deleted: bool,
) -> impl Fn(&str, Point<Pixels>, Modifiers, &mut Window, &mut gpui_kit::App) + 'static {
    let on_name_click = handlers.on_name_click.clone();
    move |tag, _pos, modifiers, window, cx| {
        if let Some(rest) = tag.strip_prefix("name:") {
            let mut parts = rest.splitn(3, '\u{1f}');
            let name = parts.next().unwrap_or_default().to_string();
            let id = parts.next().unwrap_or_default().to_string();
            let body = parts.next().unwrap_or_default().to_string();
            cx.stop_propagation();
            if modifiers.shift && deleted {
                return;
            }
            let target = ReplyTarget {
                id,
                display_name: name.clone(),
                body,
            };
            on_name_click(&name, target, modifiers.shift, window, cx);
        }
    }
}

/// The message itself plus any image / clip preview below it.
fn message_body(
    row: &LineRow,
    row_style: &RowStyle,
    ctx: &LineCtx<'_>,
    cx: &mut gpui_kit::App,
) -> AnyElement {
    let ix = row.stream_ix;
    let external_emotes = ctx.external_emotes;
    use crate::images::preview;
    use crate::ui::chatline::ChatLine;
    let settings = config::settings();
    let items = line_items(
        row,
        row_style.row_bg,
        ctx.user_colors,
        row_style.link_color,
        cx,
    );
    // The links that may have a preview, and whether each is a clip.
    let links: Vec<(&String, bool)> = row
        .fragments
        .iter()
        // A notice quotes a deleted message, links included: show only text.
        .filter(|_| !row.system)
        .filter_map(|fragment| match fragment {
            Fragment::Link { url, .. } => Some((url, preview::clip_slug(url).is_some())),
            _ => None,
        })
        .filter(|(_, is_clip)| match is_clip {
            true => settings.preview_clips,
            false => settings.preview_images,
        })
        .collect();
    let mut clips: Vec<(String, AnyElement)> = Vec::new();
    let mut preview = None;
    if links.iter().any(|(url, _)| preview::waits_for_click(url)) {
        let urls: Vec<String> = links.iter().map(|(url, _)| url.to_string()).collect();
        let button = style::pill_button(("show-preview", ix), "Show preview")
            .on_click(move |_: &ClickEvent, _window, cx| preview::show(&urls, cx));
        // Not stretched to the width of the message.
        preview = Some(h_flex().child(button).into_any_element());
    } else {
        let mut loading = false;
        for (url, is_clip) in &links {
            if *is_clip {
                let slug = preview::clip_slug(url).unwrap_or_default();
                // The same clip may be linked twice.
                if clips.iter().any(|(shown, _)| *shown == slug) {
                    continue;
                }
                match preview::resolve_clip(url, cx) {
                    Found::Ready(clip) => {
                        let id = (ix, clips.len());
                        let card =
                            render_clip_card(id, &clip, row_style.card_bg, external_emotes, cx);
                        clips.push((slug, card));
                    }
                    Found::Loading => loading = true,
                    Found::Nothing => {}
                }
                continue;
            }
            match preview::resolve_preview_url(url, cx) {
                Found::Ready(url) => {
                    match preview_element(ix, url, external_emotes, cx) {
                        Found::Ready(element) => preview = Some(element),
                        Found::Loading => loading = true,
                        Found::Nothing => {}
                    }
                    // Only one image is shown.
                    break;
                }
                Found::Loading => loading = true,
                Found::Nothing => {}
            }
        }
        // Who clicked waits for an answer.
        if settings.preview_on_click && !links.is_empty() && clips.is_empty() && preview.is_none() {
            let text = match loading {
                true => "Loading preview…",
                false => "No preview available",
            };
            preview = Some(preview_note(None, text.into(), cx));
        }
    }
    div()
        .flex_1()
        .min_w_0()
        .child(
            ChatLine::new(("chat-line", ix), items)
                .external_emotes(external_emotes)
                .scrolling(ctx.scrolling)
                .on_tag_click(name_click(ctx.handlers, row.deleted)),
        )
        .children(clips.into_iter().map(|(_, card)| card))
        .when_some(preview, |el, preview| {
            el.child(div().pt(px(5.0)).child(preview))
        })
        .into_any_element()
}

/// The image preview below a message. Clicking the image opens the full-size one in its own
/// window; Esc closes it.
fn preview_element(
    ix: usize,
    url: String,
    external_emotes: bool,
    cx: &mut gpui_kit::App,
) -> Found<AnyElement> {
    use crate::images::preview::Preview;
    let (path, width, height) = match crate::images::preview::preview(&url, cx) {
        Preview::Loading => return Found::Loading,
        Preview::Ready {
            path,
            width,
            height,
        } => (path, width, height),
        Preview::TooLarge { size, max_bytes } => {
            return Found::Ready(no_image_note(oversized_text(size, max_bytes), cx));
        }
        Preview::TooManyPixels { width, height } => {
            let text = format!("Image not previewed: {width}×{height} pixels is too large");
            return Found::Ready(no_image_note(text, cx));
        }
        Preview::Failed => return Found::Nothing,
    };
    let resource = gpui_kit::Resource::from(path);
    // The line takes the image's final size at once, and paints it when it
    // is decoded, so it is resized only once.
    if crate::images::decoded::preview_decoded(&resource, cx) == Some(false) {
        let text = "Image not previewed: the file is broken".to_string();
        return Found::Ready(no_image_note(text, cx));
    }
    let atom = crate::ui::chatline::LineItem::Atom {
        source: gpui_kit::ImageSource::Resource(resource),
        width: px(width),
        height: px(height),
        overlay: false,
        text: None,
        tag: Some(url.clone().into()),
        tooltip: None,
    };
    Found::Ready(
        crate::ui::chatline::ChatLine::new(("chat-preview", ix), vec![atom])
            .external_emotes(external_emotes)
            .rounded_atoms(BLOCK_RADIUS)
            .on_tag_click(move |tag, _pos, _modifiers, window, cx| {
                if tag == url {
                    crate::images::viewer::open(tag, Some(window.window_handle()), cx);
                }
            })
            .into_any_element(),
    )
}

/// Shown in place of the preview of an image that is too large or broken.
fn no_image_note(text: String, cx: &mut gpui_kit::App) -> AnyElement {
    preview_note(Some(gpui_kit::assets::IconName::ImageOff), text, cx)
}

/// A line of text in place of a preview.
fn preview_note(
    icon: Option<gpui_kit::assets::IconName>,
    text: String,
    cx: &mut gpui_kit::App,
) -> AnyElement {
    let colors = cx.theme().colors;
    h_flex()
        .gap_1()
        .items_center()
        .text_sm()
        .text_color(readable_on(
            colors.muted_foreground,
            style::content_bg(&colors),
        ))
        .children(icon.map(gpui_kit::component::Icon::new))
        .child(text)
        .into_any_element()
}

fn oversized_text(size: Option<u64>, max_bytes: usize) -> String {
    const MB: f64 = 1024.0 * 1024.0;
    let limit = max_bytes / (1024 * 1024);
    match size {
        // Rounded up, so it never reads as equal to the limit.
        Some(size) => {
            let size = (size as f64 / MB * 10.0).ceil() / 10.0;
            format!("Image not previewed: {size:.1} MB, limit {limit} MB")
        }
        None => format!("Image not previewed: over the {limit} MB limit"),
    }
}

/// The hover action buttons (Reply / Copy / Copy & send) that are turned on in
/// the settings. They float over the top-right of the message without taking
/// any layout space, so the message never reflows when the buttons appear or
/// disappear.
fn hover_buttons(
    row: &LineRow,
    hovered: bool,
    ctx: &LineCtx<'_>,
    cx: &mut gpui_kit::App,
) -> Option<AnyElement> {
    let ix = row.stream_ix;
    let styles = ctx.styles;
    let external_emotes = ctx.external_emotes;
    let textless_event = row.event.is_some() && row.text.is_empty();
    if !hovered || row.system || row.automod.is_some() || textless_event {
        return None;
    }
    let settings = config::settings();
    // Twitch drops replies to a deleted message.
    let show_reply = settings.reply_button && !row.deleted;
    let on_copy_send = ctx
        .handlers
        .on_copy_send
        .as_ref()
        .filter(|_| settings.copy_send_button);
    let on_pin = ctx
        .handlers
        .on_pin
        .as_ref()
        .filter(|_| !row.deleted && !row.id.is_empty());
    if !show_reply && !settings.copy_button && on_copy_send.is_none() && on_pin.is_none() {
        return None;
    }
    let target = ReplyTarget {
        id: row.id.clone(),
        display_name: chat::NameStyle::current()
            .short(&row.display_name, &row.login)
            .to_string(),
        body: row.text.clone(),
    };
    let on_reply = ctx.handlers.on_reply.clone();
    // Not taller than a message of one line: the next message would cover the
    // rest. Without padding there is no space for a strip around the buttons.
    let strip = if styles.padding > 0.0 { 2.0 } else { 0.0 };
    let button_height = styles.line_height.min(20.0);
    let top = if styles.padding > 0.0 {
        3.0
    } else {
        ((styles.line_height - button_height) / 2.0).floor()
    };
    let bg = style::crust(&cx.theme().colors);
    let icon_color = readable_on(cx.theme().colors.foreground, bg);
    // The buttons sit on a solid strip, so they never let the message text
    // show through. The buttons themselves have no hover/active fill at all
    // (custom variant with the strip colour in every state): a hover-dependent
    // button background re-renders the button subtree inside the floating
    // overlay and made it flicker.
    let button = |id, icon| {
        use gpui_kit::component::button::ButtonCustomVariant;
        Button::new(id)
            // The icon takes three quarters of this.
            .with_size(px(17.0))
            .w(px(24.0))
            .h(px(button_height))
            .rounded(PILL)
            .icon(gpui_kit::component::Icon::new(icon))
            .custom(
                ButtonCustomVariant::new(cx)
                    .color(bg)
                    .foreground(icon_color)
                    .hover(bg)
                    .active(bg)
                    .hover_foreground(icon_color),
            )
    };
    Some(
        h_flex()
            .absolute()
            .top(px(styles.gap + top))
            .right(px(styles.side + 8.0))
            .px(px(2.0))
            .py(px(strip))
            // Solid, opaque strip so the buttons stay readable over text. No
            // `.occlude()`: the buttons themselves register their own
            // hitboxes, and an occluding strip made the row's hover listener
            // see the pointer leave the row when it entered the buttons (the
            // row then unmounted them -> flicker).
            .bg(bg)
            .rounded_full()
            .gap(px(1.0))
            // Without occlusion a press also reaches the text underneath,
            // where links and names act on it. The buttons handle it first.
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
            // The emote overlay draws above the buttons, so it has to leave
            // them out. Painted after the message, so its emotes are
            // registered by now.
            .when(external_emotes, |el| {
                el.child(
                    canvas(
                        |_, _, _| {},
                        |bounds, (), _, _| crate::ui::chatline::cover_emotes_around(bounds, PILL),
                    )
                    .absolute()
                    .inset_0(),
                )
            })
            .when_some(on_pin.cloned(), |el, on_pin| {
                let id = row.id.clone();
                el.child(
                    button(("pin-btn", ix), gpui_kit::assets::IconName::Pin)
                        .tooltip("Pin for everyone")
                        .on_click(move |_: &ClickEvent, window, cx| on_pin(id.clone(), window, cx)),
                )
            })
            .when(show_reply, |el| {
                el.child(
                    button(("reply-btn", ix), gpui_kit::assets::IconName::CornerUpLeft)
                        .tooltip("Reply")
                        .on_click(move |_: &ClickEvent, window, cx| {
                            on_reply(target.clone(), window, cx)
                        }),
                )
            })
            .when(settings.copy_button, |el| {
                let text = row.text.clone();
                el.child(
                    button(("copy-btn", ix), gpui_kit::assets::IconName::Copy)
                        .tooltip("Copy message")
                        .on_click(move |_: &ClickEvent, _window, cx| {
                            cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(
                                text.clone(),
                            ));
                        }),
                )
            })
            .when_some(on_copy_send.cloned(), |el, on_copy_send| {
                let text = row.text.clone();
                el.child(
                    button(("copy-send-btn", ix), gpui_kit::assets::IconName::Send)
                        .tooltip("Copy message and send it in this channel")
                        .on_click(move |_: &ClickEvent, window, cx| {
                            on_copy_send(text.clone(), window, cx)
                        }),
                )
            })
            .into_any_element(),
    )
}

/// Draws the message `row`; `first` when it is the first one of its list.
pub(super) fn render_line(
    row: &LineRow,
    hovered: bool,
    first: bool,
    ctx: &LineCtx<'_>,
    cx: &mut gpui_kit::App,
) -> AnyElement {
    let ix = row.stream_ix;
    let LineCtx {
        handlers, styles, ..
    } = *ctx;
    let row_style = row_style(row, hovered, styles, cx);
    let muted_color = readable_on(cx.theme().colors.muted_foreground, row_style.row_bg);
    let is_system = row.system;
    let on_row_hover = handlers.on_row_hover.clone();

    let buttons = hover_buttons(row, hovered, ctx, cx);
    let on_menu = handlers.on_menu.clone();
    let menu_row = row.clone();
    let in_thread = ctx.in_thread;
    let mod_target = ModTarget::new(row);
    // Ctrl+Option (Control+Alt) + click anywhere on a message opens the
    // moderation popup for its sender. On macOS GPUI reports a Ctrl+click as
    // a right-button click with `control` cleared, so there the system is
    // asked whether Control was held.
    let mod_click = {
        let on_mod_click = handlers.on_mod_click.clone();
        move |position: Point<Pixels>, window: &mut Window, cx: &mut gpui_kit::App| {
            if !is_system {
                on_mod_click(mod_target.clone(), position, window, cx);
            }
        }
    };

    // The buttons sit beside the content, not in it, so that dimming a deleted
    // message leaves them at full strength.
    let content = div()
        .w_full()
        .min_w_0()
        .px(px(styles.side_padding))
        .py(px(styles.padding))
        .when(!styles.edge_to_edge, |el| el.rounded(BLOCK_RADIUS))
        .when_some(row_style.fill, |el, fill| el.bg(fill))
        .when(row.deleted, |el| el.opacity(0.45))
        .flex()
        .flex_col()
        .when_some(row.automod.as_ref(), |el, automod| {
            el.child(automod_header(
                ix,
                automod,
                row_style.row_bg,
                muted_color,
                &handlers.on_automod,
                cx,
            ))
        })
        .when_some(row_style.label, |el, (label, color)| {
            el.child(label_header(label, color, row_style.row_bg))
        })
        // Without a message the description is the row itself.
        .when_some(
            row.event.as_ref().filter(|_| !row.text.is_empty()),
            |el, event| el.child(event_header(event, muted_color)),
        )
        .when(row.first_msg && !row.own, |el| {
            el.child(first_msg_header(muted_color))
        })
        .when_some(row.reply.as_ref(), |el, reply| {
            el.child(reply_header(
                ix,
                reply,
                muted_color,
                styles.link,
                &handlers.on_thread,
            ))
        })
        .child(
            h_flex()
                .w_full()
                .min_w_0()
                .items_start()
                .gap_1()
                .child(message_body(row, &row_style, ctx, cx)),
        );
    // The gap above the block belongs to the row, so that the pointer is
    // always on a row while it moves over the chat. The first row keeps its
    // gap too: rows must not change height when older ones are trimmed.
    let line = (styles.lines && !first).then(|| {
        let inset = if styles.edge_to_edge {
            0.0
        } else {
            styles.side + styles.side_padding
        };
        div()
            .absolute()
            .top(px(((styles.gap - 1.0) / 2.0).floor()))
            .left(px(inset))
            .right(px(inset))
            .h(px(1.0))
            .bg(styles.line)
    });
    div()
        .id(("chat-row", ix))
        .on_hover(move |hovered: &bool, window, cx| {
            if !is_system {
                on_row_hover(ix, *hovered, window, cx);
            }
        })
        .on_click({
            let mod_click = mod_click.clone();
            move |event: &ClickEvent, window: &mut Window, cx: &mut gpui_kit::App| {
                // Ctrl+Option+click on macOS arrives as a right click
                // (handled below); elsewhere it stays a left click.
                if cfg!(not(target_os = "macos")) {
                    let modifiers = event.modifiers();
                    if modifiers.control && modifiers.alt {
                        cx.stop_propagation();
                        mod_click(event.position(), window, cx);
                    }
                }
            }
        })
        .on_mouse_up(
            MouseButton::Right,
            move |event: &MouseUpEvent, window, cx| {
                if cfg!(target_os = "macos")
                    && event.modifiers.alt
                    && crate::platform::click::was_control_click()
                {
                    // Don't open the popup when a right click ends a text
                    // selection drag.
                    if gpui_kit::base::TextSelection::has_selection(window, cx) {
                        return;
                    }
                    cx.stop_propagation();
                    mod_click(event.position, window, cx);
                } else {
                    cx.stop_propagation();
                    on_menu(menu_row.clone(), in_thread, event.position, window, cx);
                }
            },
        )
        .relative()
        .w_full()
        .min_w_0()
        .pt(px(styles.gap))
        .px(px(styles.side))
        .children(line)
        .child(content)
        .children(buttons)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::super::chat_view::ChatRowStyles;
    use super::super::contrast::{MIN_CONTRAST, adjust_name, contrast_ratio, readable_on};
    use super::{card_bg, highlight_tint, split_highlighted};
    use crate::chat::{AutoModInfo, AutoModStatus, Line, plain_line};
    use crate::ui::style;
    use crate::ui::theme::Flavor;
    use gpui_kit::Hsla;

    /// How different two colours look, by their distance in OKLab; 1 is about
    /// the least that can be seen.
    fn difference(a: Hsla, b: Hsla) -> f32 {
        let lab = |color: Hsla| {
            let rgb = color.to_rgb();
            let [r, g, b] = [rgb.r, rgb.g, rgb.b].map(|v| {
                if v <= 0.04045 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            });
            let l = (0.41222 * r + 0.53633 * g + 0.05145 * b).cbrt();
            let m = (0.21190 * r + 0.68070 * g + 0.10740 * b).cbrt();
            let s = (0.08830 * r + 0.28172 * g + 0.62998 * b).cbrt();
            [
                0.21045 * l + 0.79362 * m - 0.00407 * s,
                1.97800 * l - 2.42859 * m + 0.45059 * s,
                0.02590 * l + 0.78277 * m - 0.80868 * s,
            ]
        };
        let (a, b) = (lab(a), lab(b));
        100.0 * (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f32>().sqrt()
    }

    #[test]
    fn cards_stand_out_on_every_message_background() {
        let settings = crate::config::Settings {
            highlight_own: true,
            highlight_mentions: true,
            ..Default::default()
        };
        let line = |change: &dyn Fn(&mut Line)| {
            let mut line = plain_line("1", "User", "text");
            change(&mut line);
            line
        };
        let mut highlighted = vec![
            ("own", line(&|l| l.own = true)),
            ("mention", line(&|l| l.mentions_me = true)),
            ("first message", line(&|l| l.first_msg = true)),
            ("event", line(&|l| l.event = Some("subscribed".into()))),
            ("raid", line(&|l| l.raid = true)),
            (
                "AutoMod",
                line(&|l| {
                    l.automod = Some(AutoModInfo {
                        msg_id: String::new(),
                        reason: String::new(),
                        blocked: Vec::new(),
                        status: AutoModStatus::Pending,
                    })
                }),
            ),
        ];
        for color in ["PRIMARY", "BLUE", "GREEN", "ORANGE", "PURPLE"] {
            highlighted.push((color, line(&|l| l.announcement = Some(color.into()))));
        }
        for flavor in Flavor::ALL {
            let colors = crate::ui::theme::tests::colors(flavor);
            let chat = style::content_bg(&colors);
            let styles = ChatRowStyles::new(colors);
            // Each background, whether it is the message's own, and how much
            // the card has to differ from it. A striped row is faint itself.
            let mut rows = vec![
                ("plain", chat, false, 3.5),
                ("hovered", chat.blend(styles.hover_bg), false, 2.5),
                ("striped", chat.blend(styles.alt_bg), true, 1.9),
                (
                    "striped, hovered",
                    chat.blend(styles.alt_hover_bg),
                    true,
                    4.0,
                ),
            ];
            for (what, line) in &highlighted {
                let tint = highlight_tint(line, &settings, &colors).expect(what);
                rows.push((*what, chat.blend(tint), true, 4.0));
            }
            for (what, row, on_background, min) in rows {
                let card = card_bg(on_background, &colors);
                let found = difference(card, row);
                assert!(found >= min, "{} {what}: {found}", flavor.label());
                for text in [colors.foreground, colors.muted_foreground] {
                    let ratio = contrast_ratio(readable_on(text, card), card);
                    assert!(ratio >= MIN_CONTRAST - 0.01, "{} {what}", flavor.label());
                }
            }
        }
    }

    #[test]
    fn a_name_has_one_colour_in_own_messages_and_mentions() {
        let settings = crate::config::Settings {
            highlight_own: true,
            highlight_mentions: true,
            ..Default::default()
        };
        let mut own = plain_line("1", "User", "text");
        own.own = true;
        let mut mention = plain_line("1", "User", "text");
        mention.mentions_me = true;
        for flavor in Flavor::ALL {
            let colors = crate::ui::theme::tests::colors(flavor);
            let chat = style::content_bg(&colors);
            // Twitch's default name colours.
            for hex in [
                "#ff0000", "#0000ff", "#008000", "#b22222", "#ff7f50", "#9acd32", "#ff4500",
                "#2e8b57", "#daa520", "#d2691e", "#5f9ea0", "#1e90ff", "#ff69b4", "#8a2be2",
                "#00ff7f",
            ] {
                let color = crate::chat::parse_color(hex).unwrap();
                let plain = adjust_name(color, chat, chat);
                for line in [&own, &mention] {
                    let row = chat.blend(highlight_tint(line, &settings, &colors).unwrap());
                    let ratio = contrast_ratio(plain, row);
                    let label = flavor.label();
                    assert_eq!(
                        adjust_name(color, chat, row),
                        plain,
                        "{label} {hex}: {ratio}"
                    );
                }
            }
        }
    }

    #[test]
    fn splits_blocked_terms_in_text() {
        let terms = vec!["badword".to_string()];
        assert_eq!(
            split_highlighted("hello badword world", &terms),
            vec![
                ("hello ".to_string(), false),
                ("badword".to_string(), true),
                (" world".to_string(), false),
            ]
        );
        // Case-insensitive, and keeps the original spelling.
        assert_eq!(
            split_highlighted("BadWord!", &terms),
            vec![("BadWord".to_string(), true), ("!".to_string(), false)]
        );
        // No terms: the whole text is plain.
        assert_eq!(
            split_highlighted("a badword", &["bad".into(), "badword".into()]),
            vec![("a ".to_string(), false), ("badword".to_string(), true)]
        );
        assert_eq!(
            split_highlighted("hello", &[]),
            vec![("hello".to_string(), false)]
        );
        // A term that is also a substring of another: matches at each spot.
        let terms = vec!["ab".to_string(), "cd".to_string()];
        assert_eq!(
            split_highlighted("xab..cdy", &terms),
            vec![
                ("x".to_string(), false),
                ("ab".to_string(), true),
                ("..".to_string(), false),
                ("cd".to_string(), true),
                ("y".to_string(), false),
            ]
        );
    }
}
