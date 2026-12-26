//! Emote images with the effects of BetterTTV and FrankerFaceZ applied.
//!
//! GPUI paints an image only upright and in its own colours, so an effect is
//! drawn into the pixels: into those of every frame, and an effect that moves
//! makes an animation of a still image. The sizes and times are those of the
//! style sheets of the two extensions, which are made for emotes 28 pixels high.
//!
//! An image with effects goes by the path of the image file with the effects
//! added to its name, though there is no such file. So it is cached, dropped and
//! animated like any other (see [`super::decoded`]).

use std::sync::Arc;

use gpui_kit::{Bounds, ImageSource, Pixels, RenderImage, Resource, point, px, size};

use super::padding::{IMAGE_PAD, pad_frame, premultiply, unpremultiply};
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

/// The size of an emote with `effects` that is `w` by `h` without them.
pub fn size_with(effects: Effects, w: f32, h: f32) -> (f32, f32) {
    let w = stretched_width(effects, w, h);
    if is_turned(effects) {
        // No higher than before.
        let scale = (h / w).min(1.0);
        (h * scale, w * scale)
    } else {
        (w, h)
    }
}

fn is_turned(effects: Effects) -> bool {
    effects.has(Effects::TURN_LEFT) != effects.has(Effects::TURN_RIGHT)
}

/// How wide an emote is before it is turned.
fn stretched_width(effects: Effects, w: f32, h: f32) -> f32 {
    if effects.has(Effects::EXTRA_WIDE) && !is_turned(effects) {
        4.0 * h
    } else if effects.has(Effects::WIDE) && !effects.has(Effects::SPIN) {
        2.0 * w
    } else {
        w
    }
}

/// How far `effects` move an emote of `w` by `h` out of its place: to either
/// side, and up or down.
fn margin(effects: Effects, w: f32, h: f32) -> (f32, f32) {
    let unit = h / 28.0;
    let (mut x, mut y) = (0.0, 0.0);
    let mut add = |effect, by_x: f32, by_y: f32| {
        if effects.has(effect) {
            x += by_x;
            y += by_y;
        }
    };
    let radius = w.hypot(h) / 2.0;
    add(Effects::SPIN, radius - w / 2.0, radius - h / 2.0);
    add(Effects::SHAKE, 2.0 * unit, 2.0 * unit);
    add(Effects::FAST_SHAKE, 3.0 * unit, 2.0 * unit);
    let tilt = 8f32.to_radians().sin() / 2.0;
    add(Effects::JAM, 3.0 * unit + tilt * h, 4.0 * unit + tilt * w);
    add(Effects::BOUNCE, 0.1 * w, 0.0);
    add(Effects::ARRIVE, 6.0 * unit, 2.0 * unit);
    add(Effects::LEAVE, 6.0 * unit, 2.0 * unit);
    (x, y)
}

// ── the image with its effects ─────────────────────────────────────────────

/// The most pixels an image with effects is high: the large image of a tooltip.
/// Those in chat are half of that.
const MAX_HEIGHT: u32 = 128;

/// The most bytes that the frames of a movement take. More of them are farther
/// apart.
const MAX_BYTES: usize = 12 * 1024 * 1024;

/// How long the frames of a movement take together at most, unless the emote is
/// an animation that takes longer.
const MAX_LENGTH: f32 = 6000.0;

