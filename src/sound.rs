//! The mention notification sound.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Whether a mention should play the notification sound: when the app is not
/// focused, or when the mention is in a tab other than the active one (so the
/// message is not on screen). A mention in the active tab of the focused
/// window is already being read and stays silent.
pub fn mention_sound_applies(tab_active: bool, window_active: bool) -> bool {
    !(tab_active && window_active)
}

/// Plays the notification sound when someone mentions us, debounced so a
/// burst of mentions does not stack sounds.
pub fn play_mention_sound(volume: f32) {
    let volume = effective_volume(volume);
    if volume <= 0.0 {
        return;
    }
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    static LAST: std::sync::OnceLock<Mutex<Option<Instant>>> = std::sync::OnceLock::new();
    let last = LAST.get_or_init(|| Mutex::new(None));
    if let Ok(mut last) = last.lock() {
        if last.is_some_and(|t| t.elapsed() < Duration::from_secs(2)) {
            return;
        }
        *last = Some(Instant::now());
    }
    let bytes = crate::config::mention_sound_bytes();

    // The output stream must stay alive, so keep one for the process and queue
    // a player onto its mixer for each play.
    static OUTPUT: Mutex<Option<Output>> = Mutex::new(None);
    let Ok(mut output) = OUTPUT.lock() else {
        return;
    };
    let device = default_device_id();
    if output.as_ref().is_some_and(|o| !o.is_usable(&device)) {
        *output = None;
    }
    if output.is_none() {
        *output = Output::open(device);
    }
    let Some(Output { sink, .. }) = output.as_ref() else {
        return;
    };
    let Ok(decoder) = rodio::Decoder::new(std::io::Cursor::new(bytes)) else {
        return;
    };
    use rodio::Source as _;
    sink.mixer().add(decoder.amplify(volume));
}

/// An open output stream.
struct Output {
    sink: rodio::MixerDeviceSink,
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
        let sink = rodio::DeviceSinkBuilder::from_default_device()
            .map(|b| {
                b.with_error_callback(move |error: rodio::cpal::Error| {
                    if ends_stream(error.kind()) {
                        flag.store(true, Ordering::Relaxed);
                    }
                })
            })
            .and_then(|b| b.open_sink_or_fallback())
            .ok()?;
        Some(Self {
            sink,
            device,
            failed,
        })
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

/// Clamps the mention-sound volume setting to 0..=1 (NaN counts as silent).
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
    use super::{effective_volume, validate_sound_file};

    #[test]
    fn mention_volume_is_clamped() {
        assert_eq!(effective_volume(0.5), 0.5);
        assert_eq!(effective_volume(-1.0), 0.0);
        assert_eq!(effective_volume(2.0), 1.0);
        assert_eq!(effective_volume(f32::NAN), 0.0);
    }

    #[test]
    fn sound_file_validation_accepts_bundled_wav_and_rejects_garbage() {
        let bundled = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("assets")
            .join("pop-up-sound.wav");
        assert_eq!(validate_sound_file(&bundled), Ok(()));

        let garbage =
            std::env::temp_dir().join(format!("purrly-bad-sound-{}.wav", std::process::id()));
        std::fs::write(&garbage, b"not audio at all").unwrap();
        assert!(validate_sound_file(&garbage).is_err());
        let _ = std::fs::remove_file(&garbage);

        let missing = std::env::temp_dir().join("purrly-does-not-exist.wav");
        assert!(validate_sound_file(&missing).is_err());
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
