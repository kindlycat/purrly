//! Decoding the images on disk for drawing, and dropping the ones that are no
//! longer on screen.

use std::path::PathBuf;
use std::sync::Arc;

use super::cache::{cached_image_path, image_cache_dir, is_cached};
use super::effects::{self, EffectLoader};
use super::padding::{fit_frame, pad_fitted, pad_frame, pad_frames};
use super::preview_files::is_preview;

// ── decoded-image visibility tracking ─────────────────────────────────────
//
// GPUI's asset system keeps every decoded `RenderImage` (all animation frames)
// until `remove_asset` is called. These helpers drop the ones no longer on
// screen: `note_visible` records each image as it is drawn, and
// `evict_unseen_images` runs after a frame that drew the chat or the emote
// panel. Freeing the pixels also frees the GPU tiles (GPUI checks for dropped
// images).
//
// The chat body and the emote panel's grid are cached views: while they are
// reused, their images are on screen without being noted again. So an image
// counts as on screen when it was noted in the last frame that drew one of
// them, or in the current frame.

/// How long an image that is not an emote stays decoded after it was last
/// drawn: scrolling a little and back is instant.
const IMAGE_KEEP_ALIVE: std::time::Duration = std::time::Duration::from_secs(5);

/// How many bytes of decoded emotes are kept after they went off screen, so
/// that they need not be decoded again when they come back.
const OFF_SCREEN_EMOTE_BYTES: usize = 32 * 1024 * 1024;

/// How much of an image is decoded.
#[derive(Clone, Copy, Default, PartialEq)]
enum Decoded {
    #[default]
    Nothing,
    /// The start of an animation, by [`OpeningLoader`].
    Opening,
    /// All of a still image or a very short animation, by [`OpeningLoader`].
    Complete,
    /// All of it, by [`PaddedLoader`].
    Whole,
}

/// When and where an image was last drawn.
#[derive(Default)]
struct Seen {
    /// Milliseconds since an arbitrary epoch.
    at: u64,
    /// The last frame that drew it outside the emote panel's grid.
    frame: u64,
    /// The last of those frames that also drew the chat body, which may hold
    /// it. Apart from `frame`: a tooltip over the body draws its images in
    /// later frames too, and closes again.
    body_frame: u64,
    /// The last frame that drew it in the emote panel's grid.
    panel_frame: u64,
    /// The size of its decoded frames; 0 until they are ready.
    bytes: usize,
    decoded: Decoded,
    /// Whether [`PaddedLoader`] was started for it.
    loading: bool,
    /// The last frame that drew its opening.
    opening_frame: u64,
    /// Whether [`OpeningLoader`] was started for it and is not done.
    opening: bool,
    /// What is drawn while [`OpeningLoader`] decodes a longer opening.
    short: Option<std::sync::Arc<gpui_kit::RenderImage>>,
}

/// The decoded images, and which of them are on screen.
#[derive(Default)]
struct SeenImages {
    /// Counts the frames; 0 before the first one.
    frame: u64,
    /// The last frame that drew the chat body.
    body_frame: u64,
    /// The one before that.
    last_body_frame: u64,
    /// The last frame that drew the emote panel's grid, while it is open.
    panel_frame: Option<u64>,
    /// The one before that, if it was open.
    last_panel_frame: Option<u64>,
    images: std::collections::HashMap<gpui_kit::Resource, Seen>,
}

impl SeenImages {
    fn note(&mut self, resource: &gpui_kit::Resource, in_panel: bool, now: u64) {
        let frame = self.frame;
        let with_body = frame == self.body_frame;
        let seen = match self.images.get_mut(resource) {
            Some(seen) => seen,
            None => self.images.entry(resource.clone()).or_default(),
        };
        seen.at = now;
        if in_panel {
            seen.panel_frame = frame;
        } else {
            seen.frame = frame;
            if with_body {
                seen.body_frame = frame;
            }
        }
    }

    fn begin_body_pass(&mut self) {
        if self.body_frame != self.frame {
            self.last_body_frame = std::mem::replace(&mut self.body_frame, self.frame);
        }
    }

    fn begin_panel_pass(&mut self) {
        if self.panel_frame != Some(self.frame) {
            self.last_panel_frame = self.panel_frame.replace(self.frame);
        }
    }

    /// Records that the opening of an image is drawn, and tells whether it comes
    /// into view: the chat body or the panel's grid was last drawn without it.
    fn note_opening(&mut self, resource: &gpui_kit::Resource, in_panel: bool) -> bool {
        let (frame, last) = if in_panel {
            (self.frame, self.last_panel_frame)
        } else {
            (self.frame, Some(self.last_body_frame))
        };
        let Some(seen) = self.images.get_mut(resource) else {
            return true;
        };
        let drawn = std::mem::replace(&mut seen.opening_frame, frame);
        drawn != frame && last.is_none_or(|last| drawn < last)
    }

    fn on_screen(&self, seen: &Seen) -> bool {
        seen.frame == self.frame
            || seen.body_frame == self.body_frame
            || Some(seen.panel_frame) == self.panel_frame
    }

    /// The images with effects that are made from the image file `resource`.
    fn made_from(&self, resource: &gpui_kit::Resource) -> Vec<gpui_kit::Resource> {
        self.images
            .keys()
            .filter(|key| effects::split(key).is_some_and(|(file, _)| file == *resource))
            .cloned()
            .collect()
    }

    /// Returns the images that went off screen before [`PaddedLoader`] was done
    /// with them, and those before [`OpeningLoader`] was. Nothing would count
    /// what these decode.
    fn take_unfinished(&mut self) -> (Vec<gpui_kit::Resource>, Vec<gpui_kit::Resource>) {
        let unfinished = |is_unfinished: fn(&Seen) -> bool| -> Vec<_> {
            self.images
                .iter()
                .filter(|(_, seen)| is_unfinished(seen) && !self.on_screen(seen))
                .map(|(resource, _)| resource.clone())
                .collect()
        };
        let whole = unfinished(|seen| seen.loading && seen.decoded != Decoded::Whole);
        let openings = unfinished(|seen| seen.opening);
        for resource in &whole {
            if let Some(seen) = self.images.get_mut(resource) {
                seen.loading = false;
            }
        }
        for resource in &openings {
            if let Some(seen) = self.images.get_mut(resource) {
                seen.opening = false;
            }
        }
        (whole, openings)
    }

