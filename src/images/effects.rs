//! Emote images with the effects of BetterTTV and FrankerFaceZ applied.
//!
//! They are drawn into the pixels (see [`purrly_core::images::effects`]), since
//! GPUI paints an image only upright and in its own colours.
//!
//! An image with effects goes by the path of the image file with the effects
//! added to its name, though there is no such file. So it is cached, dropped and
//! animated like any other (see [`super::decoded`]).

use std::sync::Arc;

use gpui_kit::{Bounds, ImageSource, Pixels, RenderImage, Resource, point, px, size};

pub use purrly_core::images::effects::size_with;
use purrly_core::images::effects::{self as drawing, Source, margin};

use super::padding::{IMAGE_PAD, pad_frame};
use crate::emotes::effects::Effects;

/// What comes between the name of an image file and the effects on it.
const MARK: &str = ".effects-";

/// The image `source` with `effects`; itself while it is not on the disk.
pub fn with_effects(source: ImageSource, effects: Effects) -> ImageSource {
    let effects = effects.without(Effects::JOINED);
    match &source {
        ImageSource::Resource(Resource::Path(path)) if !effects.is_empty() => {
            let mut path = path.as_os_str().to_owned();
            path.push(format!("{MARK}{:x}", effects.bits()));
            std::path::PathBuf::from(path).into()
        }
        _ => source,
    }
}

/// The image file and the effects that `resource` stands for, if it is one from
/// [`with_effects`].
pub(super) fn split(resource: &Resource) -> Option<(Resource, Effects)> {
    let Resource::Path(path) = resource else {
        return None;
    };
    let (_, bits) = path.file_name()?.to_str()?.rsplit_once(MARK)?;
    let effects = Effects::from_bits(u32::from_str_radix(bits, 16).ok()?);
    let path = path.to_str()?;
    let file = &path[..path.len() - bits.len() - MARK.len()];
    Some((Resource::Path(std::path::Path::new(file).into()), effects))
}

/// Where to draw `resource` whose place is `bounds`: an effect that moves an
/// emote also draws around that.
pub fn drawn_bounds(resource: &Resource, bounds: Bounds<Pixels>) -> Bounds<Pixels> {
    let Some((_, effects)) = split(resource) else {
        return bounds;
    };
    let (w, h) = (bounds.size.width, bounds.size.height);
    let (x, y) = margin(effects, w.as_f32(), h.as_f32());
    Bounds::new(
        point(bounds.origin.x - px(x), bounds.origin.y - px(y)),
        size(w + px(2.0 * x), h + px(2.0 * y)),
    )
}

/// The most bytes that the frames of a movement take.
const MAX_BYTES: usize = 12 * 1024 * 1024;

/// The image with `effects` of the decoded and padded `image`. If `still`, only
/// one frame, without any movement.
pub(super) fn apply(image: &RenderImage, effects: Effects, still: bool) -> Option<RenderImage> {
    let first = super::decoded::empty_frames(image);
    let count = image.frame_count();
    let indexes = if still { first..first + 1 } else { 0..count };
    let source = |index: usize| {
        let size = image.size(index);
        let (w, h) = (size.width.0 as u32, size.height.0 as u32);
        let pixels = image::RgbaImage::from_raw(w, h, image.as_bytes(index)?.to_vec())?;
        Some((Source::new(pixels, IMAGE_PAD)?, image.delay(index)))
    };
    let (sources, delays): (Vec<_>, Vec<_>) = indexes.filter_map(source).unzip();
    let drawn = drawing::apply(&sources, &delays, effects, still, MAX_BYTES);
    let frames: smallvec::SmallVec<[image::Frame; 1]> = drawn
        .into_iter()
        .map(|frame| {
            let buffer = pad_frame(&frame.pixels, frame.width, frame.height);
            image::Frame::from_parts(buffer, 0, 0, frame.delay)
        })
        .collect();
    (!frames.is_empty()).then(|| RenderImage::new(frames))
}

/// The asset of an image from [`with_effects`], and whether it is a still one.
pub(super) enum EffectLoader {}

