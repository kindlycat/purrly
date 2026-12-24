//! The Emotes page, with the emote proxy settings.

use gpui_kit::component::Sizable as _;
use gpui_kit::component::input::Input;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::*;

use super::layout::{Card, Row, dropdown_button, segmented, switch_row};
use super::{SettingsWindow, reset_button};
use crate::config;

impl SettingsWindow {
    pub(super) fn set_preview_max(&mut self, text: &str, cx: &mut Context<Self>) {
        match text.trim().parse::<u32>() {
            Ok(mb) if config::PREVIEW_MB_RANGE.contains(&mb) => {
                self.update_settings(cx, |s| s.preview_max_mb = mb)
            }
            _ => {}
        }
    }

    pub(super) fn render_emotes(&self, cx: &mut Context<Self>) -> Vec<Card> {
        let settings = config::settings();

        let current_style = crate::emotes::emoji::Style::from_key(&settings.emoji_style);
        let weak = cx.weak_entity();
        let style = dropdown_button("emoji-style", current_style.label(), cx).dropdown_menu(
            move |menu, _window, _cx| {
                let mut menu = menu;
                for style in crate::emotes::emoji::Style::ALL {
                    let weak = weak.clone();
                    menu =
                        menu.item(PopupMenuItem::new(style.label()).on_click(move |_, _, cx| {
                            if let Some(app) = weak.upgrade() {
                                app.update(cx, |this, cx| {
                                    this.update_settings(cx, |s| {
                                        s.emoji_style = style.key().to_string()
                                    });
                                });
                            }
                        }));
                }
                menu
            },
        );

        let emoji_sets = crate::emotes::emoji::Style::ALL.map(|style| style.label());
        let emoji_sets = format!("style {}", emoji_sets.join(" "));

        let current_tone = settings.emoji_tone;
        let tone = segmented(
            "emoji-tone",
            (0u8..=5).map(|tone| {
                // The neutral option (0) shows the base hand (yellow), the
                // others the same hand in each skin tone.
                let glyph = crate::emotes::emoji::shortcode("wave")
                    .map(|e| crate::emotes::emoji::resolve_glyph(e, tone))
                    .unwrap_or_default();
                (tone, glyph.into(), tone == current_tone)
            }),
            |s, tone| s.emoji_tone = tone,
            cx,
        );

        let emotes = Card::titled("Emotes")
            .row(
                switch_row(
                    "animate-emotes",
                    "Animate emotes",
                    |s| &mut s.animate_emotes,
                    cx,
                )
                .keywords("animation gif moving"),
            )
            .row(
                switch_row(
                    "animate-when-focused",
                    "Animate only when Purrly is focused",
                    |s| &mut s.animate_when_focused,
                    cx,
                )
                .keywords("animation gif background"),
            );
        let emoji = Card::titled("Emoji")
            .row(
                Row::new("Emoji set", style)
                    .keywords(emoji_sets)
                    .reset(reset_button("emoji-set", |s| &mut s.emoji_style, cx)),
            )
            .row(Row::new("Skin tone", tone).reset(reset_button(
                "skin-tone",
                |s| &mut s.emoji_tone,
                cx,
            )));

        vec![emotes, emoji, self.render_proxy(cx)]
    }

    fn render_proxy(&self, cx: &mut Context<Self>) -> Card {
        let valid = crate::net::proxy::is_valid_base(&config::settings().proxy_url);
        let address = div()
            .w(px(280.0))
            .child(Input::new(&self.controls.proxy_input).small());
        Card::titled("Proxy")
            .row(
                switch_row(
                    "proxy-enabled",
                    "Enable proxy",
                    |s| &mut s.proxy_enabled,
                    cx,
                )
                .description("Route 7TV, BetterTTV and FrankerFaceZ requests through it"),
            )
            .row(
                Row::new("Address", address)
                    .keywords("url server")
                    .error(
                        (!valid).then_some(
                            "Must be an http:// or https:// URL with a host and no path.",
                        ),
                    )
                    .reset(reset_button("proxy-url", |s| &mut s.proxy_url, cx)),
            )
    }
}