    /// Forgets and returns the images to drop: emotes off screen that do not
    /// fit in `budget` bytes, the least recently seen first, and other images
    /// off screen for [`IMAGE_KEEP_ALIVE`].
    fn take_expired(
        &mut self,
        now: u64,
        budget: usize,
        is_emote: impl Fn(&gpui_kit::Resource) -> bool,
    ) -> Vec<gpui_kit::Resource> {
        let mut emotes = Vec::new();
        let mut expired = Vec::new();
        for (resource, seen) in &self.images {
            if self.on_screen(seen) {
                continue;
            }
            if seen.bytes > 0 && is_emote(resource) {
                emotes.push((seen.at, seen.bytes, resource));
            } else if now.saturating_sub(seen.at) > IMAGE_KEEP_ALIVE.as_millis() as u64 {
                expired.push(resource.clone());
            }
        }
        emotes.sort_unstable_by_key(|(at, ..)| std::cmp::Reverse(*at));
        let mut kept = 0;
        for (_, bytes, resource) in emotes {
            kept += bytes;
            if kept > budget {
                expired.push(resource.clone());
            }
        }
        for resource in &expired {
            self.images.remove(resource);
        }
        expired
    }
}

thread_local! {
    static SEEN: std::cell::RefCell<SeenImages> = std::cell::RefCell::default();
    /// Whether the emote panel's grid is being drawn; see [`in_panel`].
    static IN_PANEL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn now_ms() -> u64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START
        .get_or_init(std::time::Instant::now)
        .elapsed()
        .as_millis() as u64
}

/// Records that an image is drawn in this frame.
pub fn note_visible(resource: &gpui_kit::Resource) {
    let in_panel = IN_PANEL.with(|p| p.get());
    SEEN.with_borrow_mut(|seen| seen.note(resource, in_panel, now_ms()));
}

/// How much is decoded of an image that was drawn.
fn decoded(resource: &gpui_kit::Resource) -> Decoded {
    SEEN.with_borrow(|seen| {
        seen.images
            .get(resource)
            .map_or(Decoded::Nothing, |seen| seen.decoded)
    })
}

/// Records what is decoded of an image that is drawn in this frame.
fn set_decoded(resource: &gpui_kit::Resource, decoded: Decoded, image: &gpui_kit::RenderImage) {
    SEEN.with_borrow_mut(|seen| {
        if let Some(seen) = seen.images.get_mut(resource) {
            seen.decoded = decoded;
            seen.bytes = decoded_bytes(image);
            seen.opening = false;
            seen.short = None;
        }
    });
}

/// The opening that is drawn while a longer one is decoded.
fn short_opening(resource: &gpui_kit::Resource) -> Option<std::sync::Arc<gpui_kit::RenderImage>> {
    SEEN.with_borrow(|seen| seen.images.get(resource)?.short.clone())
}

/// Runs `f`, which draws a part of the emote panel's grid.
pub fn in_panel<R>(f: impl FnOnce() -> R) -> R {
    let prev = IN_PANEL.with(|p| p.replace(true));
    let out = f();
    IN_PANEL.with(|p| p.set(prev));
    out
}

/// Call when the window starts to draw a frame, before the two below.
pub fn begin_frame() {
    SEEN.with_borrow_mut(|seen| seen.frame += 1);
}

/// Call when the chat body is drawn anew.
pub fn begin_body_pass(cx: &mut gpui_kit::App) {
    SEEN.with_borrow_mut(SeenImages::begin_body_pass);
    // Once the frame has noted every image it draws.
    cx.defer(evict_unseen_images);
}

/// Call when the emote panel's grid is drawn anew.
pub fn begin_panel_pass(cx: &mut gpui_kit::App) {
    SEEN.with_borrow_mut(SeenImages::begin_panel_pass);
    cx.defer(evict_unseen_images);
}

/// Call while the emote panel is closed: its images are off screen.
pub fn panel_closed() {
    SEEN.with_borrow_mut(|seen| seen.panel_frame = None);
    FIRST_FRAMES.with_borrow_mut(|first| {
        if first.task.is_some() {
            *first = FirstFrames::default();
        }
    });
}

/// How many bytes of [`FirstFrames`] are kept. Those of a channel with a
/// thousand emotes take about 25 MB.
const FIRST_FRAMES_BYTES: usize = 48 * 1024 * 1024;

/// The first frames of all the emotes that the open emote panel lists. They are
/// drawn until more is decoded, so that nothing is blank however far the list
/// jumps, as it does with a mouse wheel.
#[derive(Default)]
struct FirstFrames {
    frames: std::collections::HashMap<PathBuf, Arc<gpui_kit::RenderImage>>,
    /// Decodes them; kept when it is done, until the panel closes.
    task: Option<gpui_kit::Task<()>>,
}

thread_local! {
    static FIRST_FRAMES: std::cell::RefCell<FirstFrames> = std::cell::RefCell::default();
}

/// Decodes the first frames of the emotes at `urls`, which the emote panel lists
/// from now on. Skips those that are not downloaded.
pub fn load_first_frames<'a>(urls: impl Iterator<Item = &'a str>, cx: &mut gpui_kit::App) {
    /// How many are decoded by one thread at a time, and by how many threads.
    const BATCH: usize = 32;
    const THREADS: usize = 4;
    let paths: Vec<PathBuf> = urls
        .filter(|url| is_cached(url))
        .filter_map(cached_image_path)
        .collect();
    FIRST_FRAMES.with_borrow_mut(|first| {
        // Those of another tab of the panel are not needed any more.
        let listed: std::collections::HashSet<&PathBuf> = paths.iter().collect();
        first.frames.retain(|path, _| listed.contains(path));
    });
    let task = cx.spawn(async move |cx| {
        for paths in paths.chunks(BATCH * THREADS) {
            let missing: Vec<PathBuf> = FIRST_FRAMES.with_borrow(|first| {
                let missing = |path: &&PathBuf| !first.frames.contains_key(*path);
                paths.iter().filter(missing).cloned().collect()
            });
            let batches: Vec<_> = missing
                .chunks(BATCH)
                .map(|batch| {
                    let batch = batch.to_vec();
                    cx.background_executor().spawn(async move {
                        let decode = |path: PathBuf| Some((decode_first(&path)?, path));
                        batch.into_iter().filter_map(decode).collect::<Vec<_>>()
                    })
                })
                .collect();
            let mut full = false;
            for batch in batches {
                let batch = batch.await;
                FIRST_FRAMES.with_borrow_mut(|first| {
                    let frames = batch
                        .into_iter()
                        .map(|(image, path)| (path, Arc::new(image)));
                    first.frames.extend(frames);
                    let bytes: usize = first.frames.values().map(|i| decoded_bytes(i)).sum();
                    full = bytes >= FIRST_FRAMES_BYTES;
                });
            }
            // Those in view may be among them.
            cx.update(crate::app::emote_picker::notify_grid_view);
            if full {
                break;
            }
        }
    });
    FIRST_FRAMES.with_borrow_mut(|first| first.task = Some(task));
}

