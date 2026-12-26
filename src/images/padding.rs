//! The transparent border around every decoded image, which keeps the renderer
//! from sampling the images next to it.

/// Builds a copy of `image` that is safe to sample at its edges and between
/// transparent and visible texels. Pixels stay in straight (not
/// premultiplied) alpha, which is what GPUI's renderer blends.
///
/// Every frame gets a transparent border ([`IMAGE_PAD`] pixels wide). GPUI
/// samples images from a shared GPU atlas with bilinear filtering, and the
/// Apple renderer neither clamps the sample to the tile nor spaces the tiles
/// apart, so a sample at the sprite's edge half-reads the neighbouring image.
///
/// Fully transparent texels then take the colour of their visible neighbours
/// (see [`bleed_colour`]).
///
/// Called once per image from [`PaddedLoader::load`] (on the background
/// executor), not on the UI thread on every prepaint.
pub(super) fn pad_frames(
    image: &std::sync::Arc<gpui_kit::RenderImage>,
) -> std::sync::Arc<gpui_kit::RenderImage> {
    pad_fitted(image, None)
}

/// [`pad_frames`], shrinking every frame to fit `max` pixels first.
pub(super) fn pad_fitted(
    image: &std::sync::Arc<gpui_kit::RenderImage>,
    max: Option<(u32, u32)>,
) -> std::sync::Arc<gpui_kit::RenderImage> {
    // Frames are BGRA, the same byte order as `image::RgbaImage`.
    let mut frames: smallvec::SmallVec<[image::Frame; 1]> = smallvec::SmallVec::new();
    for index in 0..image.frame_count() {
        let Some(bytes) = image.as_bytes(index) else {
            continue;
        };
        let size = image.size(index);
        let (w, h) = (size.width.0.max(0) as u32, size.height.0.max(0) as u32);
        let buffer = match max {
            Some(max) => {
                let full = image::RgbaImage::from_raw(w, h, bytes.to_vec())
                    .expect("image frame buffer has the declared dimensions");
                fit_frame(full, max)
            }
            None => pad_frame(bytes, w, h),
        };
        frames.push(image::Frame::from_parts(buffer, 0, 0, image.delay(index)));
    }
    if frames.is_empty() {
        return image.clone();
    }
    std::sync::Arc::new(gpui_kit::RenderImage::new(frames))
}

/// [`pad_frame`], shrinking the frame to fit `max` pixels first.
pub(super) fn fit_frame(full: image::RgbaImage, max: (u32, u32)) -> image::RgbaImage {
    let fitted = shrink(full, max);
    pad_frame(&fitted, fitted.width(), fitted.height())
}

/// Shrinks a frame to fit `max` pixels; a smaller one stays as it is.
pub(super) fn shrink(mut full: image::RgbaImage, max: (u32, u32)) -> image::RgbaImage {
    let (w, h) = full.dimensions();
    let scale = (max.0 as f32 / w as f32).min(max.1 as f32 / h as f32);
    if scale >= 1.0 {
        return full;
    }
    // The resize averages pixels, so weigh each by its alpha: hidden
    // colours must not reach the visible ones.
    premultiply(&mut full);
    let w = ((w as f32 * scale).round() as u32).clamp(1, max.0);
    let h = ((h as f32 * scale).round() as u32).clamp(1, max.1);
    let mut shrunk = image::imageops::thumbnail(&full, w, h);
    unpremultiply(&mut shrunk);
    shrunk
}

/// One frame of `w` by `h` BGRA pixels with its border (see [`pad_frames`]).
pub(super) fn pad_frame(data: &[u8], w: u32, h: u32) -> image::RgbaImage {
    let pad = IMAGE_PAD as usize;
    let (row, padded_w) = (w as usize * 4, w as usize + 2 * pad);
    let mut padded = vec![0u8; padded_w * (h as usize + 2 * pad) * 4];
    for y in 0..h as usize {
        let to = ((y + pad) * padded_w + pad) * 4;
        padded[to..to + row].copy_from_slice(&data[y * row..(y + 1) * row]);
    }
    bleed_colour(&mut padded, padded_w);
    image::RgbaImage::from_raw(w + 2 * IMAGE_PAD, h + 2 * IMAGE_PAD, padded)
        .expect("the buffer has the declared dimensions")
}

/// Multiplies the colour of every BGRA pixel by its alpha.
pub(super) fn premultiply(data: &mut [u8]) {
    for px in data.as_chunks_mut::<4>().0 {
        let a = px[3] as u32;
        for c in &mut px[..3] {
            *c = ((*c as u32 * a + 127) / 255) as u8;
        }
    }
}

/// Reverses [`premultiply`].
pub(super) fn unpremultiply(data: &mut [u8]) {
    for px in data.as_chunks_mut::<4>().0 {
        let a = px[3] as u32;
        if a == 0 {
            continue;
        }
        for c in &mut px[..3] {
            *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8;
        }
    }
}

