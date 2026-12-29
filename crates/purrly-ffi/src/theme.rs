//! The themes of Purrly for the mobile apps, with the colours mixed as the
//! desktop app does it, see its `ui/style.rs`. All colours are `0xrrggbb`.

use crate::row::Highlight;

/// The themes from `themes/`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum Theme {
    Latte,
    RosePineDawn,
    GithubLight,
    Frappe,
    Macchiato,
    Mocha,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ThemeColors {
    pub name: String,
    pub is_dark: bool,
    /// Of the chat and the bars around it, a bit darker than the popups.
    pub background: u32,
    /// Of dialogs and sheets.
    pub popup: u32,
    /// Of every other message, if they alternate.
    pub other: u32,
    /// The message field, and the cards in sheets.
    pub field: u32,
    /// Buttons with a text.
    pub secondary: u32,
    /// Around things, and behind the selected tab.
    pub border: u32,
    /// Lines between messages.
    pub separator: u32,
    /// The cards of predictions and polls: what appears by itself stands out more.
    pub notice: u32,
    pub notice_border: u32,
    pub notice_control: u32,
    pub text: u32,
    pub muted: u32,
    pub link: u32,
    pub red: u32,
    pub green: u32,
    pub blue: u32,
    pub purple: u32,
    pub orange: u32,
    pub teal: u32,
    pub pink: u32,
    pub yellow: u32,
}

/// What a theme itself says.
struct Base {
    name: &'static str,
    base: u32,
    text: u32,
    muted: u32,
    link: u32,
    border: u32,
    secondary: u32,
    red: u32,
    green: u32,
    blue: u32,
    purple: u32,
    orange: u32,
    teal: u32,
    pink: u32,
    yellow: u32,
}

impl Theme {
    #[rustfmt::skip]
    fn base(self) -> Base {
        match self {
            Self::Latte => Base {
                name: "Latte", base: 0xeff1f5, text: 0x4c4f69, muted: 0x5c5f77, link: 0x1e66f5,
                border: 0xbcc0cc, secondary: 0xccd0da, red: 0xd20f39, green: 0x40a02b, blue: 0x1e66f5,
                purple: 0x8839ef, orange: 0xfe640b, teal: 0x179299, pink: 0xea76cb, yellow: 0xdf8e1d,
            },
            Self::RosePineDawn => Base {
                name: "Rosé Pine Dawn", base: 0xfaf4ed, text: 0x575279, muted: 0x656084, link: 0x286983,
                border: 0xcecacd, secondary: 0xdfdad9, red: 0xb4637a, green: 0x56949f, blue: 0x286983,
                purple: 0x907aa9, orange: 0xd7827e, teal: 0x56949f, pink: 0xd7827e, yellow: 0xea9d34,
            },
            Self::GithubLight => Base {
                name: "GitHub Light", base: 0xffffff, text: 0x1f2328, muted: 0x59636e, link: 0x0969da,
                border: 0xc8d1da, secondary: 0xdae0e7, red: 0xcf222e, green: 0x1a7f37, blue: 0x0969da,
                purple: 0x8250df, orange: 0xbc4c00, teal: 0x127e81, pink: 0xbf3989, yellow: 0x9a6700,
            },
            Self::Frappe => Base {
                name: "Frappé", base: 0x303446, text: 0xc6d0f5, muted: 0xa5adce, link: 0x8caaee,
                border: 0x51576d, secondary: 0x414559, red: 0xe78284, green: 0xa6d189, blue: 0x8caaee,
                purple: 0xca9ee6, orange: 0xef9f76, teal: 0x81c8be, pink: 0xf4b8e4, yellow: 0xe5c890,
            },
            Self::Macchiato => Base {
                name: "Macchiato", base: 0x24273a, text: 0xcad3f5, muted: 0xa5adcb, link: 0x8aadf4,
                border: 0x494d64, secondary: 0x363a4f, red: 0xed8796, green: 0xa6da95, blue: 0x8aadf4,
                purple: 0xc6a0f6, orange: 0xf5a97f, teal: 0x8bd5ca, pink: 0xf5bde6, yellow: 0xeed49f,
            },
            Self::Mocha => Base {
                name: "Mocha", base: 0x1e1e2e, text: 0xcdd6f4, muted: 0xa6adc8, link: 0x89b4fa,
                border: 0x45475a, secondary: 0x313244, red: 0xf38ba8, green: 0xa6e3a1, blue: 0x89b4fa,
                purple: 0xcba6f7, orange: 0xfab387, teal: 0x94e2d5, pink: 0xf5c2e7, yellow: 0xf9e2af,
            },
        }
    }
}

