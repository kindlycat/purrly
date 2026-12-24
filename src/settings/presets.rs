//! The Presets page.

use gpui::prelude::FluentBuilder as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::Icon;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::*;

use super::SettingsWindow;
use super::shortcuts::format_key_binding;
use crate::app::presets::PresetOp;
use crate::config::{self, Settings};

/// Names the shortcuts that switch presets, as far as they are set.
fn switch_hint(settings: &Settings) -> String {
    let previous = settings.shortcut_previous_preset.trim();
    let next = settings.shortcut_next_preset.trim();
    match (previous.is_empty(), next.is_empty()) {
        (false, false) => format!(
            " {} and {} switch to the previous and next preset.",
            format_key_binding(previous),
            format_key_binding(next)
        ),
        (false, true) => format!(
            " {} switches to the previous preset.",
            format_key_binding(previous)
        ),
        (true, false) => format!(" {} switches to the next preset.", format_key_binding(next)),
        (true, true) => String::new(),
    }
}

impl SettingsWindow {
    pub(super) fn render_presets(&self, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme().colors;
        let config = config::Config::read_file();
        let only_one = config.presets.len() <= 1;
        let rows = self
            .controls
            .preset_inputs
            .iter()
            .enumerate()
            .map(|(index, input)| {
                let active = index == config.active_preset;
                h_flex()
                    .w_full()
                    .gap_2()
                    .items_center()
                    .child(
                        Button::new(("preset-use", index))
                            .xsmall()
                            .w(px(64.0))
                            .when(active, |b| b.primary())
                            .label(if active { "Active" } else { "Use" })
                            .on_click(move |_, _, cx| {
                                crate::app::presets::run_preset_op(cx, PresetOp::Select(index));
                            }),
                    )
                    .child(div().flex_1().min_w_0().child(Input::new(input).small()))
                    .child(
                        Button::new(("preset-delete", index))
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::Trash))
                            .tooltip("Delete preset")
                            .disabled(only_one)
                            .on_click(move |_, _, cx| {
                                crate::app::presets::run_preset_op(cx, PresetOp::Delete(index));
                            }),
                    )
            });

        v_flex()
            .gap_3()
            .child(
                div()
                    .text_xs()
                    .text_color(colors.muted_foreground)
                    .child(format!(
                        "A preset keeps the look and behaviour settings and the window's \
                         position and size; changes are saved into the active one. \
                         Shortcuts, proxy and updates are shared.{}",
                        switch_hint(&config::settings())
                    )),
            )
            .children(rows)
            .child(
                h_flex().child(
                    Button::new("preset-add")
                        .small()
                        .label("Add preset")
                        .on_click(|_, _, cx| crate::app::presets::run_preset_op(cx, PresetOp::Add)),
                ),
            )
            .into_any_element()
    }
}