/// The image with `effects` of the decoded and padded `image`. If `still`, only
/// one frame, without any movement.
pub(super) fn apply(image: &RenderImage, effects: Effects, still: bool) -> Option<RenderImage> {
    let first = super::decoded::empty_frames(image);
    let count = image.frame_count();
    let indexes = if still { first..first + 1 } else { 0..count };
    let sources: Vec<Source> = indexes
        .filter_map(|index| Source::new(image, index))
        .collect();
    let drawing = Drawing::new(sources.first()?, effects);
    let delays: Vec<f32> = (0..sources.len())
        .map(|index| std::time::Duration::from(image.delay(index)).as_secs_f32() * 1000.0)
        .collect();
    let base_length: f32 = delays.iter().sum();
    let animated = sources.len() > 1 && base_length > 0.0;

    let mut frames: smallvec::SmallVec<[image::Frame; 1]> = smallvec::SmallVec::new();
    let periods = if still {
        Vec::new()
    } else {
        periods(effects, drawing.width / drawing.height)
    };
    let fits = drawing.frame_bytes() * sources.len() <= MAX_BYTES;
    if periods.is_empty() && (fits || !animated) {
        for (index, source) in sources.iter().enumerate() {
            let buffer = drawing.draw(source, &|_| None);
            let delay = image.delay(index);
            frames.push(image::Frame::from_parts(buffer, 0, 0, delay));
        }
        return Some(RenderImage::new(frames));
    }

    let length = loop_length(animated.then_some(base_length), &periods);
    // The clock of the animations ticks every 20 ms.
    let fast = periods.iter().any(|&(_, period)| period <= 600.0);
    let step = if fast { 20.0 } else { 40.0 };
    let count = ((length / step).round() as usize)
        .min(MAX_BYTES / drawing.frame_bytes())
        .max(1);
    for index in 0..count {
        let time = length * index as f32 / count as f32;
        let source = if animated {
            &sources[frame_at(&delays, time % base_length)]
        } else {
            &sources[0]
        };
        let phase = |effect: Effects| {
            let &(_, period) = periods.iter().find(|(of, _)| of.has(effect))?;
            let rounds = (length / period).round().max(1.0);
            Some((time / length * rounds).fract())
        };
        let buffer = drawing.draw(source, &phase);
        let delay = image::Delay::from_numer_denom_ms(length.round() as u32, count as u32);
        frames.push(image::Frame::from_parts(buffer, 0, 0, delay));
    }
    Some(RenderImage::new(frames))
}

/// The frame that is shown at `time`, less than the sum of the `delays`.
fn frame_at(delays: &[f32], mut time: f32) -> usize {
    for (index, delay) in delays.iter().enumerate() {
        if time < *delay {
            return index;
        }
        time -= delay;
    }
    delays.len() - 1
}

/// The effects that move or change colour all the time, with the milliseconds
/// each takes for a round. `aspect`: the width of the emote by its height.
fn periods(effects: Effects, aspect: f32) -> Vec<(Effects, f32)> {
    let both = Effects::ARRIVE | Effects::LEAVE;
    let mut periods = vec![
        (Effects::SHAKE, 500.0),
        (Effects::FAST_SHAKE, 100.0),
        (Effects::RAINBOW, 2000.0),
        (Effects::PARTY, 1500.0),
        (Effects::SPIN, 1500.0),
        (Effects::SLIDE, (437.5 * aspect).max(200.0)),
        (Effects::JAM, 600.0),
        (Effects::BOUNCE, 500.0),
    ];
    if effects.has(both) {
        periods.push((both, 6000.0));
    } else {
        periods.extend([(Effects::ARRIVE, 3000.0), (Effects::LEAVE, 3000.0)]);
    }
    periods.retain(|&(effect, _)| effects.has(effect));
    periods
}

/// How long an animation takes until it repeats, in which each of `periods`
/// passes a whole number of times at nearly its own speed. That is a multiple of
/// `base`, the length of the emote's own animation, if it has one.
fn loop_length(base: Option<f32>, periods: &[(Effects, f32)]) -> f32 {
    let longest = periods.iter().map(|&(_, period)| period);
    let unit = base.unwrap_or_else(|| longest.fold(0.0, f32::max));
    let error = |length: f32| {
        periods
            .iter()
            .map(|&(_, period)| {
                let rounds = (length / period).round().max(1.0);
                (length / (rounds * period) - 1.0).abs()
            })
            .fold(0.0, f32::max)
    };
    let mut best = unit;
    let most = (MAX_LENGTH / unit).clamp(1.0, 1000.0) as u32;
    for times in 1..=most {
        let length = unit * times as f32;
        if error(length) < error(best) {
            best = length;
        }
        if error(best) < 0.05 {
            break;
        }
    }
    best
}

/// A frame to draw from: padded, and no higher than [`MAX_HEIGHT`].
struct Source {
    /// BGRA, not premultiplied.
    pixels: image::RgbaImage,
    /// The size without the border, and the width of that.
    width: f32,
    height: f32,
    pad: f32,
}

