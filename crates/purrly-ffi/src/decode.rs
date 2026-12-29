//! The frames of emote and badge images, for an app whose system does not give
//! them out one by one, as Android's.

use std::io::Cursor;

use image::codecs::{gif::GifDecoder, webp::WebPDecoder};
use image::{AnimationDecoder as _, ImageDecoder as _, ImageFormat, RgbaImage, imageops};

use crate::effects::{Frame, Frames, draw_effects};

/// Of longer animations only the start is kept.
const MAX_FRAMES: usize = 150;

/// The most bytes that the frames of an image take, well below what the app
/// keeps of all of them.
const MAX_BYTES: usize = 16 * 1024 * 1024;

/// An emote is small. Larger images are not decoded, so that none can use up
/// the memory of a phone.
const MAX_SIDE: u32 = 2048;

/// How wide a picture may be, in heights.
const MAX_RATIO: u32 = 6;

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct Decoded {
    pub width: u32,
    pub height: u32,
    /// One for an image that does not move.
    pub frames: Vec<DecodedFrame>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct DecodedFrame {
    /// RGBA, multiplied by the alpha.
    pub pixels: Vec<u8>,
    /// How long it is shown.
    pub millis: u32,
}

/// The frames of the image in the file at `path`, at most `height` pixels high.
/// With `effects` drawn into them, which are 0 for none. `None` if it cannot be
/// read. Slow: not for the main thread.
#[uniffi::export]
pub fn decode_image(path: String, height: u32, effects: u32) -> Option<Decoded> {
    let decoded = decode(&std::fs::read(path).ok()?, height)?;
    if effects == 0 {
        return Some(decoded);
    }
    with_effects(decoded, effects)
}

fn with_effects(image: Decoded, effects: u32) -> Option<Decoded> {
    let frame = |frame: DecodedFrame| Frame {
        pixels: swap_red_and_blue(frame.pixels),
        seconds: f64::from(frame.millis) / 1000.,
    };
    let drawn = draw_effects(
        Frames {
            width: image.width,
            height: image.height,
            frames: image.frames.into_iter().map(frame).collect(),
        },
        effects,
    );
    let frame = |frame: Frame| DecodedFrame {
        pixels: swap_red_and_blue(frame.pixels),
        millis: (frame.seconds * 1000.).round() as u32,
    };
    (!drawn.frames.is_empty()).then(|| Decoded {
        width: drawn.width,
        height: drawn.height,
        frames: drawn.frames.into_iter().map(frame).collect(),
    })
}

/// From RGBA to BGRA, or back.
fn swap_red_and_blue(mut pixels: Vec<u8>) -> Vec<u8> {
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    pixels
}

fn decode(bytes: &[u8], height: u32) -> Option<Decoded> {
    let mut frames = Vec::new();
    let mut size = (0, 0);
    let mut bytes_left = MAX_BYTES;
    // Returns whether there is room for another one.
    let mut add = |mut image: RgbaImage, millis: u32| {
        // Before it is made smaller, or what is clear would colour the edges.
        purrly_core::images::effects::premultiply(&mut image);
        let (width, tall) = image.dimensions();
        if tall > height && height > 0 {
            let width = (width * height).div_ceil(tall).min(height * MAX_RATIO);
            image = imageops::resize(&image, width.max(1), height, imageops::Triangle);
        }
        size = image.dimensions();
        frames.push(DecodedFrame {
            pixels: image.into_raw(),
            millis,
        });
        let bytes = frames.last().map_or(0, |frame| frame.pixels.len());
        bytes_left = bytes_left.saturating_sub(bytes);
        bytes_left >= bytes
    };
    match animation(bytes) {
        Some(animation) => {
            // What comes before a broken frame is kept.
            for frame in animation.map_while(Result::ok).take(MAX_FRAMES) {
                let (millis, per) = frame.delay().numer_denom_ms();
                let millis = millis / per.max(1);
                // As browsers do.
                let millis = if millis > 11 { millis } else { 100 };
                if !add(frame.into_buffer(), millis) {
                    break;
                }
            }
        }
        None => {
            let mut reader = image::ImageReader::new(Cursor::new(bytes))
                .with_guessed_format()
                .ok()?;
            let mut limits = image::Limits::default();
            limits.max_image_width = Some(MAX_SIDE);
            limits.max_image_height = Some(MAX_SIDE);
            reader.limits(limits);
            add(reader.decode().ok()?.into_rgba8(), 0);
        }
    }
    let (width, height) = size;
    (!frames.is_empty()).then_some(Decoded {
        width,
        height,
        frames,
    })
}

/// The frames of an animated GIF or WebP. `None` for any other image.
fn animation(bytes: &[u8]) -> Option<image::Frames<'_>> {
    let fits = |(width, height): (u32, u32)| width <= MAX_SIDE && height <= MAX_SIDE;
    match image::guess_format(bytes).ok()? {
        ImageFormat::Gif => {
            let decoder = GifDecoder::new(Cursor::new(bytes)).ok()?;
            fits(decoder.dimensions()).then(|| decoder.into_frames())
        }
        ImageFormat::WebP => {
            let mut decoder = WebPDecoder::new(Cursor::new(bytes)).ok()?;
            if !decoder.has_animation() || !fits(decoder.dimensions()) {
                return None;
            }
            let _ = decoder.set_background_color(image::Rgba([0, 0, 0, 0]));
            Some(decoder.into_frames())
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use image::codecs::gif::GifEncoder;
    use image::{Delay, Frame, Rgba};
    use purrly_core::emotes::effects::Effects;

    use super::{Decoded, DecodedFrame, ImageFormat, RgbaImage, decode, with_effects};
    use std::io::Cursor;

    fn frame(color: [u8; 4], millis: u32) -> Frame {
        let image = RgbaImage::from_pixel(56, 28, Rgba(color));
        Frame::from_parts(image, 0, 0, Delay::from_numer_denom_ms(millis, 1))
    }

    #[test]
    fn an_animation_keeps_its_frames_and_is_made_smaller() {
        let mut bytes = Vec::new();
        let frames = [frame([255, 0, 0, 255], 200), frame([0, 0, 255, 255], 0)];
        GifEncoder::new(&mut bytes).encode_frames(frames).unwrap();
        let decoded = decode(&bytes, 14).unwrap();
        assert_eq!((decoded.width, decoded.height), (28, 14));
        let millis: Vec<_> = decoded.frames.iter().map(|f| f.millis).collect();
        assert_eq!(millis, [200, 100]);
        assert_eq!(decoded.frames[0].pixels[..4], [255, 0, 0, 255]);
    }

    #[test]
    fn a_large_animation_is_cut_short() {
        let side = 1024;
        let image = |shade: u8| RgbaImage::from_pixel(side, side, Rgba([shade, 0, 0, 255]));
        let delay = Delay::from_numer_denom_ms(100, 1);
        let frames = (0..6).map(|at| Frame::from_parts(image(at * 40), 0, 0, delay));
        let mut bytes = Vec::new();
        GifEncoder::new_with_speed(&mut bytes, 30)
            .encode_frames(frames)
            .unwrap();
        assert_eq!(decode(&bytes, side).unwrap().frames.len(), 4);
    }

    #[test]
    fn effects_keep_the_colors() {
        let image = Decoded {
            width: 28,
            height: 28,
            frames: vec![DecodedFrame {
                pixels: [200, 100, 0, 255].repeat(28 * 28),
                millis: 0,
            }],
        };
        let turned = with_effects(image, Effects::FLIP_X.bits()).unwrap();
        assert_eq!((turned.width, turned.frames.len()), (28, 1));
        assert_eq!(turned.frames[0].pixels[..4], [200, 100, 0, 255]);
    }

    #[test]
    fn a_still_image_is_multiplied_by_its_alpha() {
        let mut bytes = Vec::new();
        RgbaImage::from_pixel(4, 4, Rgba([200, 100, 0, 128]))
            .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
            .unwrap();
        let decoded = decode(&bytes, 28).unwrap();
        assert_eq!((decoded.width, decoded.frames.len()), (4, 1));
        assert_eq!(decoded.frames[0].pixels[..4], [100, 50, 0, 128]);
        assert_eq!(decode(b"not an image", 28), None);
    }
}
