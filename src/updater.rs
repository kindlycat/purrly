//! In-app updater: checks GitHub Releases for a newer Purrly and installs it.
//!
//! Supported:
//! - macOS: downloads the `.dmg` (asset `Purrly-v<ver>-macos-arm64.dmg`),
//!   verifies its `.sha256`, replaces the `.app` bundle and relaunches.
//! - Windows: downloads the NSIS installer (`Purrly-v<ver>-windows-x64.exe`),
//!   verifies its `.sha256`, runs it silently (`/S`) and quits so it can
//!   replace the executable.
//!
//! The download and replace run on a plain thread (no GPUI executor): the
//! install step spawns a detached helper script that waits for this process
//! to exit before swapping files.

use std::path::Path;
use std::time::Duration;

use serde::Deserialize;
use sha2::{Digest as _, Sha256};

use crate::net::http::{client, runtime};

const RELEASES_URL: &str = "https://api.github.com/repos/kindlycat/purrly/releases";
const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Result of an update check / install, shown in the About panel.
#[derive(Clone, Debug)]
pub enum UpdateState {
    Idle,
    Checking,
    UpToDate,
    Available(Release),
    Downloading(Release, f32),
    /// Installer is staged / running; the app will quit. `restart` is true on
    /// macOS (the helper relaunches the new bundle).
    Installed {
        version: String,
        restart: bool,
    },
    Error(String),
}

#[derive(Clone, Debug)]
pub struct Release {
    pub version: String,
    /// Direct download URL of the installer asset for this platform.
    pub asset_url: String,
    /// URL of the sibling `.sha256` file.
    pub checksum_url: String,
    /// GitHub release page (for the "Release Notes" button).
    pub html_url: String,
}

#[derive(Deserialize)]
struct GhRelease {
    tag_name: String,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    draft: bool,
    html_url: String,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
}

/// How long the download of an update may stand still. The whole of it may take
/// as long as the connection needs.
const STALL_TIMEOUT: Duration = Duration::from_secs(30);

/// Waits for the next part of a download.
async fn next_part<T>(part: impl Future<Output = reqwest::Result<T>>) -> Result<T, String> {
    match tokio::time::timeout(STALL_TIMEOUT, part).await {
        Ok(result) => result.map_err(|e| format!("download failed: {e}")),
        Err(_) => Err("download failed: the server stopped answering".into()),
    }
}

/// A GET with a limit on the whole transfer, for small files.
fn get(url: &str) -> reqwest::RequestBuilder {
    client().get(url).timeout(Duration::from_secs(120))
}

/// Seconds between automatic update checks.
pub const CHECK_INTERVAL_SECS: u64 = 60 * 60;

/// Whether an automatic check is due: true when there has been no previous
/// check or the last one is at least [`CHECK_INTERVAL_SECS`] ago. `now` and
/// `last` are unix seconds; a clock that went backwards counts as due.
pub fn check_due(now: u64, last: Option<u64>) -> bool {
    match last {
        None => true,
        Some(last) => now.saturating_sub(last) >= CHECK_INTERVAL_SECS || last > now,
    }
}

/// Records the current time as the last automatic check in the config file.
pub fn record_check() {
    let _ = record_check_at(&crate::config::config_path());
}

/// [`record_check`] against an explicit config path (used by tests).
fn record_check_at(path: &Path) -> std::io::Result<()> {
    crate::config::Config::update_file(path, |config| {
        config.last_update_check = Some(crate::time::now_secs());
    })
}

/// The release asset label for this build (matches the release workflow).
fn platform_label() -> &'static str {
    if cfg!(target_os = "macos") {
        "macos-arm64"
    } else if cfg!(target_os = "windows") {
        "windows-x64"
    } else {
        // TODO(linux): support AppImage self-replace (overwrite `$APPIMAGE`)
        // and tell `.deb`/`.tar.gz` users to download the new package.
        "linux-x64"
    }
}

/// Platform asset extension for the installer.
fn asset_ext() -> &'static str {
    if cfg!(target_os = "macos") {
        "dmg"
    } else if cfg!(target_os = "windows") {
        "exe"
    } else {
        "AppImage"
    }
}

fn split_version(v: &str) -> (Vec<u64>, Option<String>) {
    let v = v.trim().trim_start_matches('v');
    let (nums, pre) = match v.split_once('-') {
        Some((n, p)) => (n, Some(p.to_string())),
        None => (v, None),
    };
    let nums = nums
        .split('.')
        .map(|p| p.parse::<u64>().unwrap_or(0))
        .collect();
    (nums, pre)
}