impl Source {
    fn new(image: &RenderImage, index: usize) -> Option<Self> {
        let frame = image.size(index);
        let (w, h) = (frame.width.0 as u32, frame.height.0 as u32);
        let pixels = image::RgbaImage::from_raw(w, h, image.as_bytes(index)?.to_vec())?;
        let (width, height) = (w.checked_sub(2 * IMAGE_PAD)?, h.checked_sub(2 * IMAGE_PAD)?);
        if width == 0 || height == 0 {
            return None;
        }
        let scale = (MAX_HEIGHT as f32 / height as f32).min(1.0);
        let pixels = if scale < 1.0 {
            let mut data = pixels.into_raw();
            premultiply(&mut data);
            let full = image::RgbaImage::from_raw(w, h, data)?;
            let scaled = |side: u32| ((side as f32 * scale).round() as u32).max(1);
            let mut small = image::imageops::thumbnail(&full, scaled(w), scaled(h));
            unpremultiply(&mut small);
            small
        } else {
            pixels
        };
        Some(Self {
            pixels,
            width: width as f32 * scale,
            height: height as f32 * scale,
            pad: IMAGE_PAD as f32 * scale,
        })
    }

    /// The colour at (`x`, `y`), from 0 to 1 across the image, premultiplied.
    fn at(&self, x: f32, y: f32) -> [f32; 4] {
        let x = x * self.width + self.pad - 0.5;
        let y = y * self.height + self.pad - 0.5;
        let (left, top) = (x.floor(), y.floor());
        let (right_part, bottom_part) = (x - left, y - top);
        let mut sum = [0.0; 4];
        for (dx, dy, part) in [
            (0, 0, (1.0 - right_part) * (1.0 - bottom_part)),
            (1, 0, right_part * (1.0 - bottom_part)),
            (0, 1, (1.0 - right_part) * bottom_part),
            (1, 1, right_part * bottom_part),
        ] {
            let (x, y) = (left as i32 + dx, top as i32 + dy);
            if x < 0 || y < 0 {
                continue;
            }
            let Some(pixel) = self.pixels.get_pixel_checked(x as u32, y as u32) else {
                continue;
            };
            let alpha = part * pixel[3] as f32 / 255.0;
            for c in 0..3 {
                sum[c] += alpha * pixel[c] as f32;
            }
            sum[3] += alpha;
        }
        sum
    }
}

/// How the frames of an image with effects are drawn.
struct Drawing {
    effects: Effects,
    /// The size of the emote's place in pixels, and what is left free around it.
    width: f32,
    height: f32,
    margin: (f32, f32),
    /// Puts the emote, a square from -0.5 to 0.5, into its place around 0.
    place: Transform,
}

impl Drawing {
    fn new(source: &Source, effects: Effects) -> Self {
        let (width, height) = size_with(effects, source.width, source.height);
        let turned = is_turned(effects);
        let (w, h) = if turned {
            (height, width)
        } else {
            (width, height)
        };
        let flip = |effect| if effects.has(effect) { -1.0 } else { 1.0 };
        let mut place = Transform::scale(w * flip(Effects::FLIP_X), h * flip(Effects::FLIP_Y));
        if turned {
            let left = effects.has(Effects::TURN_LEFT);
            place = place.then(Transform::rotate(if left { -90.0 } else { 90.0 }));
        }
        Self {
            effects,
            width,
            height,
            margin: margin(effects, width, height),
            place,
        }
    }

    /// The size of a frame without the border.
    fn frame_size(&self) -> (u32, u32) {
        let side = |place: f32, margin: f32| ((place + 2.0 * margin).round() as u32).max(1);
        (
            side(self.width, self.margin.0),
            side(self.height, self.margin.1),
        )
    }

    fn frame_bytes(&self) -> usize {
        let (w, h) = self.frame_size();
        (w + 2 * IMAGE_PAD) as usize * (h + 2 * IMAGE_PAD) as usize * 4
    }

