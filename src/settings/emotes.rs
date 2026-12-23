//! The Emotes page, with the emote proxy settings.

use gpui::prelude::FluentBuilder as _;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::Input;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::*;

use super::SettingsWindow;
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

    pub(super) fn render_emotes(&self, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme().colors;
        let settings = config::settings();

        let current_style = crate::emotes::emoji::Style::from_key(&settings.emoji_style);
        let weak = cx.weak_entity();
        let style = Button::new("emoji-style")
            .ghost()
            .xsmall()
            .label(current_style.label())
            .dropdown_menu(move |menu, _window, _cx| {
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
            });

        let current_tone = settings.emoji_tone;
        let tone = h_flex().gap_2().items_center().children((0u8..=5).map(|t| {
            let active = t == current_tone;
            let weak = cx.weak_entity();
            // The neutral option (0) shows the base hand (yellow), the
            // others the same hand in each skin tone.
            let glyph = crate::emotes::emoji::shortcode("wave")
                .map(|e| crate::emotes::emoji::resolve_glyph(e, t))
                .unwrap_or_default();
            Button::new(ElementId::Name(format!("emoji-tone-{t}").into()))
                .xsmall()
                .when(active, |b| b.primary())
                .label(glyph)
                .on_click(move |_, _, cx| {
                    if let Some(app) = weak.upgrade() {
                        app.update(cx, |this, cx| {
                            this.update_settings(cx, |s| s.emoji_tone = t);
                        });
                    }
                })
        }));

        v_flex()
            .gap_4()
            .child(
                Checkbox::new("animate-emotes")
                    .label("Animate emotes")
                    .checked(settings.animate_emotes)
                    .on_click(cx.listener(|this, checked: &bool, _window, cx| {
                        this.update_settings(cx, |s| s.animate_emotes = *checked);
                    })),
            )
            .child(
                Checkbox::new("animate-when-focused")
                    .label("Animate only when Purrly is focused")
                    .checked(settings.animate_when_focused)
                    .on_click(cx.listener(|this, checked: &bool, _window, cx| {
                        this.update_settings(cx, |s| s.animate_when_focused = *checked);
                    })),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .text_color(colors.muted_foreground)
                            .child("Emoji set"),
                    )
                    .child(style),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .text_color(colors.muted_foreground)
                            .child("Skin tone"),
                    )
                    .child(tone),
            )
            .child(self.render_proxy(cx))
            .into_any_element()
    }

    fn render_proxy(&self, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme().colors;
        let settings = config::settings();
        let valid = crate::net::proxy::is_valid_base(&settings.proxy_url);
        let is_default = settings.proxy_url.trim() == crate::net::proxy::DEFAULT_URL;
        v_flex()
            .gap_4()
            .child(
                Checkbox::new("proxy-enabled")
                    .label("Enable proxy")
                    .checked(settings.proxy_enabled)
                    .on_click(cx.listener(|this, checked: &bool, _window, cx| {
                        this.update_settings(cx, |s| s.proxy_enabled = *checked);
                    })),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(colors.muted_foreground)
                    .child("Route 7TV, BetterTTV and FrankerFaceZ requests through the proxy."),
            )
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(div().text_sm().child("Proxy address"))
                    .child(
                        div()
                            .w(px(320.0))
                            .child(Input::new(&self.controls.proxy_input).xsmall()),
                    )
                    .when(!is_default, |el| {
                        el.child(
                            Button::new(ElementId::Name("proxy-reset".into()))
                                .ghost()
                                .xsmall()
                                .label("Reset")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    let value = crate::net::proxy::DEFAULT_URL.to_string();
                                    this.controls.proxy_input.update(cx, |state, cx| {
                                        state.set_value(value.clone(), window, cx);
                                    });
                                    this.update_settings(cx, |s| s.proxy_url = value);
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .when(!valid, |el| {
                el.child(
                    div()
                        .text_xs()
                        .text_color(colors.danger)
                        .child("Must be an http:// or https:// URL with a host and no path."),
                )
            })
            .into_any_element()
    }
}
