//! The Presets page.

use gpui::prelude::FluentBuilder as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::Icon;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::h_flex;
use gpui_kit::component::input::Input;
use gpui_kit::*;

use super::SettingsWindow;
use super::layout::{Card, pill_button};
use super::shortcuts::format_key_binding;
use crate::app::presets::PresetOp;
use crate::config::{self, Settings};

/// What else the search finds the presets by.
const KEYWORDS: &str = "profiles add new delete rename switch";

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
    pub(super) fn render_presets(&self) -> Vec<Card> {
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
                        pill_button(("preset-use", index))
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

        let add = h_flex().child(
            pill_button("preset-add")
                .icon(Icon::new(IconName::Plus))
                .label("Add preset")
                .on_click(|_, _, cx| crate::app::presets::run_preset_op(cx, PresetOp::Add)),
        );
        let note = format!(
            "A preset keeps the look and behaviour settings and the window's \
             position and size; changes are saved into the active one. \
             Shortcuts, proxy and updates are shared.{}",
            switch_hint(&config::settings())
        );

        // The names are not searched: a row would vanish while its name is
        // being changed.
        let card = rows.fold(Card::new(), |card, row| card.custom_row(KEYWORDS, row));
        vec![card.custom_row(KEYWORDS, add).note(note)]
    }
}