/// The first frame of an emote that the open emote panel lists, once decoded.
pub fn first_frame(resource: &gpui_kit::Resource) -> Option<Arc<gpui_kit::RenderImage>> {
    let gpui_kit::Resource::Path(path) = resource else {
        return None;
    };
    FIRST_FRAMES.with_borrow(|first| first.frames.get(path.as_ref()).cloned())
}

/// Decodes the first frame of the image at `path`, padded.
fn decode_first(path: &std::path::Path) -> Option<gpui_kit::RenderImage> {
    if let Some((image, _)) = decode_animation(path, std::time::Duration::ZERO) {
        return Some(image);
    }
    let mut image = image::load_from_memory(&std::fs::read(path).ok()?)
        .ok()?
        .into_rgba8();
    // GPUI draws BGRA.
    for px in image.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
    let (w, h) = image.dimensions();
    let frame = image::Frame::new(pad_frame(&image, w, h));
    Some(gpui_kit::RenderImage::new(smallvec::smallvec![frame]))
}

/// Drops the decoded images that are no longer needed (see
/// [`SeenImages::take_unfinished`] and [`SeenImages::take_expired`]).
fn evict_unseen_images(cx: &mut gpui_kit::App) {
    let (whole, openings) = SEEN.with_borrow_mut(SeenImages::take_unfinished);
    for resource in whole {
        cx.remove_asset::<PaddedLoader>(&resource);
    }
    for resource in openings {
        cx.remove_asset::<OpeningLoader>(&resource);
    }
    let dir = image_cache_dir();
    let is_emote = |resource: &gpui_kit::Resource| matches!(resource, gpui_kit::Resource::Path(path) if path.parent() == Some(&dir));
    let expired =
        SEEN.with_borrow_mut(|seen| seen.take_expired(now_ms(), OFF_SCREEN_EMOTE_BYTES, is_emote));
    for resource in expired {
        drop_decoded(resource, cx);
    }
}

/// Drops the decoded copies of an image file that has changed, also the ones
/// with effects.
pub(super) fn drop_changed(resource: gpui_kit::Resource, cx: &mut gpui_kit::App) {
    for changed in SEEN.with_borrow(|seen| seen.made_from(&resource)) {
        drop_decoded(changed, cx);
    }
    drop_decoded(resource, cx);
}

/// Drops the decoded copies of an image.
fn drop_decoded(resource: gpui_kit::Resource, cx: &mut gpui_kit::App) {
    cx.remove_asset::<PaddedLoader>(&resource);
    cx.remove_asset::<OpeningLoader>(&resource);
    cx.remove_asset::<PreviewLoader>(&resource);
    if effects::split(&resource).is_some() {
        for still in [false, true] {
            cx.remove_asset::<EffectLoader>(&(resource.clone(), still));
        }
    }
    gpui_kit::ImageSource::Resource(resource).remove_asset(cx);
}

/// The size of an image's decoded frames, which all have the same dimensions.
fn decoded_bytes(image: &gpui_kit::RenderImage) -> usize {
    image.as_bytes(0).map_or(0, <[u8]>::len) * image.frame_count()
}

/// An image decoded and padded once, cached by GPUI's asset system.
///
/// Decoding (and the padding pass) run on the background executor when
/// the asset is first used, and the result lives in GPUI's asset cache like
/// any other image: a caller that uses it from prepaint is notified when it
/// is ready, and eviction drops the GPU tiles. Animations are decoded by
/// [`decode_animation`], everything else by GPUI's `ImgResourceLoader`;
/// [`use_padded`] is the convenience wrapper for callers.
pub enum PaddedLoader {}

impl gpui_kit::Asset for PaddedLoader {
    type Source = gpui_kit::Resource;
    type Output = Result<std::sync::Arc<gpui_kit::RenderImage>, gpui_kit::ImageCacheError>;

    fn load(
        source: Self::Source,
        cx: &mut gpui_kit::App,
    ) -> impl std::future::Future<Output = Self::Output> + Send + 'static {
        // In the emote panel, after the openings of what comes into view
        // meanwhile. The chat shows nothing until this is done.
        let priority = if IN_PANEL.get() {
            gpui_kit::Priority::Low
        } else {
            gpui_kit::Priority::Medium
        };
        let executor = cx.background_executor().clone();
        let loaded = load_padded(source, std::time::Duration::MAX, cx);
        let running = RunningLoad::start();
        async move {
            // A load that is cancelled counts until its thread is done with it.
            let loaded = executor.spawn_with_priority(priority, async move {
                let _running = running;
                loaded.await
            });
            Ok(loaded.await?.0)
        }
    }
}

/// How many images [`PaddedLoader`] is decoding.
static RUNNING_LOADS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Counts in [`RUNNING_LOADS`] until it is dropped, with the load it is part of.
struct RunningLoad;

impl RunningLoad {
    fn start() -> Self {
        RUNNING_LOADS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Self
    }
}

impl Drop for RunningLoad {
    fn drop(&mut self) {
        RUNNING_LOADS.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
    }
}

/// How many animations are decoded at once while the emote panel scrolls. Many
/// are gone before they are ready, so this bounds what a fast scroll costs.
pub const SCROLLING_LOADS: usize = 1;

/// The most of an animation that [`OpeningLoader`] decodes: about as long as an
/// emote is in view when the panel scrolls almost too fast to decode the rest.
pub const OPENING: std::time::Duration = std::time::Duration::from_millis(700);