    /// Draws a frame. `phase` tells how much of its round an effect has done,
    /// from 0 to 1; `None` if it does not move.
    fn draw(&self, source: &Source, phase: &dyn Fn(Effects) -> Option<f32>) -> image::RgbaImage {
        let (w, h) = self.frame_size();
        let mut data = vec![0u8; w as usize * h as usize * 4];
        let place = self
            .place
            .then(movement(self.height / 28.0, self.height, phase));
        if let Some(back) = place.inverse() {
            let colours = colours(self.effects, phase);
            let slid = phase(Effects::SLIDE);
            for (index, out) in data.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let x = (index as u32 % w) as f32 + 0.5 - w as f32 / 2.0;
                let y = (index as u32 / w) as f32 + 0.5 - h as f32 / 2.0;
                let (x, y) = back.apply(x, y);
                let (mut x, y) = (x + 0.5, y + 0.5);
                if let Some(slid) = slid {
                    if !(0.0..1.0).contains(&x) {
                        continue;
                    }
                    x = (x + slid).fract();
                }
                let [b, g, r, alpha] = source.at(x, y);
                if alpha < 0.5 / 255.0 {
                    continue;
                }
                let colour = [r, g, b].map(|c| c / alpha / 255.0);
                let [r, g, b] = colours
                    .iter()
                    .fold(colour, |colour, step| step.apply(colour));
                *out = [b * 255.0, g * 255.0, r * 255.0, alpha * 255.0].map(|c| c.round() as u8);
            }
        }
        pad_frame(&data, w, h)
    }
}

// ── movement ───────────────────────────────────────────────────────────────

/// `x' = a·x + c·y + x0`, `y' = b·x + d·y + y0`.
#[derive(Clone, Copy)]
struct Transform {
    a: f32,
    b: f32,
    c: f32,
    d: f32,
    x: f32,
    y: f32,
}

impl Transform {
    fn scale(a: f32, d: f32) -> Self {
        Self {
            a,
            b: 0.0,
            c: 0.0,
            d,
            x: 0.0,
            y: 0.0,
        }
    }

    /// Clockwise, with y pointing down.
    fn rotate(degrees: f32) -> Self {
        let (sin, cos) = degrees.to_radians().sin_cos();
        Self {
            a: cos,
            b: sin,
            c: -sin,
            d: cos,
            x: 0.0,
            y: 0.0,
        }
    }

    fn shift(self, x: f32, y: f32) -> Self {
        Self {
            x: self.x + x,
            y: self.y + y,
            ..self
        }
    }

    /// This one, and then `next`.
    fn then(self, next: Self) -> Self {
        let (x, y) = next.apply(self.x, self.y);
        Self {
            a: next.a * self.a + next.c * self.b,
            b: next.b * self.a + next.d * self.b,
            c: next.a * self.c + next.c * self.d,
            d: next.b * self.c + next.d * self.d,
            x,
            y,
        }
    }

    fn apply(self, x: f32, y: f32) -> (f32, f32) {
        (
            self.a * x + self.c * y + self.x,
            self.b * x + self.d * y + self.y,
        )
    }

    /// `None` if it leaves nothing to be seen.
    fn inverse(self) -> Option<Self> {
        let det = self.a * self.d - self.b * self.c;
        if det.abs() < 1e-3 {
            return None;
        }
        let back = Self {
            a: self.d / det,
            b: -self.b / det,
            c: -self.c / det,
            d: self.a / det,
            x: 0.0,
            y: 0.0,
        };
        let (x, y) = back.apply(self.x, self.y);
        Some(back.shift(-x, -y))
    }
}

