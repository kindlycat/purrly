//! Disk-cached CDN images (emotes, badges, and anything else rendered from
//! a remote URL): maps image URLs to cached files, downloads them in the
//! background and decodes their pixel dimensions.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::SystemTime;

use anyhow::Result;
use gpui_kit::http_client::{
    AsyncBody, HttpClient, HttpRequestExt as _, RedirectPolicy, Request, http,
};

use crate::bounded::BoundedMap;

/// How long a cached image file is considered fresh before it is refreshed
/// in the background (still served from disk meanwhile).
const IMAGE_CACHE_TTL_SECS: u64 = 7 * 24 * 60 * 60;

/// Whether a cached file's modification time is older than `ttl_secs`.
fn file_is_stale(path: &std::path::Path, ttl_secs: u64) -> bool {
    modified_secs(path)
        .is_none_or(|modified| crate::time::now_secs().saturating_sub(modified) >= ttl_secs)
}

/// When the file was written, in unix seconds.
fn modified_secs(path: &std::path::Path) -> Option<u64> {
    let modified = std::fs::metadata(path).and_then(|m| m.modified()).ok()?;
    let since_epoch = modified.duration_since(SystemTime::UNIX_EPOCH).ok()?;
    Some(since_epoch.as_secs())
}

fn image_cache_dir() -> PathBuf {
    crate::emotes::cache_dir().join("img")
}

/// Where downloaded previews are kept, apart from the emote images.
fn preview_cache_dir() -> PathBuf {
    crate::config::data_dir().join("Purrly").join("cache")
}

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