thread_local! {
    /// How much of an animation [`OpeningLoader`] decodes when it is started.
    static OPENING_LENGTH: std::cell::Cell<std::time::Duration> =
        const { std::cell::Cell::new(OPENING) };
}

/// [`PaddedLoader`] for only the start of an animation ([`OPENING_LENGTH`]), which
/// takes a small part of the time and memory; only its first frame while
/// animations are switched off. Also tells whether that is all of the image.
/// [`use_opening`] is the convenience wrapper for callers.
enum OpeningLoader {}

impl gpui_kit::Asset for OpeningLoader {
    type Source = gpui_kit::Resource;
    type Output = Padded;

    fn load(
        source: Self::Source,
        cx: &mut gpui_kit::App,
    ) -> impl std::future::Future<Output = Self::Output> + Send + 'static {
        let length = if animations_off(cx) {
            std::time::Duration::ZERO
        } else {
            OPENING_LENGTH.get()
        };
        load_padded(source, length, cx)
    }
}

/// Whether nothing is ever animated, in any window.
fn animations_off(cx: &gpui_kit::App) -> bool {
    !crate::config::settings().animate_emotes || cx.reduce_motion()
}

/// A decoded and padded image, and whether that is all of it.
pub(super) type Padded =
    Result<(std::sync::Arc<gpui_kit::RenderImage>, bool), gpui_kit::ImageCacheError>;

/// Decodes and pads an image, but of an animation no more than its first
/// `length`. Also tells whether that is all of the image.
pub(super) fn load_padded(
    source: gpui_kit::Resource,
    length: std::time::Duration,
    cx: &mut gpui_kit::App,
) -> impl std::future::Future<Output = Padded> + Send + 'static {
    let file = match &source {
        gpui_kit::Resource::Path(path) => Some(path.clone()),
        _ => None,
    };
    // Does nothing until it is awaited.
    let decoded = <gpui_kit::ImgResourceLoader as gpui_kit::Asset>::load(source, cx);
    async move {
        let animation = file.and_then(|path| decode_animation(&path, length));
        if let Some((image, complete)) = animation {
            return Ok((std::sync::Arc::new(image), complete));
        }
        let data = decoded.await?;
        Ok((pad_frames(&data), true))
    }
}

/// The largest image file that is decoded, as in GPUI's own loader.
const MAX_IMAGE_FILE_BYTES: u64 = 128 * 1024 * 1024;

/// Decodes the animated GIF or WebP file at `path`, up to the frame that ends
/// at `length` or later, and tells whether that is all of it. Each frame is
/// padded as it comes, so that there is never a second copy of the whole
/// animation. `None` for any other file, and for one that cannot be decoded.
///
/// Some emotes start with empty frames. Those are left out unless this is all of
/// the animation, so that there is something to see at once.
fn decode_animation(
    path: &std::path::Path,
    length: std::time::Duration,
) -> Option<(gpui_kit::RenderImage, bool)> {
    let file = std::fs::metadata(path).ok()?;
    if !file.is_file() || file.len() > MAX_IMAGE_FILE_BYTES {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    let frames = animation_frames(&bytes)?;
    let mut padded: smallvec::SmallVec<[image::Frame; 1]> = smallvec::SmallVec::new();
    let mut empty = Vec::new();
    let mut decoded = std::time::Duration::ZERO;
    // What comes before a broken frame is kept. Going on after one may never
    // end: a GIF that is cut short gives the same error again and again.
    for frame in frames.map_while(Result::ok) {
        let delay = frame.delay();
        let mut buffer = frame.into_buffer();
        // GPUI draws BGRA.
        for px in buffer.as_chunks_mut::<4>().0 {
            px.swap(0, 2);
        }
        let (w, h) = buffer.dimensions();
        let is_empty = padded.is_empty() && is_transparent(&buffer);
        let frame = image::Frame::from_parts(pad_frame(&buffer, w, h), 0, 0, delay);
        if is_empty {
            empty.push(frame);
            continue;
        }
        padded.push(frame);
        decoded = decoded.saturating_add(delay.into());
        if decoded >= length {
            return Some((gpui_kit::RenderImage::new(padded), false));
        }
    }
    padded.insert_many(0, empty);
    (!padded.is_empty()).then(|| (gpui_kit::RenderImage::new(padded), true))
}

/// The frames of an animated GIF or WebP, in RGBA. `None` for any other image.
fn animation_frames(bytes: &[u8]) -> Option<image::Frames<'_>> {
    use image::codecs::{gif::GifDecoder, webp::WebPDecoder};
    use image::{AnimationDecoder as _, ImageDecoder as _};
    use std::io::Cursor;

    Some(match image::guess_format(bytes).ok()? {
        image::ImageFormat::Gif => {
            let mut decoder = GifDecoder::new(Cursor::new(bytes)).ok()?;
            // A frame can be larger than the canvas, and the decoder has no
            // limit of its own. It holds a frame and up to two canvases.
            let (w, h) = decoder.dimensions();
            let canvas = u64::from(w) * u64::from(h) * 4;
            let mut limits = image::Limits::no_limits();
            limits.max_alloc = Some(canvas * 2 + MAX_FRAME_BYTES);
            decoder.set_limits(limits).ok()?;
            decoder.into_frames()
        }
        image::ImageFormat::WebP => {
            let mut decoder = WebPDecoder::new(Cursor::new(bytes)).ok()?;
            if !decoder.has_animation() {
                return None;
            }
            let _ = decoder.set_background_color(image::Rgba([0, 0, 0, 0]));
            decoder.into_frames()
        }
        _ => return None,
    })
}

/// The largest frame of an animation, decoded.
const MAX_FRAME_BYTES: u64 = 128 * 1024 * 1024;

/// The largest still image, decoded.
const MAX_STILL_BYTES: u64 = 512 * 1024 * 1024;

/// What [`decode_within`] made of an image.
pub(super) enum Bounded {
    Animation(gpui_kit::RenderImage),
    /// Not animated, and small enough for GPUI to decode. GPUI has no limits of
    /// its own, so nothing else may be left to it.
    Still,
    /// Too large, or broken.
    Refused,
}