/// How far an emote `height` high has moved, with `unit` pixels for one in the
/// style sheets.
fn movement(unit: f32, height: f32, phase: &dyn Fn(Effects) -> Option<f32>) -> Transform {
    let mut all = Transform::scale(1.0, 1.0);
    if let Some(at) = phase(Effects::SPIN) {
        all = all.then(Transform::rotate(360.0 * at));
    }
    if let Some(at) = phase(Effects::BOUNCE) {
        let [x, y] = between(&BOUNCE, at);
        // From the bottom.
        let down = height / 2.0 * (1.0 - y);
        all = all.then(Transform::scale(x, y).shift(0.0, down));
    }
    if let Some(at) = phase(Effects::JAM) {
        let [x, y, degrees] = between(&JAM, at);
        all = all.then(Transform::rotate(degrees).shift(x * unit, y * unit));
    }
    if let Some(at) = phase(Effects::FAST_SHAKE) {
        let [x, y] = between(&FAST_SHAKE, at);
        all = all.shift(x * unit, y * unit);
    }
    if let Some(at) = phase(Effects::SHAKE) {
        let [x, y] = SHAKE[(at * 10.0) as usize % 10];
        all = all.shift(x * unit, y * unit);
    }
    // Both start while the emote rests in its place, which is what is shown of
    // them while animations are paused.
    let moved = match (phase(Effects::ARRIVE), phase(Effects::LEAVE)) {
        (Some(at), Some(_)) => {
            let at = (at + 0.4).fract() * 2.0;
            Some(if at < 1.0 {
                between(&ARRIVE, at)
            } else {
                between(&LEAVE, at - 1.0)
            })
        }
        (Some(at), None) => Some(between(&ARRIVE, (at + 0.7).fract())),
        (None, Some(at)) => Some(between(&LEAVE, at)),
        (None, None) => None,
    };
    if let Some([x, scale_x, scale_y, y]) = moved {
        all = all.then(Transform::scale(scale_x, scale_y).shift(x * unit, y * unit));
    }
    all
}

/// The values at `at`, from 0 to 1, between those listed with their percentage.
fn between<const N: usize>(steps: &[(f32, [f32; N])], at: f32) -> [f32; N] {
    let at = at * 100.0;
    let next = steps.iter().position(|(percent, _)| *percent > at);
    let Some(next) = next.filter(|next| *next > 0) else {
        return steps[steps.len() - 1].1;
    };
    let ((from, before), (to, after)) = (steps[next - 1], steps[next]);
    let part = (at - from) / (to - from);
    std::array::from_fn(|i| before[i] + (after[i] - before[i]) * part)
}

/// To the right and down.
const FAST_SHAKE: [(f32, [f32; 2]); 11] = [
    (0.0, [1.0, 1.0]),
    (10.0, [-1.0, -2.0]),
    (20.0, [-3.0, 0.0]),
    (30.0, [3.0, 2.0]),
    (40.0, [1.0, -1.0]),
    (50.0, [-1.0, 2.0]),
    (60.0, [-3.0, 1.0]),
    (70.0, [3.0, 1.0]),
    (80.0, [-1.0, -1.0]),
    (90.0, [1.0, 2.0]),
    (100.0, [1.0, -2.0]),
];

/// To the right and down, a tenth of the time each.
const SHAKE: [[f32; 2]; 10] = [
    [2.0, 0.0],
    [1.0, -2.0],
    [-2.0, 1.0],
    [0.0, -1.0],
    [2.0, 2.0],
    [-1.0, -1.0],
    [-2.0, 2.0],
    [2.0, 1.0],
    [-1.0, -2.0],
    [1.0, 0.0],
];

/// To the right, down, and degrees clockwise.
const JAM: [(f32, [f32; 3]); 11] = [
    (0.0, [-2.0, -2.0, -6.0]),
    (10.0, [-1.5, -2.0, -8.0]),
    (20.0, [1.0, -1.5, -8.0]),
    (30.0, [3.0, 2.5, -6.0]),
    (40.0, [3.0, 4.0, -2.0]),
    (50.0, [2.0, 4.0, 3.0]),
    (60.0, [1.0, 4.0, 3.0]),
    (70.0, [-0.5, 3.0, 2.0]),
    (80.0, [-1.25, 1.0, 0.0]),
    (90.0, [-1.75, -0.5, -2.0]),
    (100.0, [-2.0, -2.0, -5.0]),
];