/// Drops the decoded copies of an image.
fn drop_decoded(resource: gpui_kit::Resource, cx: &mut gpui_kit::App) {
    cx.remove_asset::<PaddedLoader>(&resource);
    cx.remove_asset::<OpeningLoader>(&resource);
    cx.remove_asset::<PreviewLoader>(&resource);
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
    type Output = Result<(std::sync::Arc<gpui_kit::RenderImage>, bool), gpui_kit::ImageCacheError>;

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

/// Decodes and pads an image, but of an animation no more than its first
/// `length`. Also tells whether that is all of the image.
fn load_padded(
    source: gpui_kit::Resource,
    length: std::time::Duration,
    cx: &mut gpui_kit::App,
) -> impl std::future::Future<Output = <OpeningLoader as gpui_kit::Asset>::Output> + Send + 'static
{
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
    use image::AnimationDecoder as _;
    use image::codecs::{gif::GifDecoder, webp::WebPDecoder};
    use std::io::Cursor;

    let file = std::fs::metadata(path).ok()?;
    if !file.is_file() || file.len() > MAX_IMAGE_FILE_BYTES {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    let frames = match image::guess_format(&bytes).ok()? {
        image::ImageFormat::Gif => GifDecoder::new(Cursor::new(&bytes)).ok()?.into_frames(),
        image::ImageFormat::WebP => {
            let mut decoder = WebPDecoder::new(Cursor::new(&bytes)).ok()?;
            if !decoder.has_animation() {
                return None;
            }
            let _ = decoder.set_background_color(image::Rgba([0, 0, 0, 0]));
            decoder.into_frames()
        }
        _ => return None,
    };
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
const PREVIEW_PIXELS: (u32, u32) = (600, 500);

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
        let decoded = <gpui_kit::ImgResourceLoader as gpui_kit::Asset>::load(source, cx);
        async move {
            let result = executor
                .spawn(async move {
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
fn pad_frames(
    image: &std::sync::Arc<gpui_kit::RenderImage>,
) -> std::sync::Arc<gpui_kit::RenderImage> {
    pad_fitted(image, None)
}

/// [`pad_frames`], shrinking every frame to fit `max` pixels first.
fn pad_fitted(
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
        let scale = max.map_or(1.0, |(max_w, max_h)| {
            (max_w as f32 / w as f32).min(max_h as f32 / h as f32)
        });
        let buffer = if scale < 1.0 {
            // The resize averages pixels, so weigh each by its alpha: hidden
            // colours must not reach the visible ones.
            let mut data = bytes.to_vec();
            premultiply(&mut data);
            let full = image::RgbaImage::from_raw(w, h, data)
                .expect("image frame buffer has the declared dimensions");
            let w = ((w as f32 * scale).round() as u32).max(1);
            let h = ((h as f32 * scale).round() as u32).max(1);
            let mut data = image::imageops::thumbnail(&full, w, h).into_raw();
            unpremultiply(&mut data);
            pad_frame(&data, w, h)
        } else {
            pad_frame(bytes, w, h)
        };
        frames.push(image::Frame::from_parts(buffer, 0, 0, image.delay(index)));
    }
    if frames.is_empty() {
        return image.clone();
    }
    std::sync::Arc::new(gpui_kit::RenderImage::new(frames))
}

/// One frame of `w` by `h` BGRA pixels with its border (see [`pad_frames`]).
fn pad_frame(data: &[u8], w: u32, h: u32) -> image::RgbaImage {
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
fn premultiply(data: &mut [u8]) {
    for px in data.as_chunks_mut::<4>().0 {
        let a = px[3] as u32;
        for c in &mut px[..3] {
            *c = ((*c as u32 * a + 127) / 255) as u8;
        }
    }
}

/// Reverses [`premultiply`].
fn unpremultiply(data: &mut [u8]) {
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

/// Images written before this time (unix seconds) are due for a new download.
static RENEW_BEFORE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Downloads every image again when it is next drawn. Until the new one is
/// there the old one is shown, so nothing is lost without a network.
pub fn renew_images() {
    let now = crate::time::now_secs();
    RENEW_BEFORE.store(now, std::sync::atomic::Ordering::Relaxed);
    // The age of a file is only looked at while its URL is not in here.
    if let Ok(mut map) = resolved_images().lock() {
        map.clear();
    }
    // What failed is asked for again.
    if let Ok(mut claimed) = claimed_downloads().lock() {
        claimed.retain(|_, claim| *claim == Claim::Active);
    }
    crate::images::preview::forget_failed();
}

/// Whether the image file at `path` is due for a new download.
fn image_is_stale(path: &std::path::Path) -> bool {
    let renew_before = RENEW_BEFORE.load(std::sync::atomic::Ordering::Relaxed);
    file_is_stale(path, IMAGE_CACHE_TTL_SECS)
        || modified_secs(path).is_none_or(|modified| modified < renew_before)
}

// ── image cache ───────────────────────────────────────────────────────────

/// The disk cache path for an emote/badge image URL, if the URL is from one
/// of the known image CDNs (7TV, BTTV, FFZ or Twitch's own CDN).
pub fn cached_image_path(url: &str) -> Option<PathBuf> {
    // The picture of a live stream changes all the time.
    if url.contains("/previews-ttv/") {
        return None;
    }
    if url.starts_with("https://static-cdn.jtvnw.net/") {
        // Twitch emotes/badges: hash the URL into a flat, safe file name.
        let hash = fnv1a(url);
        return Some(image_cache_dir().join(format!("twitch_{hash:016x}.img")));
    }
    if let Some(rest) = url.strip_prefix("https://cdn2.frankerfacez.com/static/emoji/images/") {
        // Emoji set images (`<style>/<code>.png`): keep the style in the name.
        let flat = rest.replace('/', "_");
        if flat.is_empty() || flat.contains("..") || flat.contains('\\') {
            return None;
        }
        return Some(image_cache_dir().join(format!("emoji_{flat}")));
    }
    let (prefix, rest) = if let Some(rest) = url.strip_prefix("https://cdn.7tv.app/emote/") {
        ("", rest)
    } else if let Some(rest) = url.strip_prefix("https://cdn.betterttv.net/emote/") {
        ("bttv_", rest)
    } else {
        let rest = url.strip_prefix("https://cdn.frankerfacez.com/emote/")?;
        ("ffz_", rest)
    };
    let (id, file) = rest.split_once('/')?;
    // FFZ animated URLs have two path segments: `<id>/animated/<scale>`.
    // Flatten them into one file name (`ffz_<id>_animated_<scale>`); the
    // image format is guessed from the bytes, so no extension is needed.
    let flat = file.replace('/', "_");
    if id.is_empty()
        || flat.is_empty()
        || id.contains("..")
        || file.contains("..")
        || flat.contains('\\')
    {
        return None;
    }
    Some(image_cache_dir().join(format!("{prefix}{id}_{flat}")))
}

/// FNV-1a 64-bit hash, used for cache file names derived from URLs.
pub(super) fn fnv1a(text: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.bytes() {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// The URL to fetch for an emote image. Twitch's animated emotes serve the
/// animated (GIF/WebP) file only under the `default` format; `static` is the
/// still-frame variant. Everything else is returned unchanged.
pub fn animated_url(url: &str) -> std::borrow::Cow<'_, str> {
    // Twitch: `.../emoticons/v2/<id>/<format>/<theme>/<scale>` (e.g.
    // `25/default/dark/2.0`). `default` returns the original upload, which is
    // the animated GIF/WebP for animated emotes; `static` forces a still PNG.
    const PREFIX: &str = "https://static-cdn.jtvnw.net/emoticons/v2/";
    if let Some(rest) = url.strip_prefix(PREFIX)
        && let Some((head, theme, scale)) = split3(rest)
        && let Some((id, format)) = head.rsplit_once('/')
        && format != "default"
    {
        return format!("{PREFIX}{id}/default/{theme}/{scale}").into();
    }
    url.into()
}

/// Splits `<a>/<b>/<c>`, where `<a>` may itself contain `/`.
fn split3(rest: &str) -> Option<(&str, &str, &str)> {
    let (head, c) = rest.rsplit_once('/')?;
    let (a, b) = head.rsplit_once('/')?;
    Some((a, b, c))
}

/// URL -> cached file path for emote images already on disk. Avoids a
/// `PathBuf` allocation and a `stat` syscall per emote per frame.
fn resolved_images() -> &'static std::sync::Mutex<std::collections::HashMap<String, PathBuf>> {
    static RESOLVED: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, PathBuf>>,
    > = std::sync::OnceLock::new();
    RESOLVED.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// File names (with their `bttv_`/`ffz_` prefix, as `cached_image_path`
/// builds them) of every emote image already in the on-disk image cache.
/// Scanned once in the background: a single directory read instead of one
/// `stat` per emote on the UI thread at first paint.
fn cached_image_names() -> &'static std::sync::Mutex<Option<std::collections::HashSet<String>>> {
    static NAMES: std::sync::OnceLock<std::sync::Mutex<Option<std::collections::HashSet<String>>>> =
        std::sync::OnceLock::new();
    NAMES.get_or_init(|| std::sync::Mutex::new(None))
}

/// Scans the emote image cache directory in the background so the first
/// rendered frame does not touch the filesystem per emote.
pub fn warm_image_cache() {
    if cached_image_names()
        .lock()
        .map(|g| g.is_some())
        .unwrap_or(true)
    {
        return;
    }
    std::thread::spawn(|| {
        let dir = image_cache_dir();
        let mut names = std::collections::HashSet::new();
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries.flatten() {
                if let Some(name) = entry.file_name().to_str() {
                    names.insert(name.to_string());
                }
            }
        }
        if let Ok(mut slot) = cached_image_names().lock() {
            *slot = Some(names);
        }
        prune_images();
    });
}

/// How old an emote image gets before it is deleted. An image in use is
/// downloaded again every [`IMAGE_CACHE_TTL_SECS`], so one this old has not
/// been shown for weeks.
const IMAGE_MAX_AGE: std::time::Duration = std::time::Duration::from_secs(30 * 24 * 60 * 60);

/// Deletes the emote images not shown for weeks. Does nothing until the
/// directory was scanned by [`warm_image_cache`].
pub fn prune_images() {
    for path in expired_files(&image_cache_dir(), IMAGE_MAX_AGE) {
        // Locked until the file is gone, so that nobody is told it is there.
        let Ok(mut names) = cached_image_names().lock() else {
            return;
        };
        let Some(names) = names.as_mut() else {
            return;
        };
        let Ok(shown) = resolved_images().lock() else {
            return;
        };
        delete_unless_shown(&path, names, &shown);
    }
}

/// Deletes an image and its entry in `names`, unless it was shown since the
/// start: its path was handed out then.
fn delete_unless_shown(
    path: &std::path::Path,
    names: &mut std::collections::HashSet<String>,
    shown: &std::collections::HashMap<String, PathBuf>,
) {
    if !shown.values().any(|p| p == path)
        && std::fs::remove_file(path).is_ok()
        && let Some(name) = path.file_name().and_then(|n| n.to_str())
    {
        names.remove(name);
    }
}

/// Returns an image source for `url`: the cached file when present. Otherwise
/// a download into the cache is started, and the source draws nothing until the
/// repaint that follows it. An image that is not kept on disk is loaded by GPUI
/// from its URL.
/// Every returned source is recorded as visible so the asset eviction pass
/// keeps images that are on screen and drops the rest.
pub fn image_source(url: &str, cx: &mut gpui_kit::App) -> gpui_kit::ImageSource {
    let source: gpui_kit::ImageSource = {
        if let Some(path) = resolved_images()
            .lock()
            .ok()
            .and_then(|m| m.get(url).cloned())
        {
            path.into()
        } else if let Some(path) = cached_image_path(url) {
            // Use the background-scanned directory listing when it is ready (a
            // single directory read at startup); fall back to a stat per URL before
            // the scan finishes. Look up by name under the lock (no big clone).
            let file_name = path.file_name().and_then(|n| n.to_str());
            let on_disk = match cached_image_names().lock().ok() {
                Some(guard) if guard.is_some() => {
                    guard.as_ref().unwrap().contains(file_name.unwrap_or(""))
                }
                _ => path.exists(),
            };
            if on_disk {
                if let Ok(mut map) = resolved_images().lock() {
                    map.insert(url.to_string(), path.clone());
                }
                // The image cache has a TTL: an expired file is still shown from
                // disk, but refreshed in the background so updated CDN images are
                // picked up. Checked once per URL (the resolved path is cached
                // above), not on every frame.
                if image_is_stale(&path) {
                    spawn_download(url, cx);
                }
                path.into()
            } else if is_unsaved(url) {
                url.to_string().into()
            } else {
                spawn_download(url, cx);
                (|_: &mut gpui_kit::Window, _: &mut gpui_kit::App| None).into()
            }
        } else {
            url.to_string().into()
        }
    };
    if let gpui_kit::ImageSource::Resource(resource) = &source {
        note_visible(resource);
    }
    source
}

/// How many image downloads may run at once. Rendering a long emote list
/// requests every image in one frame; without a cap they would all hit the
/// CDN at the same time. The rest queue behind the permits.
const MAX_CONCURRENT_DOWNLOADS: usize = 15;

fn download_permits() -> &'static tokio::sync::Semaphore {
    static PERMITS: std::sync::OnceLock<tokio::sync::Semaphore> = std::sync::OnceLock::new();
    PERMITS.get_or_init(|| tokio::sync::Semaphore::new(MAX_CONCURRENT_DOWNLOADS))
}

/// Starts one background download for `url` (at most one at a time per
/// session), caching the file on disk and repainting when it lands. Requests
/// wait for one of [`MAX_CONCURRENT_DOWNLOADS`] permits before fetching.
/// A download that failed for a passing reason (e.g. while offline) is retried
/// after a delay.
fn spawn_download(url: &str, cx: &mut gpui_kit::App) {
    let Some(path) = cached_image_path(url) else {
        return;
    };
    if !claim_download(url) {
        return;
    }
    let http = cx.http_client();
    let url_owned = url.to_string();
    cx.spawn(async move |cx| {
        let result = {
            let Ok(_permit) = download_permits().acquire().await else {
                release_download(&url_owned);
                return;
            };
            // Bound the whole transfer: a stalled connection must not hold a
            // permit (and so block the download queue) forever.
            let download = download_to(&http, &url_owned, &path);
            let timeout = cx.background_executor().timer(DOWNLOAD_TIMEOUT);
            futures_lite::future::or(
                async {
                    timeout.await;
                    Err(FetchError::Transient)
                },
                download,
            )
            .await
        };
        match result {
            Ok(Saved::No) => {
                if let Ok(mut claimed) = claimed_downloads().lock() {
                    claimed.insert(url_owned, Claim::Unsaved);
                }
                cx.update(refresh_after_download);
            }
            Ok(saved) => {
                // Record the new file in BOTH lookup tables: the resolved map
                // (`image_source`) and the directory listing (`is_cached`,
                // `cached_image_path` checks). Without the second one a URL
                // that was not cached when it was first requested stays
                // "not cached" for the rest of the session — so a tooltip
                // choosing `choose_preview_url` would keep falling back to the
                // chat image even after the big image landed on disk.
                if let Ok(mut map) = resolved_images().lock() {
                    map.insert(url_owned.clone(), path.clone());
                }
                if let Some(name) = path.file_name().and_then(|n| n.to_str())
                    && let Ok(mut names) = cached_image_names().lock()
                    && let Some(names) = names.as_mut()
                {
                    names.insert(name.to_string());
                }
                release_download(&url_owned);
                // Repaint so the refreshed file is picked up by the image loader.
                cx.update(|cx| {
                    if saved == Saved::Changed {
                        drop_decoded(gpui_kit::Resource::Path(path.into()), cx);
                    }
                    refresh_after_download(cx);
                });
            }
            Err(FetchError::Transient) => {
                // Keep the claim during the delay, or every repaint until then
                // would request the image again. The refresh re-runs
                // `image_source` on the visible cells.
                cx.background_executor().timer(DOWNLOAD_RETRY_DELAY).await;
                release_download(&url_owned);
                cx.update(refresh_after_download);
            }
            // Stays claimed: asking again would fail the same way.
            Err(_) => {
                if let Ok(mut claimed) = claimed_downloads().lock() {
                    claimed.insert(url_owned, Claim::Failed);
                }
            }
        }
    })
    .detach();
}

/// Repaints after an image finishes downloading: the tooltip overlay and the
/// chat body need to see the new file. A whole-window refresh (`cx.refresh_
/// windows()`) would invalidate every view, rebuilding the cached chat body
/// and re-installing its hover listeners on top of the reused ones — while a
/// tooltip is open (e.g. hovering an emote whose big image was just
/// downloaded) that made it close and reopen. Notify the overlay (which draws
/// the tooltip) and, when a chat image lands, the body view.
fn refresh_after_download(cx: &mut gpui_kit::App) {
    crate::ui::emote_tip::notify_overlay_view(cx);
    crate::app::body::notify_body_view(cx);
    crate::app::emote_picker::notify_grid_view(cx);
}

/// Delay before a failed image download is retried (triggered by a window
/// refresh so the visible cells call `image_source` again).
const DOWNLOAD_RETRY_DELAY: std::time::Duration = std::time::Duration::from_secs(10);

/// Upper bound for one image download (connection + body).
const DOWNLOAD_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// Whether `url`'s image is already available locally (in memory or the
/// on-disk image cache), without starting a download. Returns false for URLs
/// that are not CDN-cached (e.g. arbitrary remote images), so callers only
/// use it to decide emote fallbacks.
pub fn is_cached(url: &str) -> bool {
    if resolved_images()
        .lock()
        .ok()
        .is_some_and(|m| m.contains_key(url))
    {
        return true;
    }
    let Some(path) = cached_image_path(url) else {
        return false;
    };
    let file_name = path.file_name().and_then(|n| n.to_str());
    match cached_image_names().lock().ok() {
        Some(guard) if guard.is_some() => guard.as_ref().unwrap().contains(file_name.unwrap_or("")),
        _ => path.exists(),
    }
}

/// The image at `url` when it can be drawn now; `None` while it is not
/// available locally (the download is started) or when there is none.
pub fn ready_source(url: &str, cx: &mut gpui_kit::App) -> Option<gpui_kit::ImageSource> {
    if url.is_empty() {
        return None;
    }
    let source = image_source(url, cx);
    let ready = match &source {
        gpui_kit::ImageSource::Resource(gpui_kit::Resource::Uri(_)) => is_cached(url),
        gpui_kit::ImageSource::Custom(_) => false,
        _ => true,
    };
    ready.then_some(source)
}

/// Why an image is not to be downloaded.
#[derive(Clone, Copy, PartialEq)]
enum Claim {
    /// It is being downloaded, or waits for a retry.
    Active,
    /// It failed for good.
    Failed,
    /// It could not be written to the disk, so it is not kept.
    Unsaved,
}

/// Whether the image at `url` could not be written to the disk.
fn is_unsaved(url: &str) -> bool {
    let claimed = claimed_downloads().lock();
    claimed.is_ok_and(|claimed| claimed.get(url) == Some(&Claim::Unsaved))
}

/// What became of a downloaded image.
#[derive(Clone, Copy, PartialEq)]
enum Saved {
    /// Its file is new, or the same as before.
    Yes,
    /// It took the place of a different one.
    Changed,
    /// The disk is full or read-only.
    No,
}

type ClaimedDownloads = std::sync::Mutex<std::collections::HashMap<String, Claim>>;

fn claimed_downloads() -> &'static ClaimedDownloads {
    static CLAIMED: std::sync::OnceLock<ClaimedDownloads> = std::sync::OnceLock::new();
    CLAIMED.get_or_init(Default::default)
}

/// Claims the download of `url`; false when it is already claimed.
fn claim_download(url: &str) -> bool {
    claimed_downloads().lock().is_ok_and(|mut claimed| {
        let free = !claimed.contains_key(url);
        if free {
            claimed.insert(url.to_string(), Claim::Active);
        }
        free
    })
}

/// Releases the claim on `url`, so a later `image_source` call may download it
/// again.
fn release_download(url: &str) {
    if let Ok(mut set) = claimed_downloads().lock() {
        set.remove(url);
    }
}

async fn download_to(
    http: &Arc<dyn HttpClient>,
    url: &str,
    path: &std::path::Path,
) -> std::result::Result<Saved, FetchError> {
    let req = Request::builder()
        .method(http::Method::GET)
        .uri(url)
        .body(AsyncBody::empty())
        .map_err(|_| FetchError::Permanent)?;
    let resp = http.send(req).await.map_err(|_| FetchError::Transient)?;
    if !resp.status().is_success() {
        return Err(status_error(resp.status()));
    }
    let mut body = resp.into_body();
    use futures_lite::io::AsyncReadExt as _;
    let mut bytes = Vec::new();
    body.read_to_end(&mut bytes)
        .await
        .map_err(|_| FetchError::Transient)?;
    // A proxy or the login page of a network may answer with a page of its own.
    if image::guess_format(&bytes).is_err() {
        return Err(FetchError::Transient);
    }
    let (url, path) = (url.to_string(), path.to_path_buf());
    Ok(smol::unblock(move || {
        remember_image_dims(&url, std::io::Cursor::new(&bytes));
        save_image(&path, &bytes)
    })
    .await)
}

fn save_image(path: &std::path::Path, bytes: &[u8]) -> Saved {
    let changed = std::fs::read(path).is_ok_and(|old| old != bytes);
    match write_whole(path, bytes) {
        Err(_) => Saved::No,
        Ok(()) if changed => Saved::Changed,
        Ok(()) => Saved::Yes,
    }
}

/// Writes a file by renaming it into place, so a reader never sees half of it.
pub fn write_whole(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    static WRITES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let n = WRITES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut partial = path.as_os_str().to_owned();
    partial.push(format!(".part{n}"));
    std::fs::write(&partial, bytes)?;
    std::fs::rename(&partial, path)
}

/// Pixel size of an emote image, keyed by its URL. Filled when an image is
/// downloaded and, for images already on disk, read on first lookup.
/// Twitch's API does not send emote dimensions (third-party sets do), so
/// this is how they get an aspect ratio for display.
fn image_dims_cache() -> &'static ImageDims {
    static DIMS: std::sync::OnceLock<ImageDims> = std::sync::OnceLock::new();
    DIMS.get_or_init(|| std::sync::Mutex::new(BoundedMap::new(20_000)))
}

type ImageDims = std::sync::Mutex<BoundedMap<String, (u32, u32)>>;

/// Reads the dimensions from the header of an encoded image (PNG, GIF, WebP,
/// JPEG).
fn remember_image_dims(url: &str, image: impl std::io::BufRead + std::io::Seek) {
    if let Some((w, h)) = image::ImageReader::new(image)
        .with_guessed_format()
        .ok()
        .and_then(|r| r.into_dimensions().ok())
        && w > 0
        && h > 0
        && let Ok(mut map) = image_dims_cache().lock()
    {
        map.insert(url.to_string(), (w, h));
    }
}

/// The pixel size of the emote image at `url`: from the in-memory cache, or
/// from the header of its file in the on-disk image cache (which also caches the
/// result). `None` while the image has not been downloaded yet.
pub fn image_dims(url: &str) -> Option<(u32, u32)> {
    if let Ok(map) = image_dims_cache().lock()
        && let Some(dims) = map.get(url)
    {
        return Some(*dims);
    }
    if !is_cached(url) {
        return None;
    }
    let file = std::fs::File::open(cached_image_path(url)?).ok()?;
    remember_image_dims(url, std::io::BufReader::new(file));
    image_dims_cache().lock().ok()?.get(url).copied()
}

// ── preview files ─────────────────────────────────────────────────────────

/// How long a preview file is kept; after that it is deleted, and the image is
/// downloaded again when next shown.
const PREVIEW_TTL_SECS: u64 = 24 * 60 * 60;

const PREVIEW_PREFIX: &str = "preview_";

/// Where the image at `url` is kept for previews and the viewer.
pub fn preview_path(url: &str) -> PathBuf {
    preview_cache_dir().join(format!("{PREVIEW_PREFIX}{:016x}.img", fnv1a(url)))
}

fn is_preview(resource: &gpui_kit::Resource) -> bool {
    matches!(resource, gpui_kit::Resource::Path(path)
        if path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with(PREVIEW_PREFIX)))
}

/// Whether the preview file at `path` is due for a new download.
pub fn preview_is_stale(path: &std::path::Path) -> bool {
    file_is_stale(path, PREVIEW_TTL_SECS)
}

/// Why an image download failed.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum FetchError {
    /// Worth another attempt later: a network error, 429 or a server error.
    Transient,
    /// The same request would fail again.
    Permanent,
    /// Over the size limit; holds the size when the server told it.
    TooLarge(Option<u64>),
}

/// Why a request for an address from chat got no response.
pub fn no_response(error: anyhow::Error) -> FetchError {
    use crate::net::http::{BodyTooLarge, NotPublic};
    if let Some(too_large) = error.downcast_ref::<BodyTooLarge>() {
        FetchError::TooLarge(too_large.content_length)
    } else if error.is::<NotPublic>() {
        FetchError::Permanent
    } else {
        FetchError::Transient
    }
}

/// What an HTTP status means for retrying.
pub fn status_error(status: http::StatusCode) -> FetchError {
    if status.is_server_error() || status == http::StatusCode::TOO_MANY_REQUESTS {
        FetchError::Transient
    } else {
        FetchError::Permanent
    }
}

/// Downloads an image of at most `max_bytes` from a public server, following
/// redirects.
pub async fn download_image(
    http: &Arc<dyn HttpClient>,
    url: &str,
    max_bytes: usize,
) -> std::result::Result<Vec<u8>, FetchError> {
    let req = Request::builder()
        .method(http::Method::GET)
        .uri(url)
        .follow_redirects(RedirectPolicy::FollowAll)
        .extension(crate::net::http::MaxBodyBytes(max_bytes))
        .extension(crate::net::http::PublicOnly)
        .body(AsyncBody::empty())
        .map_err(|_| FetchError::Permanent)?;
    let resp = http.send(req).await.map_err(no_response)?;
    if !resp.status().is_success() {
        return Err(status_error(resp.status()));
    }
    let mut body = resp.into_body();
    use futures_lite::io::AsyncReadExt as _;
    let mut bytes = Vec::new();
    body.read_to_end(&mut bytes)
        .await
        .map_err(|_| FetchError::Transient)?;
    Ok(bytes)
}

/// Writes the preview file for `url`.
pub fn store_preview(url: &str, bytes: &[u8]) -> Result<PathBuf> {
    let path = preview_path(url);
    write_whole(&path, bytes)?;
    Ok(path)
}

/// Deletes the preview files older than [`PREVIEW_TTL_SECS`].
pub fn prune_previews() {
    let removed = prune_dir(
        &preview_cache_dir(),
        std::time::Duration::from_secs(PREVIEW_TTL_SECS),
    );
    if !removed.is_empty() {
        crate::images::preview::forget(&removed);
    }
}

/// Deletes the preview files in `dir` older than `max_age`. Returns the
/// deleted paths.
fn prune_dir(dir: &std::path::Path, max_age: std::time::Duration) -> Vec<PathBuf> {
    let is_preview = |path: &PathBuf| {
        path.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with(PREVIEW_PREFIX))
    };
    expired_files(dir, max_age)
        .into_iter()
        .filter(is_preview)
        .filter(|path| std::fs::remove_file(path).is_ok())
        .collect()
}