/// Normalizes a version string for comparison: strips whitespace and a
/// leading `v`/`V` (so `"v0.1.0-beta.2"` and `"0.1.0-beta.2"` match).
fn normalize_version(v: &str) -> &str {
    let v = v.trim();
    v.strip_prefix(['v', 'V']).unwrap_or(v)
}

/// One dot-separated part of a prerelease suffix. Numbers are compared as
/// numbers and come before words, as in semver.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum PrereleasePart {
    Number(u64),
    Word(String),
}

/// Sort key: `(numeric parts, is_stable, prerelease)`, so 0.1.0-beta.9 <
/// 0.1.0-beta.10 < 0.1.0 < 0.2.0.
fn version_key(v: &str) -> (Vec<u64>, bool, Vec<PrereleasePart>) {
    let (nums, pre) = split_version(v);
    let stable = pre.is_none();
    let pre = pre.map_or_else(Vec::new, |pre| {
        pre.split('.')
            .map(|part| match part.parse() {
                Ok(n) => PrereleasePart::Number(n),
                Err(_) => PrereleasePart::Word(part.to_string()),
            })
            .collect()
    });
    (nums, stable, pre)
}

/// Compares two dotted numeric versions (`0.1.0-beta.3` etc.). Prerelease
/// suffixes are compared only when the numeric parts are equal.
fn is_newer(candidate: &str, current: &str) -> bool {
    version_key(candidate) > version_key(current)
}

/// Fetches the newest published release that is newer than this build.
/// Prerelease builds are only considered when `include_beta` is true.
pub fn check(include_beta: bool) -> Result<Option<Release>, String> {
    check_excluding(include_beta, None)
}

/// Like [`check`], but also skips the version the user asked to ignore (for
/// the startup notification). Only the exact ignored version is skipped, so a
/// newer release is still reported.
pub fn check_excluding(
    include_beta: bool,
    ignored: Option<&str>,
) -> Result<Option<Release>, String> {
    let label = platform_label();
    let ext = asset_ext();
    runtime().block_on(async {
        // `releases` includes prereleases, unlike `/releases/latest`.
        let resp = get(RELEASES_URL)
            .header("Accept", "application/vnd.github+json")
            .send()
            .await
            .map_err(|e| format!("check failed: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("GitHub returned HTTP {}", resp.status()));
        }
        let text = resp
            .text()
            .await
            .map_err(|e| format!("read releases: {e}"))?;
        let releases: Vec<GhRelease> =
            serde_json::from_str(&text).map_err(|e| format!("bad release list: {e}"))?;
        let mut newer: Vec<GhRelease> = releases
            .into_iter()
            .filter(|r| !r.draft)
            .filter(|r| include_beta || !r.prerelease)
            .filter(|r| is_newer(&r.tag_name, CURRENT_VERSION))
            .collect();
        newer.sort_by_cached_key(|r| std::cmp::Reverse(version_key(&r.tag_name)));
        let Some(release) = newer.into_iter().next() else {
            return Ok(None);
        };
        let version = release.tag_name.trim_start_matches('v').to_string();
        // Only the version the user asked to ignore is skipped; a newer
        // release is still reported.
        let is_ignored =
            ignored.is_some_and(|ig| version.eq_ignore_ascii_case(normalize_version(ig)));
        if is_ignored {
            return Ok(None);
        }
        let prefix = format!("Purrly-v{version}-{label}.{ext}");
        let Some(asset) = release
            .assets
            .iter()
            .find(|a| a.name == prefix)
            .or_else(|| {
                release
                    .assets
                    .iter()
                    .find(|a| a.name.starts_with(&format!("Purrly-v{version}-{label}.")))
            })
        else {
            // Some releases (e.g. manual dispatch) have no matching
            // platform asset; treat as no update available.
            return Ok(None);
        };
        let checksum_url = format!("{}.sha256", asset.browser_download_url);
        let _ = (&asset.name, &release.tag_name);
        Ok(Some(Release {
            version,
            asset_url: asset.browser_download_url.clone(),
            checksum_url,
            html_url: release.html_url,
        }))
    })
}

/// Whole percents of a download that are done; 0 while its size is unknown.
fn percent_done(written: u64, total: Option<u64>) -> u64 {
    match total {
        Some(total) if total > 0 => (written * 100 / total).min(100),
        _ => 0,
    }
}

/// Installs `release` in the background and reports each step, the last one
/// being [`UpdateState::Installed`] (the app must quit then) or
/// [`UpdateState::Error`].
pub fn start_install(release: Release) -> async_channel::Receiver<UpdateState> {
    let (tx, rx) = async_channel::unbounded();
    // On a plain thread, so that the UI stays responsive.
    std::thread::spawn(move || {
        let progress_tx = tx.clone();
        let progress_release = release.clone();
        let result = install(&release, move |done| {
            let state = UpdateState::Downloading(progress_release.clone(), done);
            let _ = progress_tx.try_send(state);
        });
        let last = match result {
            Ok(restart) => UpdateState::Installed {
                version: release.version,
                restart,
            },
            Err(e) => UpdateState::Error(e),
        };
        let _ = tx.send_blocking(last);
    });
    rx
}

/// What happens to the app once an update is installed.
pub fn after_install_note(restart: bool) -> &'static str {
    if restart {
        "Purrly will relaunch automatically"
    } else {
        "Purrly will close to finish the update"
    }
}

