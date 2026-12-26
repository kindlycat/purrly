//! Keeping coloured text readable on its background.

use gpui_kit::*;

/// Minimum contrast ratio (WCAG AA for normal text) of text on its background.
pub(crate) const MIN_CONTRAST: f32 = 4.5;

/// Minimum contrast ratio of a user's name on the plain chat background. Names
/// are bold and known by their colour, so they are changed less than text.
const MIN_NAME_CONTRAST: f32 = 3.0;

/// Minimum contrast ratio of a user's name on the row it is really on, such as
/// a highlighted one. Low, so that a name has one colour in all usual rows.
const MIN_NAME_ROW_CONTRAST: f32 = 1.8;

/// WCAG relative luminance of a colour (sRGB, 0..1 range, alpha ignored).
fn luminance(c: Hsla) -> f32 {
    let rgb = c.to_rgb();
    let lin = |v: f32| {
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * lin(rgb.r) + 0.7152 * lin(rgb.g) + 0.0722 * lin(rgb.b)
}

/// WCAG contrast ratio between two colours (1..21).
pub(crate) fn contrast_ratio(a: Hsla, b: Hsla) -> f32 {
    let (la, lb) = (luminance(a), luminance(b));
    let (hi, lo) = if la > lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

/// Returns `color` adjusted so it stays readable on `bg`: if its contrast is
/// below [`MIN_CONTRAST`], its lightness is moved toward white (on dark
/// backgrounds) or black (on light ones) just far enough to pass, keeping
/// hue, saturation and alpha. The alpha is the user's choice, so it does not
/// count towards the contrast.
pub(crate) fn readable_on(color: Hsla, bg: Hsla) -> Hsla {
    with_contrast(color, bg, MIN_CONTRAST)
}

/// Returns the colour to show a user's name in: the one they chose, adjusted
/// by [`adjust_name`] unless the `adjust_nickname_colors` setting is off.
pub(crate) fn name_on(color: Hsla, chat_bg: Hsla, row_bg: Hsla) -> Hsla {
    if crate::config::settings().adjust_nickname_colors {
        adjust_name(color, chat_bg, row_bg)
    } else {
        color
    }
}

/// Returns a colour for a user's name, close to the one they chose. It is
/// adjusted to the plain chat background, `chat_bg`, to look the same in every
/// row, and to `row_bg` only where it would hardly be seen.
pub(crate) fn adjust_name(color: Hsla, chat_bg: Hsla, row_bg: Hsla) -> Hsla {
    let color = with_contrast(color, chat_bg, MIN_NAME_CONTRAST);
    with_contrast(color, row_bg, MIN_NAME_ROW_CONTRAST)
}

/// [`readable_on`] with a minimum contrast ratio of `min`.
fn with_contrast(color: Hsla, bg: Hsla, min: f32) -> Hsla {
    // Memoised: this runs for every visible row on every frame.
    fn bits(c: Hsla) -> [u32; 4] {
        [c.h.to_bits(), c.s.to_bits(), c.l.to_bits(), c.a.to_bits()]
    }
    type ReadableCache =
        std::cell::RefCell<std::collections::HashMap<([u32; 4], [u32; 4], u32), Hsla>>;
    let key = (bits(color), bits(bg), min.to_bits());
    thread_local! {
        static CACHE: ReadableCache = std::cell::RefCell::new(std::collections::HashMap::new());
    }
    if let Some(cached) = CACHE.with(|c| c.borrow().get(&key).copied()) {
        return cached;
    }
    let result = with_contrast_uncached(color, bg, min);
    CACHE.with(|c| {
        let mut cache = c.borrow_mut();
        if cache.len() > 4096 {
            cache.clear();
        }
        cache.insert(key, result);
    });
    result
}

fn with_contrast_uncached(color: Hsla, bg: Hsla, min: f32) -> Hsla {
    if contrast_ratio(color, bg) >= min {
        return color;
    }
    // Luminance at which white and black give the same contrast against `bg`.
    let lighten = luminance(bg) <= 0.1791;
    let (mut lo, mut hi) = (0.0f32, 1.0f32);
    for _ in 0..16 {
        let mid = (lo + hi) / 2.0;
        let passes = contrast_ratio(
            Hsla {
                l: mid,
                a: 1.0,
                ..color
            },
            bg,
        ) >= min;
        if passes == lighten {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    Hsla {
        l: if lighten { hi } else { lo },
        ..color
    }
}

#[cfg(test)]
mod tests {
    use super::{MIN_CONTRAST, contrast_ratio, readable_on};
    use crate::config::parse_hex_color;

    #[test]
    fn a_colour_made_readable_keeps_its_alpha() {
        let background = parse_hex_color("#303446").unwrap();
        let faint = parse_hex_color("#40445680").unwrap();
        let readable = readable_on(faint, background);
        assert_eq!(readable.a, faint.a);
        assert!(readable.l > faint.l);
        assert!(contrast_ratio(readable, background) >= MIN_CONTRAST);
    }
}
