//! The sounds of notifications.

use std::borrow::Cow;
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::config::{self, SoundEvent};

/// Whether a mention should play the notification sound: when the app is not
/// focused, or when the mention is in a tab other than the active one (so the
/// message is not on screen). A mention in the active tab of the focused
/// window is already being read and stays silent.
pub fn mention_sound_applies(tab_active: bool, window_active: bool) -> bool {
    !(tab_active && window_active)
}

/// A sound that comes with the app.
pub struct Bundled {
    /// Its name in the config file.
    pub key: &'static str,
    pub label: &'static str,
    bytes: &'static [u8],
}

macro_rules! bundled {
    ($($key:literal $label:literal),* $(,)?) => {
        &[$(Bundled {
            key: $key,
            label: $label,
            bytes: include_bytes!(concat!("../assets/sounds/", $key, ".wav")),
        }),*]
    };
}

/// The sounds to choose from.
pub const BUNDLED: &[Bundled] = bundled![
    "pop" "Pop",
    "ba-ding" "Ba-ding",
    "bell" "Bell",
    "boop" "Boop",
    "bubble" "Bubble",
    "chime" "Chime",
    "chord" "Chord",
    "ding-dong" "Ding-dong",
    "double-bubble" "Double bubble",
    "dum" "Dum",
    "ping" "Ping",
];

/// The bundled sound with this key, or the first one if there is none.
pub fn bundled(key: &str) -> &'static Bundled {
    BUNDLED.iter().find(|s| s.key == key).unwrap_or(&BUNDLED[0])
}

/// Plays the sound for `event` if it is turned on, debounced so a burst of
/// them does not stack sounds.
pub fn play_for(event: SoundEvent) {
    static LAST: Mutex<[Option<Instant>; SoundEvent::ALL.len()]> =
        Mutex::new([None; SoundEvent::ALL.len()]);
    let mut settings = (*config::settings()).clone();
    let fields = event.fields();
    if !*(fields.on)(&mut settings) || effective_volume(*(fields.volume)(&mut settings)) <= 0.0 {
        return;
    }
    if let Ok(mut last) = LAST.lock() {
        let last = &mut last[event as usize];
        if last.is_some_and(|t| t.elapsed() < Duration::from_secs(2)) {
            return;
        }
        *last = Some(Instant::now());
    }
    start(event, None, None);
}

/// The number of the last preview. Another one, or [`stop_preview`], ends it.
static PREVIEW: AtomicU64 = AtomicU64::new(0);

/// Plays the sound set for `event`, also when it is turned off, or the bundled
/// sound `key` instead. Ends the preview before it.
pub fn preview(event: SoundEvent, key: Option<&str>) {
    let number = PREVIEW.fetch_add(1, Ordering::Relaxed) + 1;
    start(event, key, Some(number));
}

/// Ends the preview that is playing or about to.
pub fn stop_preview() {
    PREVIEW.fetch_add(1, Ordering::Relaxed);
    // The output is locked while it is being opened.
    smol::unblock(|| {
        if let Ok(mut output) = OUTPUT.lock()
            && let Some(output) = output.as_mut()
        {
            output.end_old_previews();
        }
    })
    .detach();
}

/// Plays the sound of `event`, or the bundled sound `key`, as loud as set for
/// the event. `preview` is its number if it is one.
fn start(event: SoundEvent, key: Option<&str>, preview: Option<u64>) {
    let mut settings = (*config::settings()).clone();
    let fields = event.fields();
    let volume = effective_volume(*(fields.volume)(&mut settings));
    let (file, bundled) = match key {
        Some(key) => (None, bundled(key)),
        None => (
            (fields.file)(&mut settings).take(),
            bundled((fields.name)(&mut settings)),
        ),
    };
    // Reading the file and opening the output may take a while.
    smol::unblock(move || play(sound_bytes(file.as_deref(), bundled), volume, preview)).detach();
}