/// Downloads the installer, verifies and installs. `progress` is called with
/// 0..=1 while downloading. Returns `Ok(restart)` where `restart` tells the
/// caller whether the helper relaunches the app (macOS).
fn install(release: &Release, progress: impl Fn(f32) + Send + 'static) -> Result<bool, String> {
    let label = platform_label();
    let ext = asset_ext();
    let tmp = std::env::temp_dir().join(format!("purrly-update-{}", release.version));
    let _ = std::fs::create_dir_all(&tmp);
    let installer = tmp.join(format!("Purrly-v{}-{label}.{ext}", release.version));
    let mut file = std::fs::File::create(&installer).map_err(|e| format!("create: {e}"))?;
    runtime().block_on(async {
        let mut resp = next_part(client().get(&release.asset_url).send()).await?;
        if !resp.status().is_success() {
            return Err(format!("download HTTP {}", resp.status()));
        }
        let total = resp.content_length();
        let mut written: u64 = 0;
        let mut reported = 0;
        while let Some(chunk) = next_part(resp.chunk()).await? {
            std::io::Write::write_all(&mut file, &chunk).map_err(|e| format!("write: {e}"))?;
            written += chunk.len() as u64;
            let percent = percent_done(written, total);
            if percent > reported {
                reported = percent;
                progress(percent as f32 / 100.0);
            }
        }
        Ok::<_, String>(())
    })?;
    drop(file);
    runtime().block_on(verify_checksum(&installer, &release.checksum_url))?;

    if cfg!(target_os = "macos") {
        install_macos(&installer, &release.version)?;
        Ok(true)
    } else if cfg!(target_os = "windows") {
        install_windows(&installer)?;
        Ok(false)
    } else {
        // TODO(linux): implement AppImage self-replace / deb prompt.
        Err("Automatic updates are not supported on Linux yet".into())
    }
}

async fn verify_checksum(file: &Path, checksum_url: &str) -> Result<(), String> {
    let expected = get(checksum_url)
        .send()
        .await
        .map_err(|e| format!("checksum download failed: {e}"))?
        .text()
        .await
        .map_err(|e| format!("checksum read: {e}"))?;
    let expected = expected
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    if expected.len() != 64 {
        return Err("release is missing a valid .sha256 checksum".into());
    }
    let bytes = std::fs::read(file).map_err(|e| format!("read installer: {e}"))?;
    let actual: String = Sha256::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if actual != expected {
        return Err("checksum mismatch: download may be corrupted".into());
    }
    Ok(())
}

/// Stages the update and returns immediately. The caller must exit the app.
fn install_windows(installer: &Path) -> Result<(), String> {
    // Run the NSIS installer silently (`/S`) and ask it to relaunch the app
    // once installed (`/R`); it kills the running executable itself before
    // replacing it, so we quit afterwards. `currentUser` install mode needs
    // no elevation.
    std::process::Command::new(installer)
        .args(["/S", "/R"])
        .spawn()
        .map_err(|e| format!("launch installer: {e}"))?;
    Ok(())
}