#[uniffi::export]
pub fn theme_colors(theme: Theme) -> ThemeColors {
    let base = theme.base();
    let popup = base.base;
    let [red, green, blue] = parts(popup);
    let is_dark = u32::from(red.max(green).max(blue)) + u32::from(red.min(green).min(blue)) <= 255;
    // As much on a light theme would be a dull grey.
    let background = mix_colors(popup, 0x000000, if is_dark { 0.08 } else { 0.03 });
    // On a warm background a cold accent would give a dull grey.
    let tint = if red > blue { base.yellow } else { base.link };
    let notice = mix_colors(popup, tint, if is_dark { 0.12 } else { 0.1 });
    ThemeColors {
        name: base.name.to_string(),
        is_dark,
        background,
        popup,
        other: mix_colors(background, base.secondary, 0.35),
        field: mix_colors(background, base.secondary, 0.67),
        secondary: base.secondary,
        border: base.border,
        separator: mix_colors(background, base.border, 0.6),
        notice,
        notice_border: mix_colors(notice, tint, 0.6),
        notice_control: mix_colors(notice, tint, 0.16),
        text: base.text,
        muted: base.muted,
        link: base.link,
        red: base.red,
        green: base.green,
        blue: base.blue,
        purple: base.purple,
        orange: base.orange,
        teal: base.teal,
        pink: base.pink,
        yellow: base.yellow,
    }
}

/// The colours of a row that stands out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct HighlightColors {
    pub background: u32,
    /// Of the label above an announcement or a raid.
    pub label: u32,
}

/// `chosen` is the user's own colour for it, if there is one.
#[uniffi::export]
pub fn highlight_colors(
    theme: Theme,
    highlight: Highlight,
    chosen: Option<u32>,
) -> HighlightColors {
    let base = theme.base();
    let (color, share) = match highlight {
        Highlight::Announcement { color } => {
            let color = match color.as_str() {
                "BLUE" => base.blue,
                "GREEN" => base.green,
                "ORANGE" => base.orange,
                "PURPLE" => base.purple,
                _ => base.teal,
            };
            (color, 0.22)
        }
        Highlight::Raid => (base.blue, 0.22),
        Highlight::Event => (base.pink, 0.18),
        Highlight::Held => (base.blue, 0.18),
        Highlight::Own => (base.green, 0.18),
        Highlight::First => (base.purple, 0.18),
        Highlight::Mention => (base.red, 0.2),
    };
    let color = chosen.unwrap_or(color);
    let background = mix_colors(theme_colors(theme).background, color, share);
    HighlightColors {
        background,
        label: readable_color(color, background),
    }
}

/// `color` with so much of `other` over it, from 0 to 1.
#[uniffi::export]
pub fn mix_colors(color: u32, other: u32, share: f32) -> u32 {
    let (a, b) = (parts(color), parts(other));
    let mix = |at: usize| {
        let (a, b) = (f32::from(a[at]), f32::from(b[at]));
        (a + (b - a) * share).round() as u8
    };
    u32::from_be_bytes([0, mix(0), mix(1), mix(2)])
}

/// `color`, mixed with white or black until it can be read on `background`.
#[uniffi::export]
pub fn readable_color(color: u32, background: u32) -> u32 {
    let behind = luminance(background);
    // There, white and black can be read equally well.
    let end = if behind <= 0.1791 { 0xffffff } else { 0x000000 };
    (0..20)
        .map(|step| mix_colors(color, end, step as f32 / 20.))
        .find(|mixed| {
            let own = luminance(*mixed);
            (own.max(behind) + 0.05) / (own.min(behind) + 0.05) >= 3.
        })
        .unwrap_or(end)
}

/// Red, green and blue.
fn parts(color: u32) -> [u8; 3] {
    let [_, red, green, blue] = color.to_be_bytes();
    [red, green, blue]
}

/// As WCAG defines it.
fn luminance(color: u32) -> f64 {
    let [red, green, blue] = parts(color).map(|part| {
        let part = f64::from(part) / 255.;
        if part <= 0.04045 {
            part / 12.92
        } else {
            ((part + 0.055) / 1.055).powf(2.4)
        }
    });
    0.2126 * red + 0.7152 * green + 0.0722 * blue
}

#[cfg(test)]
mod tests {
    use super::{Highlight, Theme, highlight_colors, mix_colors, readable_color, theme_colors};

    #[test]
    fn colors_are_mixed_by_their_share() {
        assert_eq!(mix_colors(0x102030, 0xffffff, 0.), 0x102030);
        assert_eq!(mix_colors(0x102030, 0xffffff, 1.), 0xffffff);
        assert_eq!(mix_colors(0x000000, 0xff6400, 0.5), 0x803200);
    }

    #[test]
    fn themes_know_whether_they_are_dark() {
        assert!(!theme_colors(Theme::RosePineDawn).is_dark);
        assert!(theme_colors(Theme::Frappe).is_dark);
    }

    #[test]
    fn a_color_is_changed_only_if_it_cannot_be_read() {
        assert_eq!(readable_color(0xffffff, 0x000000), 0xffffff);
        assert_ne!(readable_color(0x101010, 0x000000), 0x101010);
        assert_ne!(readable_color(0xf0f0f0, 0xffffff), 0xf0f0f0);
    }

    #[test]
    fn a_chosen_color_replaces_that_of_the_theme() {
        let usual = highlight_colors(Theme::Mocha, Highlight::Mention, None);
        let chosen = highlight_colors(Theme::Mocha, Highlight::Mention, Some(0x00ff00));
        assert_ne!(usual.background, chosen.background);
    }
}