impl gpui_kit::Asset for EffectLoader {
    type Source = (Resource, bool);
    type Output = Result<Arc<RenderImage>, gpui_kit::ImageCacheError>;

    fn load(
        (resource, still): Self::Source,
        cx: &mut gpui_kit::App,
    ) -> impl std::future::Future<Output = Self::Output> + Send + 'static {
        let (file, effects) = split(&resource).unwrap_or((resource, Effects::default()));
        let length = if still {
            std::time::Duration::ZERO
        } else {
            std::time::Duration::MAX
        };
        let executor = cx.background_executor().clone();
        let loaded = super::decoded::load_padded(file, length, cx);
        async move {
            let drawn = executor.spawn(async move {
                let (image, _) = loaded.await?;
                Ok(match apply(&image, effects, still) {
                    Some(drawn) => Arc::new(drawn),
                    None => image,
                })
            });
            drawn.await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RED: [u8; 4] = [0, 0, 255, 255];
    const BLUE: [u8; 4] = [255, 0, 0, 255];
    const GREEN: [u8; 4] = [0, 255, 0, 255];
    const WHITE: [u8; 4] = [255, 255, 255, 255];

    /// A padded image of `count` frames, 20 by 20: red and blue at the top, green
    /// and white at the bottom.
    fn image(count: usize, delay: u32) -> RenderImage {
        let mut pixels = Vec::new();
        for y in 0..20 {
            for x in 0..20 {
                pixels.extend(match (x < 10, y < 10) {
                    (true, true) => RED,
                    (false, true) => BLUE,
                    (true, false) => GREEN,
                    (false, false) => WHITE,
                });
            }
        }
        let frames: smallvec::SmallVec<[image::Frame; 1]> = (0..count)
            .map(|_| {
                let delay = image::Delay::from_numer_denom_ms(delay, 1);
                image::Frame::from_parts(pad_frame(&pixels, 20, 20), 0, 0, delay)
            })
            .collect();
        RenderImage::new(frames)
    }

    fn frame_size(image: &RenderImage) -> (i32, i32) {
        let size = image.size(0);
        let pad = 2 * IMAGE_PAD as i32;
        (size.width.0 - pad, size.height.0 - pad)
    }

    /// The pixels in the middle of the four quarters, row by row.
    fn quarters(image: &RenderImage, frame: usize) -> [[u8; 4]; 4] {
        let size = image.size(frame);
        let (w, h) = (size.width.0 as usize, size.height.0 as usize);
        [(1, 1), (3, 1), (1, 3), (3, 3)].map(|(x, y)| {
            let index = (h * y / 4 * w + w * x / 4) * 4;
            image.as_bytes(frame).unwrap()[index..index + 4]
                .try_into()
                .unwrap()
        })
    }

    #[test]
    fn a_path_tells_the_image_and_its_effects() {
        let file = std::path::PathBuf::from("/images/a.effects-b.webp");
        let effects = Effects::SPIN | Effects::WIDE;
        let ImageSource::Resource(resource) =
            with_effects(file.clone().into(), effects | Effects::JOINED)
        else {
            panic!("no resource");
        };
        let original = Resource::Path(file.as_path().into());
        assert!(split(&original).is_none());
        let (path, found) = split(&resource).unwrap();
        assert!(path == original && found == effects);
        // Nothing to draw differently.
        let joined = with_effects(file.into(), Effects::JOINED);
        assert!(matches!(joined, ImageSource::Resource(same) if same == original));
    }

    #[test]
    fn emotes_are_flipped_turned_and_stretched() {
        let of = |effects| apply(&image(1, 0), effects, false).unwrap();
        let drawn = of(Effects::FLIP_X);
        assert_eq!((drawn.frame_count(), frame_size(&drawn)), (1, (20, 20)));
        assert_eq!(quarters(&drawn, 0), [BLUE, RED, WHITE, GREEN]);
        assert_eq!(quarters(&of(Effects::FLIP_Y), 0), [GREEN, WHITE, RED, BLUE]);
        assert_eq!(
            quarters(&of(Effects::TURN_LEFT), 0),
            [BLUE, WHITE, RED, GREEN]
        );
        assert_eq!(
            quarters(&of(Effects::TURN_RIGHT), 0),
            [GREEN, RED, WHITE, BLUE]
        );
        let drawn = of(Effects::WIDE);
        assert_eq!(frame_size(&drawn), (40, 20));
        assert_eq!(quarters(&drawn, 0), [RED, BLUE, GREEN, WHITE]);
        assert_eq!(frame_size(&of(Effects::EXTRA_WIDE)), (80, 20));
    }

    #[test]
    fn colours_change_as_in_a_browser() {
        let first = |effects| quarters(&apply(&image(1, 0), effects, true).unwrap(), 0);
        let [red, _, green, white] = first(Effects::CURSED);
        // 0.7 · 2.5 − 0.75, and black for all that is darker than that.
        assert_eq!(white, [255, 255, 255, 255]);
        assert!(red[0] == red[1] && red[1] == red[2] && green[0] > red[0]);
    }

    #[test]
    fn a_movement_makes_an_animation() {
        let length = |image: &RenderImage| -> f32 {
            (0..image.frame_count())
                .map(|i| std::time::Duration::from(image.delay(i)).as_secs_f32())
                .sum()
        };
        let spin = apply(&image(1, 0), Effects::SPIN, false).unwrap();
        assert!((length(&spin) - 1.5).abs() < 0.01);
        assert_eq!(spin.frame_count(), 38);
        // There is room for the corners.
        assert_eq!(frame_size(&spin), (28, 28));
        // Half way it is upside down.
        assert_eq!(quarters(&spin, 19), [WHITE, GREEN, BLUE, RED]);
        // Without animations it rests, in the same place.
        let still = apply(&image(3, 50), Effects::SPIN, true).unwrap();
        assert_eq!((still.frame_count(), frame_size(&still)), (1, (28, 28)));
        assert_eq!(quarters(&still, 0), [RED, BLUE, GREEN, WHITE]);

        // An emote's own animation goes on at its speed.
        let both = apply(&image(4, 100), Effects::SPIN, false).unwrap();
        let rounds = length(&both) / 0.4;
        assert!((rounds - rounds.round()).abs() < 0.01);
        let flipped = apply(&image(4, 100), Effects::FLIP_X, false).unwrap();
        assert_eq!(flipped.frame_count(), 4);
        assert!((length(&flipped) - 0.4).abs() < 0.001);
    }

    #[test]
    fn every_effect_starts_with_the_emote_in_view_and_stays_in_its_frame() {
        for effect in (0..18).map(|bit| Effects::from_bits(1 << bit)) {
            let drawn = apply(&image(1, 0), effect, false).unwrap();
            assert_eq!(super::super::decoded::empty_frames(&drawn), 0);
            let size = drawn.size(0);
            let (w, h) = (size.width.0 as usize, size.height.0 as usize);
            let pad = IMAGE_PAD as usize;
            assert!(quarters(&drawn, 0).iter().any(|pixel| pixel[3] > 0));
            if drawn.frame_count() == 1 || effect == Effects::SLIDE {
                continue;
            }
            if margin(effect, 20.0, 20.0) == (0.0, 0.0) {
                continue;
            }
            // Nothing is cut off: the outermost pixels are not fully covered.
            for frame in 0..drawn.frame_count() {
                let bytes = drawn.as_bytes(frame).unwrap();
                for x in pad..w - pad {
                    for y in [pad, h - pad - 1] {
                        let alpha = bytes[(y * w + x) * 4 + 3];
                        assert!(
                            alpha < 255 || effect == Effects::BOUNCE,
                            "{effect:?}: {x}, {y} of {frame}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn a_long_wide_animation_stays_small() {
        let drawn = apply(&image(1200, 20), Effects::EXTRA_WIDE, false).unwrap();
        let bytes = drawn.as_bytes(0).unwrap().len() * drawn.frame_count();
        assert!(bytes <= MAX_BYTES && drawn.frame_count() > 100);
    }
}