/// How many bytes the image takes decoded, or one frame of it.
fn decoded_frame_bytes(bytes: &[u8]) -> Option<u64> {
    use image::ImageDecoder as _;
    let decoder = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?
        .into_decoder()
        .ok()?;
    let (w, h) = decoder.dimensions();
    // GPUI makes an RGBA copy; the image itself can have deeper colours.
    let rgba = (u64::from(w) * u64::from(h)).saturating_mul(4);
    Some(decoder.total_bytes().max(rgba))
}

/// Decodes the animated GIF or WebP in `bytes`: as many frames as fit in
/// `max_bytes` after `finish`, which gets each as BGRA as soon as it is decoded.
/// Other images are only checked for their size.
pub(super) fn decode_within(
    bytes: &[u8],
    max_bytes: usize,
    finish: impl Fn(image::RgbaImage) -> image::RgbaImage,
) -> Bounded {
    let Some(frame_bytes) = decoded_frame_bytes(bytes) else {
        return Bounded::Refused;
    };
    let Some(decoder_frames) = animation_frames(bytes) else {
        return if frame_bytes <= MAX_STILL_BYTES {
            Bounded::Still
        } else {
            Bounded::Refused
        };
    };
    if frame_bytes > MAX_FRAME_BYTES {
        return Bounded::Refused;
    }
    let mut frames: smallvec::SmallVec<[image::Frame; 1]> = smallvec::SmallVec::new();
    let mut used = 0;
    // A broken frame ends it, as in `decode_animation`.
    for frame in decoder_frames.map_while(Result::ok) {
        let delay = frame.delay();
        let mut buffer = frame.into_buffer();
        // GPUI draws BGRA.
        for px in buffer.as_chunks_mut::<4>().0 {
            px.swap(0, 2);
        }
        let buffer = finish(buffer);
        used += buffer.as_raw().len();
        if used > max_bytes && !frames.is_empty() {
            break;
        }
        frames.push(image::Frame::from_parts(buffer, 0, 0, delay));
    }
    if frames.is_empty() {
        return Bounded::Refused;
    }
    Bounded::Animation(gpui_kit::RenderImage::new(frames))
}

/// Whether nothing is to be seen in `pixels`, of 4 bytes with the alpha last.
fn is_transparent(pixels: &[u8]) -> bool {
    pixels.as_chunks::<4>().0.iter().all(|px| px[3] == 0)
}

/// How many frames `image` starts with that are empty; 0 if they all are.
pub fn empty_frames(image: &gpui_kit::RenderImage) -> usize {
    (0..image.frame_count())
        .position(|i| image.as_bytes(i).is_some_and(|px| !is_transparent(px)))
        .unwrap_or(0)
}

/// Uses the padded asset for `resource` from a prepaint/paint pass of
/// the current view: decoding happens off the UI thread, and the view is
/// notified when the image is ready. Returns `None` while loading (or on a
/// decode error).
///
/// An animation is only its first frame while animations are switched off, and
/// only its opening until the rest is ready, if that is decoded already.
pub fn use_padded(
    resource: &gpui_kit::Resource,
    window: &mut gpui_kit::Window,
    cx: &mut gpui_kit::App,
) -> Option<std::sync::Arc<gpui_kit::RenderImage>> {
    if is_preview(resource) {
        note_visible(resource);
        let data = window.use_asset::<PreviewLoader>(resource, cx)?.ok()?;
        set_decoded(resource, Decoded::Whole, &data);
        return Some(data);
    }
    if effects::split(resource).is_some() {
        note_visible(resource);
        let source = (resource.clone(), animations_off(cx));
        let data = window.use_asset::<EffectLoader>(&source, cx)?.ok()?;
        set_decoded(resource, Decoded::Whole, &data);
        return Some(data);
    }
    if animations_off(cx) {
        let data = use_opening(resource, std::time::Duration::ZERO, window, cx)?;
        if decoded(resource) != Decoded::Whole {
            stop_loading(resource, cx);
            return Some(data);
        }
        if data.frame_count() == 1 {
            return Some(data);
        }
        // It was decoded before animations were switched off: keep it only
        // until its first frame is ready.
        let Some(Ok((first, _))) = window.use_asset::<OpeningLoader>(resource, cx) else {
            return Some(data);
        };
        cx.remove_asset::<PaddedLoader>(resource);
        set_decoded(resource, Decoded::Opening, &first);
        set_loading(resource, false);
        return Some(first);
    }
    note_visible(resource);
    let before = decoded(resource);
    if before == Decoded::Complete {
        return use_opening(resource, std::time::Duration::ZERO, window, cx);
    }
    set_loading(resource, true);
    let loaded = window.use_asset::<PaddedLoader>(resource, cx);
    if before != Decoded::Opening {
        let short = short_opening(resource);
        let Some(Ok(data)) = loaded else {
            return short;
        };
        if let Some(short) = short {
            crate::ui::chatline::play_on(&short, &data);
        }
        if before == Decoded::Nothing {
            // It may have been started, but is not needed any more.
            cx.remove_asset::<OpeningLoader>(resource);
        }
        set_decoded(resource, Decoded::Whole, &data);
        return Some(data);
    }
    let opening = use_opening(resource, std::time::Duration::ZERO, window, cx);
    let Some(Ok(data)) = loaded else {
        return opening;
    };
    if let Some(opening) = opening {
        crate::ui::chatline::play_on(&opening, &data);
    }
    cx.remove_asset::<OpeningLoader>(resource);
    set_decoded(resource, Decoded::Whole, &data);
    Some(data)
}

/// [`use_padded`] for an image in a list that scrolls: an animation plays its
/// opening, of about `length`, at once. That takes a small part of the time that
/// all of it does, so a whole page moves soon after a fast scroll stops. The
/// rest is decoded once the opening is there, while fewer than `loads`
/// animations are being decoded.
pub fn use_opening_first(
    resource: &gpui_kit::Resource,
    length: std::time::Duration,
    loads: usize,
    window: &mut gpui_kit::Window,
    cx: &mut gpui_kit::App,
) -> Option<std::sync::Arc<gpui_kit::RenderImage>> {
    if animations_off(cx) {
        return use_padded(resource, window, cx);
    }
    let opening = use_opening(resource, length, window, cx)?;
    let load = SEEN.with_borrow(|seen| {
        seen.images.get(resource).is_some_and(|seen| {
            let free = RUNNING_LOADS.load(std::sync::atomic::Ordering::Relaxed) < loads;
            seen.decoded == Decoded::Opening && (seen.loading || free)
        })
    });
    if load {
        use_padded(resource, window, cx)
    } else {
        Some(opening)
    }
}