/// The custom sound `file`, or the bundled one when there is none or it can't
/// be read.
fn sound_bytes(file: Option<&str>, bundled: &Bundled) -> Cow<'static, [u8]> {
    file.and_then(|path| std::fs::read(config::expand_tilde(path.trim())).ok())
        .map_or(Cow::Borrowed(bundled.bytes), Cow::Owned)
}

/// The output stream, open while it is in use: an open one plays silence, which
/// takes power and may keep the computer awake.
static OUTPUT: Mutex<Option<Output>> = Mutex::new(None);

/// How often an open output is checked for being unused.
const IDLE_CHECK_INTERVAL: Duration = Duration::from_secs(5);

fn play(bytes: impl AsRef<[u8]> + Send + Sync + 'static, volume: f32, preview: Option<u64>) {
    let Ok(decoder) = rodio::Decoder::new(std::io::Cursor::new(bytes)) else {
        return;
    };
    let Ok(mut output) = OUTPUT.lock() else {
        return;
    };
    let device = default_device_id();
    if output.as_ref().is_some_and(|o| !o.is_usable(&device)) {
        *output = None;
    }
    if output.is_none() {
        *output = Output::open(device);
        if output.is_some() {
            smol::spawn(close_when_idle()).detach();
        }
    }
    let Some(output) = output.as_mut() else {
        return;
    };
    if let Some(number) = preview {
        output.end_old_previews();
        // Another one may have started while this one was waiting.
        if number != PREVIEW.load(Ordering::Relaxed) {
            return;
        }
    }
    use rodio::Source as _;
    let player = rodio::Player::connect_new(output.sink.mixer());
    player.append(decoder.amplify(volume));
    output.players.push((player, preview));
}

/// Closes the output once nothing has played for a while.
async fn close_when_idle() {
    loop {
        smol::Timer::after(IDLE_CHECK_INTERVAL).await;
        if let ControlFlow::Break(unused) = take_idle_output() {
            smol::unblock(move || drop(unused)).await;
            return;
        }
    }
}

/// Takes the output away when nothing has played since the last check.
fn take_idle_output() -> ControlFlow<Option<Output>> {
    let Ok(mut output) = OUTPUT.lock() else {
        return ControlFlow::Break(None);
    };
    match output.as_mut() {
        // Not right after the last sound: its end may still be on the way to
        // the speakers.
        Some(open) if !open.players.is_empty() => {
            open.players.retain(|(player, _)| !player.empty());
            ControlFlow::Continue(())
        }
        _ => ControlFlow::Break(output.take()),
    }
}

/// An open output stream.
struct Output {
    sink: rodio::MixerDeviceSink,
    /// The sounds playing, and those that ended since the last check, with the
    /// numbers of those that are previews.
    players: Vec<(rodio::Player, Option<u64>)>,
    /// The default device it was opened for.
    device: Option<rodio::cpal::DeviceId>,
    /// The stream stopped working.
    failed: Arc<AtomicBool>,
}

impl Output {
    fn open(device: Option<rodio::cpal::DeviceId>) -> Option<Self> {
        let failed = Arc::new(AtomicBool::new(false));
        let flag = failed.clone();
        // Not `open_default_sink`: it presets a fixed 2048-sample buffer, which
        // CoreAudio rejects (its max is 1024), so it fails on macOS.
        let mut sink = rodio::DeviceSinkBuilder::from_default_device()
            .map(|b| {
                b.with_error_callback(move |error: rodio::cpal::Error| {
                    if ends_stream(error.kind()) {
                        flag.store(true, Ordering::Relaxed);
                    }
                })
            })
            .and_then(|b| b.open_sink_or_fallback())
            .ok()?;
        sink.log_on_drop(false);
        Some(Self {
            sink,
            players: Vec::new(),
            device,
            failed,
        })
    }

    /// Stops the previews before the last one.
    fn end_old_previews(&mut self) {
        let last = PREVIEW.load(Ordering::Relaxed);
        for (player, preview) in &self.players {
            if preview.is_some_and(|number| number != last) {
                player.stop();
            }
        }
    }