/// Gives every fully transparent pixel the average colour of its visible
/// neighbours (black if it has none), keeping it transparent.
///
/// Bilinear filtering mixes the colour of a transparent texel into the visible
/// ones next to it, and many images store arbitrary colour there, which would
/// show as a bright fringe. Black would show as a dark one.
fn bleed_colour(data: &mut [u8], width: usize) {
    let height = data.len() / 4 / width;
    for y in 0..height {
        for x in 0..width {
            let i = (y * width + x) * 4;
            if data[i + 3] != 0 {
                continue;
            }
            let mut sum = [0u32; 3];
            let mut count = 0;
            for ny in y.saturating_sub(1)..(y + 2).min(height) {
                for nx in x.saturating_sub(1)..(x + 2).min(width) {
                    let n = (ny * width + nx) * 4;
                    if data[n + 3] != 0 {
                        for c in 0..3 {
                            sum[c] += data[n + c] as u32;
                        }
                        count += 1;
                    }
                }
            }
            for c in 0..3 {
                data[i + c] = (sum[c] + count / 2).checked_div(count).unwrap_or(0) as u8;
            }
        }
    }
}

/// Width of the transparent border [`pad_frames`] adds to every frame
/// so the renderer's bilinear sampling at the sprite edge blends with
/// transparent padding instead of the neighbouring atlas tile.
pub const IMAGE_PAD: u32 = 2;