/// The [`OpeningLoader`] copy of an image, of `length` if this starts it.
fn opening_asset(
    resource: &gpui_kit::Resource,
    length: std::time::Duration,
    window: &mut gpui_kit::Window,
    cx: &mut gpui_kit::App,
) -> Option<<OpeningLoader as gpui_kit::Asset>::Output> {
    OPENING_LENGTH.set(length);
    window.use_asset::<OpeningLoader>(resource, cx)
}

/// The image if it is decoded, else its opening, which plays from when it comes
/// into view. If much less than `length` of it is decoded, a longer one is, and
/// the short one stays until that is ready. During a fast scroll, with a `length`
/// below [`OPENING`], that is only done for an image that comes into view.
fn use_opening(
    resource: &gpui_kit::Resource,
    length: std::time::Duration,
    window: &mut gpui_kit::Window,
    cx: &mut gpui_kit::App,
) -> Option<std::sync::Arc<gpui_kit::RenderImage>> {
    note_visible(resource);
    let in_panel = IN_PANEL.with(|p| p.get());
    let comes_into_view = SEEN.with_borrow_mut(|seen| seen.note_opening(resource, in_panel));
    let before = decoded(resource);
    if before == Decoded::Whole {
        return window.use_asset::<PaddedLoader>(resource, cx)?.ok();
    }
    let mut short = short_opening(resource);
    // With nothing to draw yet, the first frame is decoded by itself.
    let nothing = before == Decoded::Nothing && short.is_none();
    let at_first = if nothing && length == OPENING && first_frame(resource).is_none() {
        std::time::Duration::ZERO
    } else {
        length
    };
    let mut loaded = opening_asset(resource, at_first, window, cx);
    if short.is_none()
        && (comes_into_view || length == OPENING)
        && let Some(Ok((data, false))) = &loaded
        && crate::ui::chatline::animation_length(data) < length / 2
    {
        let data = data.clone();
        if before == Decoded::Nothing || comes_into_view {
            crate::ui::chatline::play_opening(&data);
        }
        cx.remove_asset::<OpeningLoader>(resource);
        set_decoded(resource, Decoded::Nothing, &data);
        SEEN.with_borrow_mut(|seen| {
            if let Some(seen) = seen.images.get_mut(resource) {
                seen.short = Some(data.clone());
            }
        });
        short = Some(data);
        loaded = opening_asset(resource, length, window, cx);
    }
    let Some(Ok((data, complete))) = loaded else {
        let pending = loaded.is_none();
        SEEN.with_borrow_mut(|seen| {
            if let Some(seen) = seen.images.get_mut(resource) {
                seen.opening = pending;
            }
        });
        return short;
    };
    if complete {
        if let Some(short) = short {
            crate::ui::chatline::play_on(&short, &data);
        }
        set_decoded(resource, Decoded::Complete, &data);
        stop_loading(resource, cx);
        return Some(data);
    }
    if let Some(short) = short {
        crate::ui::chatline::play_opening_on(&short, &data);
    } else if before == Decoded::Nothing || comes_into_view {
        crate::ui::chatline::play_opening(&data);
    }
    set_decoded(resource, Decoded::Opening, &data);
    Some(data)
}

/// Drops what [`PaddedLoader`] decodes of an image, if it was started, because
/// its [`OpeningLoader`] copy is all that is needed.
fn stop_loading(resource: &gpui_kit::Resource, cx: &mut gpui_kit::App) {
    let loading = SEEN.with_borrow(|seen| seen.images.get(resource).is_some_and(|s| s.loading));
    if loading {
        cx.remove_asset::<PaddedLoader>(resource);
        set_loading(resource, false);
    }
}

/// Records whether [`PaddedLoader`] was started for an image.
fn set_loading(resource: &gpui_kit::Resource, loading: bool) {
    SEEN.with_borrow_mut(|seen| {
        if let Some(seen) = seen.images.get_mut(resource) {
            seen.loading = loading;
        }
    });
}

/// The largest decoded size of a chat preview: twice the preview's box, so it
/// stays sharp on a 2x display.
pub(super) const PREVIEW_PIXELS: (u32, u32) = (600, 500);

/// How much memory the decoded frames of one animated chat preview may take. Of a
/// longer one only the start is played.
const MAX_PREVIEW_BYTES: usize = 256 * 1024 * 1024;

/// Decodes the preview file at `path` if it is animated. Each frame is shrunk as it
/// comes, so that the animation is never in memory at full size.
fn decode_preview(path: &std::path::Path) -> std::io::Result<Bounded> {
    let file = std::fs::metadata(path)?;
    if !file.is_file() || file.len() > MAX_IMAGE_FILE_BYTES {
        return Ok(Bounded::Refused);
    }
    let bytes = std::fs::read(path)?;
    Ok(decode_within(&bytes, MAX_PREVIEW_BYTES, |frame| {
        let (w, h) = frame.dimensions();
        fit_frame(&frame, w, h, Some(PREVIEW_PIXELS))
    }))
}

/// [`PaddedLoader`] for chat previews: every frame is also shrunk to fit
/// [`PREVIEW_PIXELS`], so a large photo does not stay decoded at full size.
pub enum PreviewLoader {}

impl gpui_kit::Asset for PreviewLoader {
    type Source = gpui_kit::Resource;
    type Output = Result<std::sync::Arc<gpui_kit::RenderImage>, gpui_kit::ImageCacheError>;

    fn load(
        source: Self::Source,
        cx: &mut gpui_kit::App,
    ) -> impl std::future::Future<Output = Self::Output> + Send + 'static {
        // The chat leaves the preview blank until this asset is ready, so it
        // has to be redrawn then. A dropped sender (eviction) also wakes it.
        let (done, wait) = futures::channel::oneshot::channel::<()>();
        cx.spawn(async move |cx| {
            if wait.await.is_ok() {
                cx.update(|cx| cx.refresh_windows());
            }
        })
        .detach();
        let executor = cx.background_executor().clone();
        let file = match &source {
            gpui_kit::Resource::Path(path) => Some(path.clone()),
            _ => None,
        };
        // Does nothing until it is awaited.
        let decoded = <gpui_kit::ImgResourceLoader as gpui_kit::Asset>::load(source, cx);
        async move {
            let result = executor
                .spawn(async move {
                    if let Some(path) = file {
                        match decode_preview(&path)? {
                            Bounded::Animation(image) => return Ok(std::sync::Arc::new(image)),
                            Bounded::Still => {}
                            Bounded::Refused => {
                                return Err(gpui_kit::ImageCacheError::Asset(
                                    "the image is broken or too large to decode".into(),
                                ));
                            }
                        }
                    }
                    let data = decoded.await?;
                    Ok(pad_fitted(&data, Some(PREVIEW_PIXELS)))
                })
                .await;
            let _ = done.send(());
            result
        }
    }
}

