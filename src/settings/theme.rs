//! The Theme page.

use gpui::prelude::FluentBuilder as _;
use gpui_kit::component::color_picker::{ColorPicker, ColorPickerState};
use gpui_kit::component::{ActiveTheme as _, Sizable as _};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::*;

use super::layout::{Card, Row, segmented, setting_switch, toggle_row};
use super::{Field, SettingsWindow, reset_button, undo_button};
use crate::config;
use crate::ui::theme::{ColorScheme, Flavor, system_is_dark};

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
                            // Bring the picker back to the theme's own
                            // colour (`cx.theme()` still holds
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
        let theme = Card::new()
            .custom_row(
                "Color scheme auto light dark system mode appearance theme",
                self.render_color_scheme(cx),
            )
            .row(flavor_row(
                "light-theme",
                "Light theme",
                Flavor::LIGHT,
                Flavor::light_from_key(&settings.light_flavor),
                |s, flavor| s.set_light_flavor(flavor, system_is_dark()),
                cx,
            ))
            .row(flavor_row(
                "dark-theme",
                "Dark theme",
                Flavor::DARK,
                Flavor::dark_from_key(&settings.dark_flavor),
                |s, flavor| s.set_dark_flavor(flavor, system_is_dark()),
                cx,
            ));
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
            controls.note("Your colours replace the theme's. Each theme keeps its own changes.");
        vec![theme, highlights, text, tabs, controls]
    }

    /// The choice between following the system, light and dark, as pictures.
    fn render_color_scheme(&self, cx: &Context<Self>) -> Div {
        let colors = cx.theme().colors;
        let chosen = ColorScheme::from_key(&config::settings().color_scheme);
        let reset = (chosen != ColorScheme::Auto).then(|| {
            undo_button("color-scheme").on_click(cx.listener(|this, _, _window, cx| {
                this.update_settings(cx, |s| {
                    s.set_color_scheme(ColorScheme::Auto, system_is_dark());
                });
            }))
        });
        let options = ColorScheme::ALL.map(|scheme| {
            let selected = scheme == chosen;
            v_flex()
                .id(ElementId::Name(
                    format!("color-scheme-{}", scheme.key()).into(),
                ))
                .gap_1()
                .items_center()
                .cursor_pointer()
                .child(
                    // The frame is always there, so that nothing moves.
                    div()
                        .p(px(2.0))
                        .rounded(px(15.0))
                        .border_2()
                        .border_color(if selected {
                            colors.primary
                        } else {
                            gpui::transparent_black()
                        })
                        .child(img(scheme_picture(scheme)).w(px(108.0)).h(px(84.0))),
                )
                .child(
                    div()
                        .text_sm()
                        .when(selected, |el| el.font_weight(FontWeight::SEMIBOLD))
                        .when(!selected, |el| el.text_color(colors.muted_foreground))
                        .child(scheme.label()),
                )
                .on_click(cx.listener(move |this, _, _window, cx| {
                    this.update_settings(cx, |s| s.set_color_scheme(scheme, system_is_dark()));
                }))
        });
        v_flex()
            .w_full()
            .gap_1()
            .child(
                h_flex()
                    .h(px(20.0))
                    .justify_between()
                    .text_sm()
                    .child("Color scheme")
                    .children(reset),
            )
            // The pictures, not their frames, line up with the text.
            .child(h_flex().ml(px(-4.0)).flex_wrap().gap_2().children(options))
    }
}

/// The choice of the theme for the light or the dark scheme. The first option
/// is the default.
fn flavor_row(
    id: &'static str,
    label: &'static str,
    options: [Flavor; 3],
    chosen: Flavor,
    set: fn(&mut config::Settings, Flavor),
    cx: &Context<SettingsWindow>,
) -> Row {
    let default = options[0];
    let choice = segmented(
        id,
        options.map(|option| (option, option.label().into(), option == chosen)),
        set,
        cx,
    );
    let reset = (chosen != default).then(|| {
        undo_button(id).on_click(cx.listener(move |this, _, _window, cx| {
            this.update_settings(cx, |s| set(s, default));
        }))
    });
    Row::new(label, choice)
        .keywords("color palette flavor mode catppuccin latte frappe frappé macchiato mocha rose rosé pine dawn github")
        .reset(reset)
}

/// A small window in the colours of the scheme.
fn scheme_picture(scheme: ColorScheme) -> std::sync::Arc<Image> {
    static PICTURES: std::sync::LazyLock<[std::sync::Arc<Image>; 3]> =
        std::sync::LazyLock::new(|| {
            [
                include_bytes!("../../assets/scheme-auto.svg").as_slice(),
                include_bytes!("../../assets/scheme-light.svg").as_slice(),
                include_bytes!("../../assets/scheme-dark.svg").as_slice(),
            ]
            .map(|svg| Image::from_bytes(ImageFormat::Svg, svg.to_vec()).into())
        });
    let [auto, light, dark] = &*PICTURES;
    match scheme {
        ColorScheme::Auto => auto,
        ColorScheme::Light => light,
        ColorScheme::Dark => dark,
    }
    .clone()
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