    /// Whether it still plays on `device`, the default one now.
    fn is_usable(&self, device: &Option<rodio::cpal::DeviceId>) -> bool {
        !self.failed.load(Ordering::Relaxed) && self.device == *device
    }
}

/// Whether nothing plays any more after an error of this kind.
fn ends_stream(kind: rodio::cpal::ErrorKind) -> bool {
    use rodio::cpal::ErrorKind;
    !matches!(
        kind,
        ErrorKind::DeviceChanged | ErrorKind::RealtimeDenied | ErrorKind::Xrun
    )
}

fn default_device_id() -> Option<rodio::cpal::DeviceId> {
    use rodio::cpal::traits::{DeviceTrait as _, HostTrait as _};
    let device = rodio::cpal::default_host().default_output_device()?;
    device.id().ok()
}

/// Clamps a volume setting to 0..=1 (NaN counts as silent).
pub(crate) fn effective_volume(volume: f32) -> f32 {
    if volume.is_finite() {
        volume.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Checks that `path` decodes as audio, returning an error message otherwise.
pub(crate) fn validate_sound_file(path: &std::path::Path) -> Result<(), String> {
    let bytes = std::fs::read(path).map_err(|e| format!("Could not read file: {e}"))?;
    rodio::Decoder::new(std::io::Cursor::new(bytes))
        .map(|_| ())
        .map_err(|_| "Not a playable audio file (supported: WAV, MP3, FLAC, OGG, M4A)".to_string())
}

#[cfg(test)]
mod tests {
    use super::{BUNDLED, bundled, effective_volume, sound_bytes, validate_sound_file};
    use crate::config::{Settings, SoundEvent};

    #[test]
    fn volume_is_clamped() {
        assert_eq!(effective_volume(0.5), 0.5);
        assert_eq!(effective_volume(-1.0), 0.0);
        assert_eq!(effective_volume(2.0), 1.0);
        assert_eq!(effective_volume(f32::NAN), 0.0);
    }

    #[test]
    fn sound_file_validation_accepts_bundled_wav_and_rejects_garbage() {
        let sounds = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/sounds");
        for sound in BUNDLED {
            let file = sounds.join(format!("{}.wav", sound.key));
            assert_eq!(validate_sound_file(&file), Ok(()));
        }

        let garbage =
            std::env::temp_dir().join(format!("purrly-bad-sound-{}.wav", std::process::id()));
        std::fs::write(&garbage, b"not audio at all").unwrap();
        assert!(validate_sound_file(&garbage).is_err());
        let _ = std::fs::remove_file(&garbage);

        let missing = std::env::temp_dir().join("purrly-does-not-exist.wav");
        assert!(validate_sound_file(&missing).is_err());
    }

    #[test]
    fn default_sounds_are_bundled() {
        for event in SoundEvent::ALL {
            let mut settings = Settings::default();
            let name = (event.fields().name)(&mut settings);
            assert_eq!(bundled(name).key, name);
        }
    }

    #[test]
    fn a_missing_custom_sound_is_replaced_by_the_bundled_one() {
        let bell = bundled("bell");
        assert_eq!(&*sound_bytes(None, bell), bell.bytes);
        assert_eq!(&*sound_bytes(Some("/no/such.wav"), bell), bell.bytes);
        assert_eq!(bundled("gone").key, "pop");
    }

    #[test]
    fn sound_file_validation_accepts_mp3() {
        // One silent MPEG-1 Layer III frame: 44.1 kHz, 128 kbps, stereo
        // (417 bytes: 4-byte header + 413 zero payload bytes).
        let mut mp3 = vec![0xFF, 0xFB, 0x90, 0x00];
        mp3.resize(417, 0);
        let path = std::env::temp_dir().join(format!("purrly-ok-sound-{}.mp3", std::process::id()));
        std::fs::write(&path, &mp3).unwrap();
        assert_eq!(validate_sound_file(&path), Ok(()));
        let _ = std::fs::remove_file(&path);
    }
}