/// Whether the preview at `resource` is decoded: `None` while it is loading
/// (which this starts), `Some(false)` when it cannot be decoded.
pub fn preview_decoded(resource: &gpui_kit::Resource, cx: &mut gpui_kit::App) -> Option<bool> {
    note_visible(resource);
    cx.fetch_asset::<PreviewLoader>(resource)
        .map(|result| result.is_ok())
}

#[cfg(test)]
mod tests {
    use super::{SeenImages, decode_animation, decode_first, pad_frame};
    use crate::emotes::effects::Effects;
    use image::{Delay, Frame, RgbaImage};
    use std::time::Duration;

    #[test]
    fn copies_with_effects_are_found_by_their_file() {
        let resource = |file: &str, bits: u32| {
            let source = std::path::PathBuf::from(file).into();
            match crate::images::effects::with_effects(source, Effects::from_bits(bits)) {
                gpui_kit::ImageSource::Resource(resource) => resource,
                _ => unreachable!(),
            }
        };
        let mut seen = SeenImages::default();
        for (file, bits) in [
            ("/a.webp", 0),
            ("/a.webp", 1),
            ("/a.webp", 2),
            ("/b.webp", 1),
        ] {
            seen.note(&resource(file, bits), false, 0);
        }
        let found = seen.made_from(&resource("/a.webp", 0));
        assert_eq!(found.len(), 2);
        assert!(found.contains(&resource("/a.webp", 1)));
        assert!(found.contains(&resource("/a.webp", 2)));
    }

    #[test]
    fn an_animation_is_decoded_and_padded_frame_by_frame() {
        let path = std::env::temp_dir().join(format!("purrly-decode-{}", std::process::id()));
        // Three frames of one colour each, with their own delays.
        let rgba = [[255, 0, 0, 255], [0, 255, 0, 255], [0, 0, 255, 255]];
        let mut file = Vec::new();
        {
            let mut encoder = image::codecs::gif::GifEncoder::new(&mut file);
            for (i, colour) in rgba.into_iter().enumerate() {
                let delay = Delay::from_numer_denom_ms(20 * (i as u32 + 1), 1);
                let buffer = RgbaImage::from_pixel(3, 2, image::Rgba(colour));
                encoder
                    .encode_frame(Frame::from_parts(buffer, 0, 0, delay))
                    .unwrap();
            }
        }
        std::fs::write(&path, &file).unwrap();
        let decoded = decode_animation(&path, Duration::MAX);
        let first = decode_animation(&path, Duration::ZERO);
        let opening = decode_animation(&path, Duration::from_millis(50));
        // Cut short, without the byte that marks its end.
        std::fs::write(&path, &file[..file.len() - 1]).unwrap();
        let cut = decode_animation(&path, Duration::MAX);
        // Other files are left to GPUI.
        std::fs::write(&path, "not an image").unwrap();
        let other = decode_animation(&path, Duration::MAX);
        std::fs::remove_file(&path).unwrap();

        let (decoded, complete) = decoded.unwrap();
        assert_eq!((decoded.frame_count(), complete), (3, true));
        for (i, [r, g, b, a]) in rgba.into_iter().enumerate() {
            let expected = pad_frame(&[b, g, r, a].repeat(6), 3, 2);
            assert_eq!(decoded.as_bytes(i).unwrap(), expected.as_raw().as_slice());
            let ms = std::time::Duration::from(decoded.delay(i)).as_millis();
            assert_eq!(ms, 20 * (i as u128 + 1));
        }
        // Only the start of it.
        let (first, complete) = first.unwrap();
        assert_eq!((first.frame_count(), complete), (1, false));
        assert_eq!(first.as_bytes(0), decoded.as_bytes(0));
        let (opening, complete) = opening.unwrap();
        assert_eq!((opening.frame_count(), complete), (2, false));
        assert_eq!(opening.as_bytes(1), decoded.as_bytes(1));
        assert_eq!(cut.unwrap().0.frame_count(), 3);
        assert!(other.is_none());
    }

    #[test]
    fn the_first_frame_of_a_still_image_is_all_of_it() {
        let path = std::env::temp_dir().join(format!("purrly-first-{}", std::process::id()));
        let still = RgbaImage::from_pixel(3, 2, image::Rgba([10, 20, 30, 255]));
        still
            .save_with_format(&path, image::ImageFormat::Png)
            .unwrap();
        let first = decode_first(&path);
        std::fs::write(&path, "not an image").unwrap();
        let other = decode_first(&path);
        std::fs::remove_file(&path).unwrap();
        let expected = pad_frame(&[30, 20, 10, 255].repeat(6), 3, 2);
        let first = first.unwrap();
        assert_eq!(first.frame_count(), 1);
        assert_eq!(first.as_bytes(0).unwrap(), expected.as_raw().as_slice());
        assert!(other.is_none());
    }

    #[test]
    fn an_animation_starts_with_something_to_see() {
        let path = std::env::temp_dir().join(format!("purrly-empty-{}", std::process::id()));
        let decode = |alphas: &[u8], length| {
            let mut file = Vec::new();
            let mut encoder = image::codecs::gif::GifEncoder::new(&mut file);
            for (i, &alpha) in alphas.iter().enumerate() {
                let delay = Delay::from_numer_denom_ms(20 * (i as u32 + 1), 1);
                let buffer = RgbaImage::from_pixel(3, 2, image::Rgba([255, 0, 0, alpha]));
                encoder
                    .encode_frame(Frame::from_parts(buffer, 0, 0, delay))
                    .unwrap();
            }
            drop(encoder);
            std::fs::write(&path, &file).unwrap();
            let (image, complete) = decode_animation(&path, length).unwrap();
            let delays: Vec<_> = (0..image.frame_count())
                .map(|i| Duration::from(image.delay(i)).as_millis())
                .collect();
            (delays, complete, super::empty_frames(&image))
        };
        let first = decode(&[0, 0, 255, 255], Duration::ZERO);
        let whole = decode(&[0, 0, 255, 255], Duration::MAX);
        let nothing = decode(&[0, 0], Duration::ZERO);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(first, (vec![60], false, 0));
        // All of it is as in the file, to stay in step with other emotes.
        assert_eq!(whole, (vec![20, 40, 60, 80], true, 2));
        assert_eq!(nothing, (vec![20, 40], true, 0));
    }
}

