//! Keeping coloured text readable on its background.

use gpui_kit::*;

/// Minimum contrast ratio (WCAG AA for normal text) of text on its background.
pub(crate) const MIN_CONTRAST: f32 = 4.5;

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
    // Memoised: this runs for every visible row on every frame.
    fn bits(c: Hsla) -> [u32; 4] {
        [c.h.to_bits(), c.s.to_bits(), c.l.to_bits(), c.a.to_bits()]
    }
    type ReadableCache = std::cell::RefCell<std::collections::HashMap<([u32; 4], [u32; 4]), Hsla>>;
    let key = (bits(color), bits(bg));
    thread_local! {
        static CACHE: ReadableCache = std::cell::RefCell::new(std::collections::HashMap::new());
    }
    if let Some(cached) = CACHE.with(|c| c.borrow().get(&key).copied()) {
        return cached;
    }
    let result = readable_on_uncached(color, bg);
    CACHE.with(|c| {
        let mut cache = c.borrow_mut();
        if cache.len() > 4096 {
            cache.clear();
        }
        cache.insert(key, result);
    });
    result
}

fn readable_on_uncached(color: Hsla, bg: Hsla) -> Hsla {
    if contrast_ratio(color, bg) >= MIN_CONTRAST {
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
        ) >= MIN_CONTRAST;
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
