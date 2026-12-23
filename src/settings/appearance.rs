//! The Appearance page.

use gpui::prelude::FluentBuilder as _;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::*;

use super::SettingsWindow;
use crate::config;

impl SettingsWindow {
    pub(super) fn render_appearance(&self, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme().colors;
        let settings = config::settings();

        // Font family dropdown: "Default" plus the installed font families.
        let families = cx.text_system().all_font_names();
        let current = settings
            .font_family
            .clone()
            .unwrap_or_else(|| "Default".to_string());
        let weak = cx.weak_entity();
        let font_family = Button::new("font-family")
            .ghost()
            .xsmall()
            .label(current)
            .dropdown_menu(move |menu, _window, _cx| {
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
        let font_size = h_flex()
            .gap_2()
            .items_center()
            .child(div().text_sm().child("Font size"))
            .child(
                Button::new("font-smaller")
                    .ghost()
                    .xsmall()
                    .icon(gpui_kit::component::Icon::new(
                        gpui_kit::assets::IconName::Minus,
                    ))
                    .on_click(cx.listener(|this, _, _window, cx| {
                        this.update_settings(cx, |s| s.font_size = (s.font_size - 1.0).max(9.0));
                    })),
            )
            .child(div().w(px(32.0)).text_center().child(format!("{size:.0}")))
            .child(
                Button::new("font-bigger")
                    .ghost()
                    .xsmall()
                    .icon(gpui_kit::component::Icon::new(
                        gpui_kit::assets::IconName::Plus,
                    ))
                    .on_click(cx.listener(|this, _, _window, cx| {
                        this.update_settings(cx, |s| s.font_size = (s.font_size + 1.0).min(32.0));
                    })),
            );

        v_flex()
            .gap_4()
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .text_color(colors.muted_foreground)
                            .child("Font family"),
                    )
                    .child(font_family),
            )
            .child(font_size)
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .text_color(colors.muted_foreground)
                            .child("Tab bar"),
                    )
                    .child(
                        h_flex().gap_2().children(
                            [
                                ("top", "Top compact"),
                                ("top_wrapped", "Top"),
                                ("left", "Left"),
                                ("right", "Right"),
                            ]
                            .into_iter()
                            .map(|(value, label)| {
                                let active = settings.tab_bar_position == value;
                                let weak = cx.weak_entity();
                                Button::new(ElementId::Name(
                                    format!("tabbar-position-{label}").into(),
                                ))
                                .xsmall()
                                .when(active, |b| b.primary())
                                .label(label)
                                .on_click(move |_, _, cx| {
                                    if let Some(app) = weak.upgrade() {
                                        app.update(cx, |this, cx| {
                                            this.update_settings(cx, |s| {
                                                s.tab_bar_position = value.to_string()
                                            });
                                        });
                                    }
                                })
                            }),
                        ),
                    ),
            )
            .into_any_element()
    }
}