#[cfg(test)]
mod eviction_tests {
    use super::{Decoded, IMAGE_KEEP_ALIVE, SeenImages};
    use gpui_kit::Resource;

    fn image(name: &str) -> Resource {
        Resource::Path(std::path::Path::new(name).into())
    }

    /// Starts a frame that draws the chat body with `emotes`, 10 bytes each.
    fn draw_body(seen: &mut SeenImages, now: u64, emotes: &[&str]) {
        seen.frame += 1;
        seen.body_frame = seen.frame;
        draw(seen, now, false, emotes);
    }

    fn draw(seen: &mut SeenImages, now: u64, in_panel: bool, emotes: &[&str]) {
        for name in emotes {
            seen.note(&image(name), in_panel, now);
            seen.images.get_mut(&image(name)).unwrap().bytes = 10;
        }
    }

    fn expired(seen: &mut SeenImages, now: u64, budget: usize) -> Vec<Resource> {
        seen.take_expired(now, budget, |_| true)
    }

    #[test]
    fn emotes_least_recently_seen_go_first_and_never_a_visible_one() {
        let mut seen = SeenImages::default();
        draw_body(&mut seen, 1, &["a", "shown"]);
        draw_body(&mut seen, 2, &["b", "shown"]);
        draw_body(&mut seen, 3, &["c", "shown"]);
        draw_body(&mut seen, 4, &["shown"]);
        // However long ago they were seen, they stay while they fit.
        assert_eq!(expired(&mut seen, u64::MAX, 30), []);
        assert_eq!(expired(&mut seen, 5, 20), [image("a")]);
        assert_eq!(expired(&mut seen, 5, 0).len(), 2);
        assert!(seen.images.contains_key(&image("shown")));
    }

    #[test]
    fn the_panel_spares_what_the_chat_shows() {
        let mut seen = SeenImages::default();
        draw_body(&mut seen, 1, &["both", "chat"]);
        // The panel opens and scrolls on; the chat is not drawn again.
        for (now, emotes) in [(2, ["both", "x"]), (3, ["y", "z"])] {
            seen.frame += 1;
            seen.panel_frame = Some(seen.frame);
            draw(&mut seen, now, true, &emotes);
        }
        assert_eq!(expired(&mut seen, 4, 0), [image("x")]);
        // A tooltip showed the image for a moment, above the chat.
        seen.frame += 1;
        draw(&mut seen, 5, false, &["chat"]);
        seen.frame += 1;
        assert_eq!(expired(&mut seen, 6, 0), []);
        // The panel closes.
        seen.panel_frame = None;
        assert_eq!(expired(&mut seen, 7, 0).len(), 2);
        assert_eq!(seen.images.len(), 2);
    }

    #[test]
    fn an_opening_comes_into_view_again_after_a_pass_without_it() {
        let mut seen = SeenImages::default();
        let mut pass = |now, emotes: &[&str]| -> Vec<bool> {
            seen.frame += 1;
            seen.begin_panel_pass();
            // Its cell notes an emote before its opening is drawn.
            draw(&mut seen, now, true, emotes);
            let note = |name: &&str| seen.note_opening(&image(name), true);
            emotes.iter().map(note).collect()
        };
        // Twice in the grid, which is one coming into view.
        assert_eq!(pass(1, &["a", "a"]), [true, false]);
        // It rested for long: nothing was drawn, but it stayed in view.
        assert_eq!(pass(90_000, &["a", "b"]), [false, true]);
        assert_eq!(pass(90_001, &["b"]), [false]);
        assert_eq!(pass(90_002, &["a", "b"]), [true, false]);
        // The panel was closed.
        seen.panel_frame = None;
        seen.frame += 1;
        seen.begin_panel_pass();
        assert!(seen.note_opening(&image("a"), true));
    }

    #[test]
    fn what_goes_off_screen_while_it_loads_is_dropped() {
        let mut seen = SeenImages::default();
        let all = ["shown", "ready", "loading", "opening", "longer"];
        draw_body(&mut seen, 1, &all);
        for (name, decoded, loading, opening) in [
            ("shown", Decoded::Opening, true, true),
            ("ready", Decoded::Whole, true, false),
            ("loading", Decoded::Opening, true, false),
            ("opening", Decoded::Opening, false, false),
            // Its first frame is drawn while a longer opening is decoded.
            ("longer", Decoded::Nothing, false, true),
        ] {
            let seen = seen.images.get_mut(&image(name)).unwrap();
            (seen.decoded, seen.loading, seen.opening) = (decoded, loading, opening);
        }
        assert_eq!(seen.take_unfinished(), (vec![], vec![]));
        draw_body(&mut seen, 2, &["shown"]);
        let unfinished = (vec![image("loading")], vec![image("longer")]);
        assert_eq!(seen.take_unfinished(), unfinished);
        assert_eq!(seen.take_unfinished(), (vec![], vec![]));
        // What is decoded of them is still kept within the budget.
        assert_eq!(expired(&mut seen, 3, usize::MAX), []);
        assert_eq!(expired(&mut seen, 3, 0).len(), 4);
    }

    #[test]
    fn other_images_are_dropped_after_a_while() {
        let keep = IMAGE_KEEP_ALIVE.as_millis() as u64;
        let mut seen = SeenImages::default();
        draw_body(&mut seen, 0, &["avatar"]);
        draw_body(&mut seen, 1, &[]);
        assert_eq!(seen.take_expired(keep, 0, |_| false), []);
        assert_eq!(
            seen.take_expired(keep + 1, usize::MAX, |_| false),
            [image("avatar")]
        );
    }
}
