//! The frames of emote and badge images. Android does not give them out one by
//! one, and iOS does so more slowly.

use std::io::Cursor;

use image::codecs::{gif::GifDecoder, webp::WebPDecoder};
use image::{AnimationDecoder as _, ImageDecoder as _, ImageFormat, RgbaImage, imageops};

use crate::effects::{self, draw_effects};

/// Of longer animations only every other frame is kept, or every fourth, and so
/// on.
const MAX_FRAMES: usize = 150;

/// Nothing after so many frames of an animation is read.
const MAX_READ: usize = 3000;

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
    /// Whether the animation goes on after these, as asked for.
    pub cut: bool,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct DecodedFrame {
    /// RGBA, multiplied by the alpha.
    pub pixels: Vec<u8>,
    /// How long it is shown.
    pub millis: u32,
}

/// The frames of the image in the file at `path`, at most `height` pixels high.
/// With `effects` drawn into them, which are 0 for none. Of an animation only
/// the first `length` milliseconds, or all if it is 0. `None` if it cannot be
/// read. Slow: not for the main thread.
#[uniffi::export(default(length = 0))]
pub fn decode_image(path: String, height: u32, effects: u32, length: u32) -> Option<Decoded> {
    let decoded = decode(&std::fs::read(path).ok()?, height, length)?;
    if effects == 0 {
        return Some(decoded);
    }
    with_effects(decoded, effects)
}

fn with_effects(image: Decoded, effects: u32) -> Option<Decoded> {
    let frame = |frame: DecodedFrame| effects::Frame {
        pixels: swap_red_and_blue(frame.pixels),
        seconds: f64::from(frame.millis) / 1000.,
    };
    let cut = image.cut;
    let drawn = draw_effects(
        effects::Frames {
            width: image.width,
            height: image.height,
            frames: image.frames.into_iter().map(frame).collect(),
        },
        effects,
    );
    let frame = |frame: effects::Frame| DecodedFrame {
        pixels: swap_red_and_blue(frame.pixels),
        millis: (frame.seconds * 1000.).round() as u32,
    };
    (!drawn.frames.is_empty()).then(|| Decoded {
        width: drawn.width,
        height: drawn.height,
        frames: drawn.frames.into_iter().map(frame).collect(),
        cut,
    })
}

/// From RGBA to BGRA, or back.
fn swap_red_and_blue(mut pixels: Vec<u8>) -> Vec<u8> {
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    pixels
}

fn decode(bytes: &[u8], height: u32, length: u32) -> Option<Decoded> {
    let mut frames = Frames::default();
    let mut cut = false;
    match animation(bytes) {
        Some(animation) => {
            let mut time = 0;
            // What comes before a broken frame is kept.
            for frame in animation.map_while(Result::ok).take(MAX_READ) {
                // One more was read to know that there is one.
                if length > 0 && time >= length {
                    cut = true;
                    break;
                }
                let (millis, per) = frame.delay().numer_denom_ms();
                let millis = millis / per.max(1);
                // As browsers do.
                let millis = if millis > 11 { millis } else { 100 };
                time += millis;
                frames.add(millis, height, || frame.into_buffer());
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
            let image = reader.decode().ok()?.into_rgba8();
            frames.add(0, height, || image);
        }
    }
    let (width, height) = frames.size;
    (!frames.kept.is_empty()).then_some(Decoded {
        width,
        height,
        frames: frames.kept,
        cut,
    })
}

/// The frames that are kept of an image, spread over all of it.
struct Frames {
    kept: Vec<DecodedFrame>,
    size: (u32, u32),
    /// Every how many frames one is kept.
    step: usize,
    /// How many came.
    seen: usize,
}

impl Default for Frames {
    fn default() -> Self {
        Self {
            kept: Vec::new(),
            size: (0, 0),
            step: 1,
            seen: 0,
        }
    }
}

impl Frames {
    /// Takes the next frame, which `image` makes if it is kept. Otherwise the one
    /// before it is shown for longer.
    fn add(&mut self, millis: u32, height: u32, image: impl FnOnce() -> RgbaImage) {
        let at = self.seen;
        self.seen += 1;
        let bytes = self.kept.first().map_or(0, |frame| frame.pixels.len());
        let room = MAX_BYTES
            .checked_div(bytes)
            .map_or(MAX_FRAMES, |fit| fit.clamp(1, MAX_FRAMES));
        if at.is_multiple_of(self.step) && self.kept.len() >= room && room > 1 {
            self.thin();
        }
        if !at.is_multiple_of(self.step) || self.kept.len() >= room {
            if let Some(last) = self.kept.last_mut() {
                last.millis += millis;
            }
            return;
        }
        let mut image = image();
        // Before it is made smaller, or what is clear would colour the edges.
        purrly_core::images::effects::premultiply(&mut image);
        let (width, tall) = image.dimensions();
        if tall > height && height > 0 {
            let width = (width * height).div_ceil(tall).min(height * MAX_RATIO);
            image = imageops::resize(&image, width.max(1), height, imageops::Triangle);
        }
        self.size = image.dimensions();
        self.kept.push(DecodedFrame {
            pixels: image.into_raw(),
            millis,
        });
    }

    /// Keeps every other one, each for the time of two.
    fn thin(&mut self) {
        self.step *= 2;
        let mut all = std::mem::take(&mut self.kept).into_iter();
        while let Some(mut frame) = all.next() {
            frame.millis += all.next().map_or(0, |next| next.millis);
            self.kept.push(frame);
        }
    }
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
        let decoded = decode(&bytes, 14, 0).unwrap();
        assert_eq!((decoded.width, decoded.height), (28, 14));
        let millis: Vec<_> = decoded.frames.iter().map(|f| f.millis).collect();
        assert_eq!(millis, [200, 100]);
        assert_eq!(decoded.frames[0].pixels[..4], [255, 0, 0, 255]);
    }

    #[test]
    fn a_large_animation_loses_frames_but_no_time() {
        let side = 1024;
        let image = |shade: u8| RgbaImage::from_pixel(side, side, Rgba([shade, 0, 0, 255]));
        let delay = Delay::from_numer_denom_ms(100, 1);
        let frames = (0..6).map(|at| Frame::from_parts(image(at * 40), 0, 0, delay));
        let mut bytes = Vec::new();
        GifEncoder::new_with_speed(&mut bytes, 30)
            .encode_frames(frames)
            .unwrap();
        let decoded = decode(&bytes, side, 0).unwrap();
        let millis: Vec<_> = decoded.frames.iter().map(|f| f.millis).collect();
        assert_eq!(millis, [200, 200, 200]);
    }

    #[test]
    fn the_start_of_an_animation_tells_that_more_follows() {
        let mut bytes = Vec::new();
        let frames = [frame([255, 0, 0, 255], 200), frame([0, 0, 255, 255], 200)];
        GifEncoder::new(&mut bytes).encode_frames(frames).unwrap();
        let start = decode(&bytes, 14, 200).unwrap();
        assert_eq!((start.frames.len(), start.cut), (1, true));
        let all = decode(&bytes, 14, 400).unwrap();
        assert_eq!((all.frames.len(), all.cut), (2, false));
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
            cut: false,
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
        let decoded = decode(&bytes, 28, 0).unwrap();
        assert_eq!((decoded.width, decoded.frames.len()), (4, 1));
        assert_eq!(decoded.frames[0].pixels[..4], [100, 50, 0, 128]);
        assert_eq!(decode(b"not an image", 28, 0), None);
    }
}
