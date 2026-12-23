//! The Theme page.

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::color_picker::ColorPicker;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::*;

use super::SettingsWindow;
use crate::config;

impl SettingsWindow {
    pub(super) fn render_theme(&self, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme().colors;
        let settings = config::settings();
        let rows: Vec<AnyElement> = self
            .controls
            .theme_pickers
            .iter()
            .map(|(slot, label, picker)| {
                let slot: &'static str = slot;
                let mut picker_row = h_flex().gap_2().items_center();
                if settings.theme.get(slot).is_some() {
                    picker_row = picker_row.child(
                        Button::new(ElementId::Name(format!("theme-reset-{slot}").into()))
                            .ghost()
                            .xsmall()
                            .label("Reset")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                // Bring the picker back to the bundled
                                // palette's colour (`cx.theme()` still holds
                                // the override until `theme::apply` runs).
                                if let Some(color) = crate::ui::theme::default_slot_color(cx, slot)
                                    && let Some((_, _, picker)) = this
                                        .controls
                                        .theme_pickers
                                        .iter()
                                        .find(|(s, _, _)| *s == slot)
                                {
                                    picker.update(cx, |state, cx| {
                                        state.set_value(color, window, cx);
                                    });
                                }
                                this.update_settings(cx, |s| s.theme.set(slot, None));
                                cx.notify();
                            })),
                    );
                }
                picker_row = picker_row.child(ColorPicker::new(picker).xsmall());
                h_flex()
                    .w_full()
                    .gap_3()
                    .items_center()
                    .justify_between()
                    .child(div().text_sm().child(*label))
                    .child(picker_row)
                    .into_any_element()
            })
            .collect();
        v_flex()
            .w_full()
            .gap_3()
            .child(
                div()
                    .w_full()
                    .text_xs()
                    .text_color(colors.muted_foreground)
                    .child("Colour overrides on top of the bundled Catppuccin Frappé palette"),
            )
            .children(rows)
            .into_any_element()
    }
}

/// The current value of a theme colour slot on `colors` (for a picker's
/// initial value when no override is set).
pub(super) fn theme_slot_color(c: gpui_kit::component::theme::ThemeColor, slot: &str) -> Hsla {
    crate::ui::theme::slot_color(c, slot).unwrap_or(c.background)
}