/// macOS: mount the DMG with `hdiutil`, copy the `.app` over the current
/// bundle once we exit, and relaunch. A small shell helper is spawned so the
/// swap happens after our process is gone.
fn install_macos(dmg: &Path, version: &str) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
    // /Applications/Purrly.app/Contents/MacOS/purrly -> /Applications/Purrly.app
    let app = exe
        .parent() // MacOS
        .and_then(|p| p.parent()) // Contents
        .and_then(|p| p.parent()) // Purrly.app
        .filter(|p| p.extension().is_some_and(|e| e == "app"))
        .ok_or_else(|| "not running from a .app bundle".to_string())?
        .to_path_buf();
    let mount = std::env::temp_dir().join(format!("purrly-mount-{version}"));
    let _ = std::fs::remove_dir_all(&mount);
    let status = std::process::Command::new("hdiutil")
        .args(["attach", "-nobrowse", "-readonly", "-mountpoint"])
        .arg(&mount)
        .arg(dmg)
        .status()
        .map_err(|e| format!("hdiutil attach: {e}"))?;
    if !status.success() {
        return Err("could not mount the update DMG".into());
    }
    // Find the .app inside the mount.
    let new_app = std::fs::read_dir(&mount)
        .map_err(|e| format!("list dmg: {e}"))?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|e| e == "app"))
        .ok_or_else(|| "no .app found in update DMG".to_string())?;
    let pid = std::process::id();
    let script = format!(
        r#"#!/bin/sh
# Wait for the old Purrly process to exit.
while kill -0 {pid} 2>/dev/null; do sleep 0.2; done
rm -rf "{app}.old"
mv "{app}" "{app}.old" || exit 1
cp -R "{new_app}" "{app}" || {{ mv "{app}.old" "{app}"; exit 1; }}
rm -rf "{app}.old"
hdiutil detach "{mount}" -quiet || true
open -n "{app}"
"#,
        pid = pid,
        app = app.display(),
        new_app = new_app.display(),
        mount = mount.display(),
    );
    let script_path = std::env::temp_dir().join(format!("purrly-update-{version}.sh"));
    std::fs::write(&script_path, script).map_err(|e| format!("write helper: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o755))
            .map_err(|e| format!("chmod helper: {e}"))?;
    }
    std::process::Command::new("/bin/sh")
        .arg(&script_path)
        .spawn()
        .map_err(|e| format!("spawn helper: {e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ignored_version_matches_with_or_without_v() {
        assert_eq!(normalize_version("v0.2.0"), "0.2.0");
        assert_eq!(normalize_version(" 0.1.0-beta.2 "), "0.1.0-beta.2");
        let ignored = Some("v0.2.0");
        let is_ignored = |version: &str| {
            ignored.is_some_and(|ig| version.eq_ignore_ascii_case(normalize_version(ig)))
        };
        assert!(is_ignored("0.2.0"));
        assert!(!is_ignored("0.2.1"));
        assert!(!is_ignored("0.3.0"));
    }

    #[test]
    fn download_progress_is_in_whole_percents() {
        assert_eq!(percent_done(0, Some(200)), 0);
        assert_eq!(percent_done(99, Some(200)), 49);
        assert_eq!(percent_done(200, Some(200)), 100);
        // More than announced, and an unknown or empty size.
        assert_eq!(percent_done(300, Some(200)), 100);
        assert_eq!(percent_done(300, None), 0);
        assert_eq!(percent_done(300, Some(0)), 0);
    }

    #[test]
    fn record_check_persists_and_throttles() {
        let path =
            std::env::temp_dir().join(format!("purrly-debounce-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&path);
        record_check_at(&path).unwrap();
        let config: crate::config::Config =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let stored = config.last_update_check;
        assert!(stored.is_some());
        let now = crate::time::now_secs();
        assert!(!check_due(now, stored));
        assert!(check_due(now + CHECK_INTERVAL_SECS, stored));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn check_is_throttled_to_an_hour() {
        let now = 1_000_000;
        assert!(check_due(now, None));
        assert!(!check_due(now, Some(now)));
        assert!(!check_due(now, Some(now - 3599)));
        assert!(check_due(now, Some(now - 3600)));
        assert!(check_due(now, Some(now + 100)));
    }

    #[test]
    fn version_ordering() {
        assert!(is_newer("v0.2.0", "0.1.0-beta.3"));
        assert!(is_newer("v0.1.0", "0.1.0-beta.3"));
        assert!(is_newer("0.1.0-beta.4", "0.1.0-beta.3"));
        assert!(!is_newer("0.1.0-beta.3", "0.1.0-beta.3"));
        assert!(!is_newer("0.1.0-beta.2", "0.1.0-beta.3"));
        assert!(!is_newer("0.1.0", "0.1.0"));
        assert!(!is_newer("0.0.9", "0.1.0"));
        assert!(is_newer("1.0.0", "0.9.9"));
        assert!(is_newer("0.1.0-beta.10", "0.1.0-beta.9"));
        assert!(!is_newer("0.1.0-beta.9", "0.1.0-beta.10"));
        assert!(is_newer("0.1.0-rc.1", "0.1.0-beta.10"));
        assert!(is_newer("0.1.0", "0.1.0-beta.10"));
    }
}
