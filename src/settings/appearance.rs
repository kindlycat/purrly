//! The Appearance page.

use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::*;

use super::layout::{Card, Row, button_frame, dropdown_button, segmented, switch_row};
use super::{SettingsWindow, reset_button};
use crate::config;

impl SettingsWindow {
    pub(super) fn render_appearance(&self, cx: &mut Context<Self>) -> Vec<Card> {
        let settings = config::settings();

        // Font family dropdown: "Default" plus the installed font families.
        let families = cx.text_system().all_font_names();
        let current = settings
            .font_family
            .clone()
            .unwrap_or_else(|| "Default".to_string());
        let weak = cx.weak_entity();
        let font_family =
            dropdown_button("font-family", current, cx).dropdown_menu(move |menu, _window, _cx| {
                let weak_default = weak.clone();
                let mut menu =
                    menu.item(PopupMenuItem::new("Default").on_click(move |_, _, cx| {
                        if let Some(app) = weak_default.upgrade() {
                            app.update(cx, |this, cx| {
                                this.update_settings(cx, |s| s.font_family = None);
                                cx.notify();
                            });
                        }
                    }));
                for family in &families {
                    let weak = weak.clone();
                    let family = family.clone();
                    menu = menu.item(PopupMenuItem::new(family.clone()).on_click(
                        move |_, _, cx| {
                            if let Some(app) = weak.upgrade() {
                                app.update(cx, |this, cx| {
                                    this.update_settings(cx, |s| {
                                        s.font_family = Some(family.clone())
                                    });
                                    cx.notify();
                                });
                            }
                        },
                    ));
                }
                menu
            });

        let size = settings.font_size;
        let font_size = button_frame(cx)
            .child(
                Button::new("font-smaller")
                    .ghost()
                    .xsmall()
                    .rounded(px(10.0))
                    .icon(gpui_kit::component::Icon::new(
                        gpui_kit::assets::IconName::Minus,
                    ))
                    .on_click(cx.listener(|this, _, _window, cx| {
                        this.update_settings(cx, |s| s.font_size = (s.font_size - 1.0).max(9.0));
                    })),
            )
            .child(
                div()
                    .w(px(32.0))
                    .text_sm()
                    .text_center()
                    .child(format!("{size:.0}")),
            )
            .child(
                Button::new("font-bigger")
                    .ghost()
                    .xsmall()
                    .rounded(px(10.0))
                    .icon(gpui_kit::component::Icon::new(
                        gpui_kit::assets::IconName::Plus,
                    ))
                    .on_click(cx.listener(|this, _, _window, cx| {
                        this.update_settings(cx, |s| s.font_size = (s.font_size + 1.0).min(32.0));
                    })),
            );
        let tab_bar = segmented(
            "tabbar-position",
            [
                ("top", "Top compact"),
                ("top_wrapped", "Top"),
                ("left", "Left"),
                ("right", "Right"),
            ]
            .map(|(value, label)| (value, label.into(), settings.tab_bar_position == value)),
            |s, value| s.tab_bar_position = value.to_string(),
            cx,
        );

        vec![
            Card::titled("Text")
                .row(
                    Row::new("Font family", font_family)
                        .keywords("typeface")
                        .reset(reset_button("font-family", |s| &mut s.font_family, cx)),
                )
                .row(
                    Row::new("Font size", font_size)
                        .keywords("text zoom bigger smaller")
                        .reset(reset_button("font-size", |s| &mut s.font_size, cx)),
                ),
            Card::titled("Layout")
                .row(
                    Row::new("Tab bar", tab_bar)
                        .keywords("tabs position top compact left right sidebar")
                        .reset(reset_button("tab-bar", |s| &mut s.tab_bar_position, cx)),
                )
                .row(
                    switch_row(
                        "group-online-tabs",
                        "Keep online channels first",
                        |s| &mut s.group_online_tabs,
                        cx,
                    )
                    .description(
                        "Move a tab to the end of the online ones when its channel goes online or offline",
                    )
                    .keywords("tabs order sort live stream"),
                ),
        ]
    }
}
