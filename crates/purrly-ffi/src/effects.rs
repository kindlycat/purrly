//! The effects of BetterTTV and FrankerFaceZ on emotes. The apps get them as a
//! number, which they only pass on.

use purrly_core::emotes::effects::Effects;
use purrly_core::images::effects::{Source, apply, margin, premultiply, size_with, unpremultiply};

/// The most bytes that the frames of a movement take.
const MAX_BYTES: usize = 8 * 1024 * 1024;

/// The room an emote needs. A movement also draws outside of that, by up to the
/// margins on either side.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct EmoteSize {
    pub width: f32,
    pub height: f32,
    pub margin_x: f32,
    pub margin_y: f32,
}

/// For an emote that is `width` by `height` without `effects`.
#[uniffi::export]
pub fn emote_size(effects: u32, width: f32, height: f32) -> EmoteSize {
    let effects = Effects::from_bits(effects);
    let (width, height) = size_with(effects, width, height);
    let (margin_x, margin_y) = margin(effects, width, height);
    EmoteSize {
        width,
        height,
        margin_x,
        margin_y,
    }
}

/// Frames of the same size.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct Frames {
    pub width: u32,
    pub height: u32,
    pub frames: Vec<Frame>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct Frame {
    /// BGRA, multiplied by the alpha.
    pub pixels: Vec<u8>,
    /// How long it is shown.
    pub seconds: f64,
}

/// The image with `effects`, with room for the margins of [`EmoteSize`]. Slow:
/// not for the main thread.
#[uniffi::export]
pub fn draw_effects(image: Frames, effects: u32) -> Frames {
    let (width, height) = (image.width, image.height);
    let source = |mut frame: Frame| {
        unpremultiply(&mut frame.pixels);
        let pixels = image::RgbaImage::from_raw(width, height, frame.pixels)?;
        let ms = (frame.seconds * 1000.0).round() as u32;
        let delay = image::Delay::from_numer_denom_ms(ms, 1);
        Some((Source::new(pixels, 0)?, delay))
    };
    let (sources, delays): (Vec<_>, Vec<_>) = image.frames.into_iter().filter_map(source).unzip();
    let effects = Effects::from_bits(effects);
    let drawn = apply(&sources, &delays, effects, false, MAX_BYTES);
    let size = drawn.first().map(|frame| (frame.width, frame.height));
    let (width, height) = size.unwrap_or_default();
    let frame = |mut frame: purrly_core::images::effects::Drawn| {
        premultiply(&mut frame.pixels);
        Frame {
            pixels: frame.pixels,
            seconds: std::time::Duration::from(frame.delay).as_secs_f64(),
        }
    };
    Frames {
        width,
        height,
        frames: drawn.into_iter().map(frame).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_moving_emote_fits_into_the_room_it_is_given() {
        let image = Frames {
            width: 28,
            height: 28,
            frames: vec![Frame {
                pixels: [0, 0, 128, 128].repeat(28 * 28),
                seconds: 0.0,
            }],
        };
        let spin = Effects::SPIN.bits();
        let drawn = draw_effects(image.clone(), spin);
        let size = emote_size(spin, 28.0, 28.0);
        let near = |pixels: u32, room: f32| (pixels as f32 - room).abs() <= 1.0;
        assert!(near(drawn.width, size.width + 2.0 * size.margin_x));
        assert!(near(drawn.height, size.height + 2.0 * size.margin_y));
        let length: f64 = drawn.frames.iter().map(|frame| frame.seconds).sum();
        assert!((length - 1.5).abs() < 0.01);
        let middle = ((drawn.height / 2 * drawn.width + drawn.width / 2) * 4) as usize;
        for frame in &drawn.frames {
            assert_eq!(frame.pixels[middle..middle + 4], [0, 0, 128, 128]);
        }
        let turned = draw_effects(image, Effects::FLIP_X.bits());
        assert_eq!((turned.frames.len(), turned.width), (1, 28));
    }
}