/// Where to paint a padded image so that it fills `bounds` (an
/// `ObjectFit::Contain` box) at its intended size: the frame has an
/// [`IMAGE_PAD`]-pixel transparent border on each side, so the painted rect
/// (and the image bounds inside it) is expanded by that border. Returns the
/// rect to pass as both `bounds` and `image_bounds` to `paint_image`.
pub fn padded_bounds(
    bounds: gpui_kit::Bounds<gpui_kit::Pixels>,
    frame: gpui_kit::Size<gpui_kit::DevicePixels>,
) -> gpui_kit::Bounds<gpui_kit::Pixels> {
    use gpui_kit::{Bounds, Point, Size, px};
    let pad = IMAGE_PAD as f32;
    let frame_w = frame.width.0.max(0) as f32;
    let frame_h = frame.height.0.max(0) as f32;
    let content_w = (frame_w - 2.0 * pad).max(1.0);
    let content_h = (frame_h - 2.0 * pad).max(1.0);
    // Where `ObjectFit::Contain` would put the unpadded image in `bounds`.
    let (bw, bh) = (bounds.size.width.as_f32(), bounds.size.height.as_f32());
    let (bx, by) = (bounds.origin.x.as_f32(), bounds.origin.y.as_f32());
    let ratio = content_w / content_h;
    let (w, h) = if bw / bh > ratio {
        (bh * ratio, bh)
    } else {
        (bw, bw / ratio)
    };
    let x = bx + (bw - w) / 2.0;
    let y = by + (bh - h) / 2.0;
    // The transparent border is `pad` source pixels wide: `grow` display pixels.
    let grow = pad * (w / content_w);
    Bounds {
        origin: Point {
            x: px(x - grow),
            y: px(y - grow),
        },
        size: Size {
            width: px(w + 2.0 * grow),
            height: px(h + 2.0 * grow),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::{pad_fitted, pad_frames, shrink};
    use crate::images::decoded::PREVIEW_PIXELS;

    /// A 1x1 BGRA frame with `(b, g, r, a)`.
    fn one_pixel(bgra: [u8; 4]) -> std::sync::Arc<gpui_kit::RenderImage> {
        let buffer = image::RgbaImage::from_raw(1, 1, bgra.to_vec()).unwrap();
        let mut frames: smallvec::SmallVec<[image::Frame; 1]> = smallvec::SmallVec::new();
        frames.push(image::Frame::new(buffer));
        std::sync::Arc::new(gpui_kit::RenderImage::new(frames))
    }

    /// Pixel `(x, y)` of frame `frame_ix` as `[b, g, r, a]`.
    fn pixel(
        image: &std::sync::Arc<gpui_kit::RenderImage>,
        frame_ix: usize,
        x: usize,
        y: usize,
    ) -> [u8; 4] {
        let size = image.size(frame_ix);
        let w = size.width.0 as usize;
        let bytes = image.as_bytes(frame_ix).unwrap();
        let i = (y * w + x) * 4;
        [bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]
    }

    /// The pixel at the centre of `out` (i.e. inside the transparent border).
    fn centre(image: &std::sync::Arc<gpui_kit::RenderImage>, x: usize, y: usize) -> [u8; 4] {
        let pad = super::IMAGE_PAD as usize;
        pixel(image, 0, x + pad, y + pad)
    }

    #[test]
    fn shrinks_only_what_is_too_large() {
        let size = |w, h| shrink(image::RgbaImage::new(w, h), (100, 50)).dimensions();
        assert_eq!(size(100, 50), (100, 50));
        assert_eq!(size(30, 20), (30, 20));
        assert_eq!(size(200, 50), (100, 25));
        assert_eq!(size(60, 100), (30, 50));
        // A thin one keeps something to see.
        assert_eq!(size(1000, 1), (100, 1));
    }

    #[test]
    fn leaves_visible_pixels_unchanged() {
        for bgra in [[200, 100, 50, 128], [10, 20, 30, 255], [255, 255, 255, 1]] {
            assert_eq!(centre(&pad_frames(&one_pixel(bgra)), 0, 0), bgra);
        }
    }

    #[test]
    fn replaces_hidden_colour_with_the_neighbours() {
        let buffer = image::RgbaImage::from_raw(2, 1, vec![10, 20, 30, 255, 255, 255, 255, 0]);
        let frame = image::Frame::new(buffer.unwrap());
        let image = std::sync::Arc::new(gpui_kit::RenderImage::new(vec![frame]));
        let out = pad_frames(&image);
        assert_eq!(centre(&out, 1, 0), [10, 20, 30, 0]);
        // A hidden colour with nothing visible around it becomes black.
        let out = pad_frames(&one_pixel([255, 255, 255, 0]));
        assert_eq!(centre(&out, 0, 0), [0, 0, 0, 0]);
    }

    #[test]
    fn shrinking_ignores_hidden_colour() {
        let buffer = image::RgbaImage::from_fn(4, 4, |x, _| {
            image::Rgba(if x % 2 == 0 {
                [0, 0, 0, 255]
            } else {
                [255, 255, 255, 0]
            })
        });
        let image =
            std::sync::Arc::new(gpui_kit::RenderImage::new(vec![image::Frame::new(buffer)]));
        let out = pad_fitted(&image, Some((2, 2)));
        assert_eq!(centre(&out, 0, 0), [0, 0, 0, 128]);
        assert_eq!(centre(&out, 1, 1), [0, 0, 0, 128]);
    }

    #[test]
    fn adds_a_transparent_border_around_every_frame() {
        let image = one_pixel([10, 20, 30, 255]);
        let out = pad_frames(&image);
        let pad = super::IMAGE_PAD;
        let size = out.size(0);
        assert_eq!(size.width.0, 1 + 2 * pad as i32);
        assert_eq!(size.height.0, 1 + 2 * pad as i32);
        // The original pixel is in the middle; every border pixel is transparent.
        assert_eq!(centre(&out, 0, 0), [10, 20, 30, 255]);
        let (w, h) = (size.width.0 as usize, size.height.0 as usize);
        for y in 0..h {
            for x in 0..w {
                if x < pad as usize
                    || y < pad as usize
                    || x >= w - pad as usize
                    || y >= h - pad as usize
                {
                    assert_eq!(pixel(&out, 0, x, y)[3], 0, "border pixel ({x}, {y})");
                }
            }
        }
    }

    #[test]
    fn padded_bounds_keeps_the_content_rect() {
        use gpui_kit::{Bounds, DevicePixels, Point, Size, px};
        // A 56x56 emote (padded to 60x60) shown in a 32x32 box: the content
        // rect stays exactly the box, and the border grows outward by 2
        // source pixels scaled to display (32/56 * 2 ≈ 1.14 px per side).
        let bounds = Bounds {
            origin: Point {
                x: px(10.0),
                y: px(20.0),
            },
            size: Size {
                width: px(32.0),
                height: px(32.0),
            },
        };
        let frame = Size {
            width: DevicePixels(60),
            height: DevicePixels(60),
        };
        let out = super::padded_bounds(bounds, frame);
        let grow = 2.0 * (32.0 / 56.0);
        assert!((out.origin.x.as_f32() - (10.0 - grow)).abs() < 0.01);
        assert!((out.origin.y.as_f32() - (20.0 - grow)).abs() < 0.01);
        assert!((out.size.width.as_f32() - (32.0 + 2.0 * grow)).abs() < 0.01);
        assert!((out.size.height.as_f32() - (32.0 + 2.0 * grow)).abs() < 0.01);
    }

    #[test]
    fn previews_are_shrunk_but_never_enlarged() {
        let frames = |w, h| {
            let frame = || image::Frame::new(image::RgbaImage::new(w, h));
            std::sync::Arc::new(gpui_kit::RenderImage::new(vec![frame(), frame()]))
        };
        let pad = 2 * super::IMAGE_PAD as i32;
        let large = pad_fitted(&frames(1200, 800), Some(PREVIEW_PIXELS));
        assert_eq!(large.frame_count(), 2);
        assert_eq!(large.size(1).width.0, 600 + pad);
        assert_eq!(large.size(1).height.0, 400 + pad);
        let small = pad_fitted(&frames(30, 20), Some(PREVIEW_PIXELS));
        assert_eq!(small.size(0).width.0, 30 + pad);
    }
}