/// The width and the height; a width below 0 is the emote flipped.
const BOUNCE: [(f32, [f32; 2]); 15] = [
    (0.0, [0.8, 1.0]),
    (10.0, [0.9, 0.8]),
    (20.0, [1.0, 0.4]),
    (25.0, [1.2, 0.3]),
    (25.001, [-1.2, 0.3]),
    (30.0, [-1.0, 0.4]),
    (40.0, [-0.9, 0.8]),
    (50.0, [-0.8, 1.0]),
    (60.0, [-0.9, 0.8]),
    (70.0, [-1.0, 0.4]),
    (75.0, [-1.2, 0.3]),
    (75.001, [1.2, 0.3]),
    (80.0, [1.0, 0.4]),
    (90.0, [0.9, 0.8]),
    (100.0, [0.8, 1.0]),
];

/// To the right, the width, the height, and down.
const ARRIVE: [(f32, [f32; 4]); 13] = [
    (0.0, [-18.0, 0.0, 0.0, 0.0]),
    (19.99, [-18.0, 0.0, 0.0, 0.0]),
    (20.0, [-18.0, 0.1, 0.1, 0.0]),
    (25.0, [-16.0, 0.2, 0.2, 0.6]),
    (30.0, [-14.0, 0.3, 0.3, -4.0]),
    (35.0, [-12.0, 0.4, 0.4, 0.6]),
    (40.0, [-10.0, 0.5, 0.5, -4.0]),
    (45.0, [-8.0, 0.6, 0.6, 2.0]),
    (50.0, [-6.0, 0.7, 0.7, -3.0]),
    (55.0, [-4.0, 0.8, 0.8, 2.0]),
    (60.0, [-2.0, 0.9, 0.9, -3.0]),
    (65.0, [0.0, 1.0, 1.0, 0.0]),
    (100.0, [0.0, 1.0, 1.0, 0.0]),
];

/// As [`ARRIVE`]; the emote is flipped to go away.
const LEAVE: [(f32, [f32; 4]); 13] = [
    (0.0, [0.0, 1.0, 1.0, 0.0]),
    (39.99, [0.0, 1.0, 1.0, 0.0]),
    (40.0, [0.0, -0.9, 0.9, -3.0]),
    (45.0, [-2.0, -0.8, 0.8, 2.0]),
    (50.0, [-4.0, -0.7, 0.7, -3.0]),
    (55.0, [-6.0, -0.6, 0.6, 2.0]),
    (60.0, [-8.0, -0.5, 0.5, -4.0]),
    (65.0, [-10.0, -0.4, 0.4, 0.6]),
    (70.0, [-12.0, -0.3, 0.3, -4.0]),
    (75.0, [-14.0, -0.2, 0.2, 0.6]),
    (80.0, [-16.0, -0.1, 0.1, 0.0]),
    (85.0, [-18.0, 0.0, 0.0, 0.0]),
    (100.0, [-18.0, 0.0, 0.0, 0.0]),
];

// ── colours ────────────────────────────────────────────────────────────────

/// A colour filter of CSS: every new channel is a sum of the red, green and blue
/// before, each multiplied, and a constant.
struct Filter([[f32; 4]; 3]);

impl Filter {
    fn apply(&self, [r, g, b]: [f32; 3]) -> [f32; 3] {
        self.0
            .map(|[by_r, by_g, by_b, add]| by_r * r + by_g * g + by_b * b + add)
            .map(|c| c.clamp(0.0, 1.0))
    }

    /// Every channel multiplied and added to on its own.
    fn each(by: f32, add: f32) -> Self {
        Self([
            [by, 0.0, 0.0, add],
            [0.0, by, 0.0, add],
            [0.0, 0.0, by, add],
        ])
    }

    /// A step of `amount` from no change to the full `matrix`; also beyond it.
    fn towards(matrix: [[f32; 3]; 3], amount: f32) -> Self {
        Self(std::array::from_fn(|row| {
            std::array::from_fn(|column| match column {
                3 => 0.0,
                _ => {
                    let same = if row == column { 1.0 } else { 0.0 };
                    same + (matrix[row][column] - same) * amount
                }
            })
        }))
    }

    fn brightness(by: f32) -> Self {
        Self::each(by, 0.0)
    }

    fn contrast(by: f32) -> Self {
        Self::each(by, 0.5 - 0.5 * by)
    }

    fn saturate(by: f32) -> Self {
        Self::towards([GREY; 3], 1.0 - by)
    }