/// The files in `dir` last written at least `max_age` ago.
pub(super) fn expired_files(dir: &std::path::Path, max_age: std::time::Duration) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|e| {
            e.metadata().is_ok_and(|m| {
                m.is_file()
                    && m.modified()
                        .is_ok_and(|at| at.elapsed().is_ok_and(|age| age >= max_age))
            })
        })
        .map(|e| e.path())
        .collect()
}

/// The image's pixel size as drawn, that is with its EXIF orientation applied.
pub fn image_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    use image::ImageDecoder as _;
    use image::metadata::Orientation as O;

    let mut decoder = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?
        .into_decoder()
        .ok()?;
    let (w, h) = decoder.dimensions();
    Some(match decoder.orientation() {
        Ok(O::Rotate90 | O::Rotate270 | O::Rotate90FlipH | O::Rotate270FlipH) => (h, w),
        _ => (w, h),
    })
}

/// Fetches the image at `url` and calls `loaded` with its raw bytes on the
/// foreground thread (not called when the download fails). Concurrent requests
/// for the same URL share one download. Bytes are not retained after delivery
/// (they are moved into the viewer), so repeated opens re-read the URL rather
/// than pinning every viewed image in memory for the session.
pub fn fetch_image_bytes(
    url: &str,
    cx: &mut gpui_kit::App,
    loaded: impl FnOnce(Vec<u8>, &mut gpui_kit::App) + 'static,
) {
    type LoadedFn = Box<dyn FnOnce(Vec<u8>, &mut gpui_kit::App)>;
    thread_local! {
        /// The callbacks waiting for each URL being downloaded.
        static WAITERS: std::cell::RefCell<std::collections::HashMap<String, Vec<LoadedFn>>> =
            std::cell::RefCell::default();
    }

    let on_disk = resolved_images()
        .lock()
        .ok()
        .and_then(|m| m.get(url).cloned())
        .unwrap_or_else(|| preview_path(url));
    if let Ok(bytes) = std::fs::read(&on_disk) {
        loaded(bytes, cx);
        return;
    }
    let url_owned = url.to_string();
    let waiting = WAITERS.with_borrow_mut(|waiters| {
        let list = waiters.entry(url_owned.clone()).or_default();
        list.push(Box::new(loaded));
        list.len()
    });
    if waiting > 1 {
        return;
    }

    let http = cx.http_client();
    let max_bytes = crate::config::settings().preview_max_bytes();
    cx.spawn(async move |cx| {
        let url_for_fetch = url_owned.clone();
        let fetch = cx.background_executor().spawn(async move {
            let bytes = download_image(&http, &url_for_fetch, max_bytes).await?;
            if image::guess_format(&bytes).is_ok() {
                let _ = store_preview(&url_for_fetch, &bytes);
            }
            Ok::<Vec<u8>, FetchError>(bytes)
        });
        let result = fetch.await;
        let queued = WAITERS.with_borrow_mut(|waiters| waiters.remove(&url_owned));
        if let Ok(bytes) = result {
            let all = queued.unwrap_or_default();
            cx.update(|cx| {
                for f in all {
                    f(bytes.clone(), cx);
                }
            });
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::cached_image_path;

    /// Answers every request with this body.
    struct FakeServer(Vec<u8>);

    impl gpui_kit::http_client::HttpClient for FakeServer {
        fn user_agent(&self) -> Option<&super::http::HeaderValue> {
            None
        }

        fn proxy(&self) -> Option<&gpui_kit::http_client::Url> {
            None
        }

        fn send(
            &self,
            _: super::Request<super::AsyncBody>,
        ) -> futures::future::BoxFuture<
            'static,
            anyhow::Result<gpui_kit::http_client::Response<super::AsyncBody>>,
        > {
            let body = super::AsyncBody::from(self.0.clone());
            Box::pin(async move { Ok(gpui_kit::http_client::Response::new(body)) })
        }
    }

    #[test]
    fn only_images_are_saved() {
        use super::{FetchError, Saved, download_to};
        let dir = std::env::temp_dir().join(format!("purrly-not-image-{}", std::process::id()));
        let path = dir.join("emote.img");
        let get = |body: &[u8]| {
            let http: std::sync::Arc<dyn super::HttpClient> =
                std::sync::Arc::new(FakeServer(body.to_vec()));
            smol::block_on(download_to(&http, "https://example.com/not-image", &path))
        };

        let page = get(b"<html>Sign in to the network</html>");
        assert!(matches!(page, Err(FetchError::Transient)));
        assert!(!path.exists());

        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(2, 2)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        assert!(matches!(get(png.get_ref()), Ok(Saved::Yes)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn released_download_can_be_claimed_again() {
        let url = "https://example.com/claim-test";
        assert!(super::claim_download(url));
        assert!(!super::claim_download(url));
        super::release_download(url);
        assert!(super::claim_download(url));
        super::release_download(url);
    }

    #[test]
    fn a_renewed_image_is_stale_until_it_is_written_again() {
        use super::Saved;
        let dir = std::env::temp_dir().join(format!("purrly-renew-{}", std::process::id()));
        let path = dir.join("emote.img");
        assert!(super::save_image(&path, b"old") == Saved::Yes);
        let hour_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        let file = std::fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(hour_ago).unwrap();
        drop(file);

        assert!(!super::image_is_stale(&path));
        super::renew_images();
        assert!(super::image_is_stale(&path));
        // Still there to be shown.
        assert_eq!(std::fs::read(&path).unwrap(), b"old");
        assert!(super::save_image(&path, b"new") == Saved::Changed);
        assert!(!super::image_is_stale(&path));
        assert!(super::save_image(&path, b"new") == Saved::Yes);

        // A folder in the place of the file.
        assert!(super::save_image(&dir, b"new") == Saved::No);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_size_of_an_image_is_in_its_header() {
        let url = "https://example.com/dims-test";
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::new(30, 20)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let header = &png.into_inner()[..64];
        super::remember_image_dims(url, std::io::Cursor::new(header));
        assert_eq!(super::image_dims(url), Some((30, 20)));
        assert_eq!(super::image_dims("https://example.com/other"), None);
    }

    #[test]
    fn caches_ffz_animated_urls() {
        let path = cached_image_path("https://cdn.frankerfacez.com/emote/769460/animated/2")
            .expect("animated FFZ emote must be cacheable");
        assert_eq!(
            path.file_name().and_then(|n| n.to_str()),
            Some("ffz_769460_animated_2")
        );
        assert!(
            cached_image_path("https://cdn.frankerfacez.com/emote/769022/2")
                .is_some_and(|p| p.file_name().and_then(|n| n.to_str()) == Some("ffz_769022_2"))
        );
        assert!(cached_image_path("https://cdn.frankerfacez.com/emote/../2").is_none());
    }

    #[test]
    fn twitch_animated_url_uses_default_format() {
        assert_eq!(
            super::animated_url("https://static-cdn.jtvnw.net/emoticons/v2/25/static/dark/2.0"),
            "https://static-cdn.jtvnw.net/emoticons/v2/25/default/dark/2.0"
        );
        assert_eq!(
            super::animated_url("https://static-cdn.jtvnw.net/emoticons/v2/25/default/dark/2.0"),
            "https://static-cdn.jtvnw.net/emoticons/v2/25/default/dark/2.0"
        );
        let ffz = "https://cdn.frankerfacez.com/emote/1/2";
        assert_eq!(super::animated_url(ffz), ffz);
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
}

#[cfg(test)]
mod preview_tests {
    use super::{FetchError, PREVIEW_PIXELS, image_dimensions, pad_fitted, prune_dir};
    use gpui_kit::http_client::http::StatusCode;

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("purrly-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn stream_pictures_are_not_kept() {
        let cached = |path: &str| {
            super::cached_image_path(&format!("https://static-cdn.jtvnw.net/{path}")).is_some()
        };
        assert!(!cached("previews-ttv/live_user_bob-440x248.jpg"));
        assert!(cached("badges/v1/abc/3"));
    }

    #[test]
    fn retries_only_rate_limits_and_server_errors() {
        use super::status_error;
        assert_eq!(status_error(StatusCode::NOT_FOUND), FetchError::Permanent);
        assert_eq!(status_error(StatusCode::FORBIDDEN), FetchError::Permanent);
        assert_eq!(
            status_error(StatusCode::TOO_MANY_REQUESTS),
            FetchError::Transient
        );
        assert_eq!(status_error(StatusCode::BAD_GATEWAY), FetchError::Transient);
    }

    #[test]
    fn prunes_expired_preview_files_only() {
        let dir = temp_dir("prune");
        let start = std::time::SystemTime::now();
        for (age, name) in ["preview_new", "preview_mid", "preview_old", "emote"]
            .iter()
            .enumerate()
        {
            let file = std::fs::File::create(dir.join(name)).unwrap();
            file.set_modified(start - std::time::Duration::from_secs(age as u64 * 60))
                .unwrap();
        }
        assert_eq!(
            prune_dir(&dir, std::time::Duration::from_secs(90)),
            vec![dir.join("preview_old")]
        );
        assert!(dir.join("preview_new").exists() && dir.join("preview_mid").exists());
        assert!(dir.join("emote").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn deletes_old_images_unless_shown() {
        let dir = temp_dir("old_images");
        let day = std::time::Duration::from_secs(24 * 60 * 60);
        for (name, days) in [("new", 29), ("old", 31), ("shown", 31)] {
            let file = std::fs::File::create(dir.join(name)).unwrap();
            file.set_modified(std::time::SystemTime::now() - day * days)
                .unwrap();
        }
        let mut names = ["new", "old", "shown"].map(String::from).into();
        let shown = [("url".to_string(), dir.join("shown"))].into();
        for path in super::expired_files(&dir, super::IMAGE_MAX_AGE) {
            super::delete_unless_shown(&path, &mut names, &shown);
        }
        assert_eq!(names, ["new", "shown"].map(String::from).into());
        assert!(!dir.join("old").exists());
        assert!(dir.join("new").exists() && dir.join("shown").exists());
        std::fs::remove_dir_all(dir).unwrap();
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

    #[test]
    fn dimensions_follow_exif_orientation() {
        let mut jpeg = Vec::new();
        image::RgbImage::new(4, 2)
            .write_to(
                &mut std::io::Cursor::new(&mut jpeg),
                image::ImageFormat::Jpeg,
            )
            .unwrap();
        assert_eq!(image_dimensions(&jpeg), Some((4, 2)));
        // An APP1 segment with one Exif entry: Orientation = 6 (rotate 90).
        let exif = [
            &b"\xff\xe1\x00\x22Exif\0\0"[..],
            b"II*\0\x08\0\0\0\x01\0",
            b"\x12\x01\x03\0\x01\0\0\0\x06\0\0\0",
            b"\0\0\0\0",
        ]
        .concat();
        jpeg.splice(2..2, exif);
        assert_eq!(image_dimensions(&jpeg), Some((2, 4)));
    }
}

#[cfg(test)]
mod padding_tests {
    use super::{pad_fitted, pad_frames};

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
}

#[cfg(test)]
mod decoding_tests {
    use super::{decode_animation, decode_first, pad_frame};
    use image::{Delay, Frame, RgbaImage};
    use std::time::Duration;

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
