//! The Theme page.

use gpui_kit::component::Sizable as _;
use gpui_kit::component::color_picker::{ColorPicker, ColorPickerState};
use gpui_kit::component::h_flex;
use gpui_kit::*;

use super::layout::{Card, Row, setting_switch, toggle_row};
use super::{Field, SettingsWindow, reset_button, undo_button};
use crate::config;

impl SettingsWindow {
    pub(super) fn render_theme(&self, cx: &mut Context<Self>) -> Vec<Card> {
        let settings = config::settings();
        let highlight_row = |id: &'static str,
                             label: &'static str,
                             enabled: Field<bool>,
                             color: Field<String>,
                             picker: &Entity<ColorPickerState>| {
            let control = h_flex()
                .gap_2()
                .items_center()
                .child(ColorPicker::new(picker).xsmall())
                // As wide as the undo button, so that the colour stays in
                // place when it appears.
                .child(
                    div()
                        .w(px(20.0))
                        .flex_shrink_0()
                        .children(reset_button(id, enabled, cx)),
                )
                .child(setting_switch(id, label, enabled, cx));
            toggle_row(label, control, enabled, cx)
                .keywords("color")
                .reset(reset_button(&format!("{id}-color"), color, cx))
        };
        let palette_row =
            |(slot, label, picker): &(&'static str, &'static str, Entity<ColorPickerState>)| {
                let slot: &'static str = slot;
                let reset = settings.theme.get(slot).is_some().then(|| {
                    undo_button(&format!("theme-{slot}")).on_click(cx.listener(
                        move |this, _, window, cx| {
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
                        },
                    ))
                });
                Row::new(*label, ColorPicker::new(picker).xsmall())
                    .keywords("color palette")
                    .reset(reset)
            };
        let highlights = Card::titled("Highlights")
            .row(highlight_row(
                "highlight-mentions",
                "Highlight mentions",
                |s| &mut s.highlight_mentions,
                |s| &mut s.mention_color,
                &self.controls.mention_picker,
            ))
            .row(highlight_row(
                "highlight-own",
                "Highlight my messages",
                |s| &mut s.highlight_own,
                |s| &mut s.own_color,
                &self.controls.own_picker,
            ));
        let [text, tabs, controls] = PALETTE_CARDS.map(|heading| {
            let pickers = self.controls.theme_pickers.iter();
            Card::titled(heading).rows(
                pickers
                    .filter(|(slot, _, _)| palette_card(slot) == heading)
                    .map(palette_row),
            )
        });
        let controls =
            controls.note("Colour overrides on top of the bundled Catppuccin Frappé palette");
        vec![highlights, text, tabs, controls]
    }
}

/// The cards the palette's colours are split into.
const PALETTE_CARDS: [&str; 3] = ["Text and background", "Tabs", "Controls"];

/// The card of a palette colour; one without a card of its own is shown with
/// the controls.
fn palette_card(slot: &str) -> &'static str {
    match slot {
        "background" | "foreground" | "muted_foreground" | "link" | "selection" => PALETTE_CARDS[0],
        "tab_bar" | "tab_active" | "tab_active_foreground" | "tab_mention" => PALETTE_CARDS[1],
        _ => PALETTE_CARDS[2],
    }
}

/// The current value of a theme colour slot on `colors` (for a picker's
/// initial value when no override is set).
pub(super) fn theme_slot_color(c: gpui_kit::component::theme::ThemeColor, slot: &str) -> Hsla {
    crate::ui::theme::slot_color(c, slot).unwrap_or(c.background)
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui's glob brings its own `#[test]` along.
    use super::{PALETTE_CARDS, palette_card};
    use crate::config::ThemeOverrides;

    #[test]
    fn every_palette_colour_is_in_one_card() {
        let mut overrides = ThemeOverrides::default();
        let slots: Vec<&str> = overrides.slots_mut().iter().map(|slot| slot.0).collect();
        let per_card = PALETTE_CARDS.map(|heading| {
            let in_card = slots.iter().filter(|slot| palette_card(slot) == heading);
            in_card.count()
        });
        assert_eq!(per_card.iter().sum::<usize>(), slots.len());
        assert!(per_card.iter().all(|count| *count > 0), "{per_card:?}");
    }
}