    fn sepia(amount: f32) -> Self {
        let sepia = [
            [0.393, 0.769, 0.189],
            [0.349, 0.686, 0.168],
            [0.272, 0.534, 0.131],
        ];
        Self::towards(sepia, amount)
    }

    fn hue_rotate(degrees: f32) -> Self {
        let (sin, cos) = degrees.to_radians().sin_cos();
        let [r, g, b] = GREY;
        Self([
            [
                r + cos * (1.0 - r) - sin * r,
                g - cos * g - sin * g,
                b - cos * b + sin * (1.0 - b),
                0.0,
            ],
            [
                r - cos * r + sin * 0.143,
                g + cos * (1.0 - g) + sin * 0.140,
                b - cos * b - sin * 0.283,
                0.0,
            ],
            [
                r - cos * r - sin * (1.0 - r),
                g - cos * g + sin * g,
                b + cos * (1.0 - b) + sin * b,
                0.0,
            ],
        ])
    }
}

/// How bright red, green and blue are.
const GREY: [f32; 3] = [0.213, 0.715, 0.072];

fn colours(effects: Effects, phase: &dyn Fn(Effects) -> Option<f32>) -> Vec<Filter> {
    let mut filters = Vec::new();
    if effects.has(Effects::RED) {
        filters.extend([
            Filter::brightness(0.2),
            Filter::sepia(1.0),
            Filter::brightness(2.2),
            Filter::contrast(3.0),
            Filter::saturate(8.0),
        ]);
    }
    if effects.has(Effects::CURSED) {
        filters.extend([
            Filter::saturate(0.0),
            Filter::brightness(0.7),
            Filter::contrast(2.5),
        ]);
    }
    if effects.has(Effects::PARTY) {
        let at = phase(Effects::PARTY).unwrap_or(0.0);
        filters.extend([
            Filter::sepia(0.5),
            Filter::hue_rotate(360.0 * at),
            Filter::saturate(2.5),
        ]);
    }
    if let Some(at) = phase(Effects::RAINBOW) {
        filters.push(Filter::hue_rotate(360.0 * at));
    }
    filters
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

        assert_eq!(
            size_with(Effects::TURN_LEFT, 96.0, 32.0),
            (32.0 / 3.0, 32.0)
        );
        assert_eq!(size_with(Effects::TURN_LEFT, 16.0, 32.0), (32.0, 16.0));
        assert_eq!(size_with(Effects::EXTRA_WIDE, 96.0, 32.0), (128.0, 32.0));
    }

    #[test]
    fn colours_change_as_in_a_browser() {
        let first = |effects| quarters(&apply(&image(1, 0), effects, true).unwrap(), 0);
        let [red, _, green, white] = first(Effects::CURSED);
        // 0.7 · 2.5 − 0.75, and black for all that is darker than that.
        assert_eq!(white, [255, 255, 255, 255]);
        assert!(red[0] == red[1] && red[1] == red[2] && green[0] > red[0]);
        // A full turn of the hue changes nothing.
        let turned = Filter::hue_rotate(360.0).apply([0.8, 0.4, 0.2]);
        for (is, was) in turned.into_iter().zip([0.8, 0.4, 0.2]) {
            assert!((is - was).abs() < 0.01);
        }
        let [r, g, b] = Filter::hue_rotate(120.0).apply([1.0, 0.0, 0.0]);
        assert!(g > r && g > b);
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
    fn several_movements_keep_about_their_speed() {
        let periods = periods(Effects::SPIN | Effects::RAINBOW, 1.0);
        assert_eq!(loop_length(None, &periods), 6000.0);
        // A long animation is not repeated for them.
        assert_eq!(loop_length(Some(9000.0), &periods), 9000.0);
    }

    #[test]
    fn a_long_wide_animation_stays_small() {
        let drawn = apply(&image(1200, 20), Effects::EXTRA_WIDE, false).unwrap();
        let bytes = drawn.as_bytes(0).unwrap().len() * drawn.frame_count();
        assert!(bytes <= MAX_BYTES && drawn.frame_count() > 100);
    }
}
