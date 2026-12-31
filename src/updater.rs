//! In-app updater: looks for a newer Purrly and installs it. The releases are
//! GitHub's, listed in a file of the project's page (`.github/workflows/pages.yml`), so
//! that checking does not count against the limits of GitHub's API.
//!
//! Supported:
//! - macOS: downloads the `.dmg` (asset `Purrly-v<ver>-macos-arm64.dmg`),
//!   verifies its `.sha256`, replaces the `.app` bundle and relaunches.
//! - Windows: downloads the NSIS installer (`Purrly-v<ver>-windows-x64.exe`),
//!   verifies its `.sha256`, runs it silently (`/S`) and quits so it can
//!   replace the executable.
//!
//! The download runs on a plain thread (no GPUI executor). On macOS the new
//! bundle is copied beside the installed one while the app still runs, so that
//! a failure can be shown; a detached helper then waits for this process to
//! exit and swaps the two.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;
use sha2::{Digest as _, Sha256};

use crate::net::http::{client, runtime};

const RELEASES_URL: &str = "https://kindlycat.github.io/purrly/releases.json";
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

/// What `releases.json` holds.
#[derive(Deserialize)]
struct Releases {
    stable: Option<GhRelease>,
    /// The newest one with prereleases counted, so it may be a stable one.
    beta: Option<GhRelease>,
}

#[derive(Deserialize)]
struct GhRelease {
    tag_name: String,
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
    runtime().block_on(async {
        let resp = get(RELEASES_URL)
            .send()
            .await
            .map_err(|e| format!("check failed: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("the list of releases: HTTP {}", resp.status()));
        }
        let text = resp
            .text()
            .await
            .map_err(|e| format!("read releases: {e}"))?;
        let releases: Releases =
            serde_json::from_str(&text).map_err(|e| format!("bad release list: {e}"))?;
        Ok(pick(releases, include_beta, ignored))
    })
}

/// The release to offer, if any.
fn pick(releases: Releases, include_beta: bool, ignored: Option<&str>) -> Option<Release> {
    let release = if include_beta {
        releases.beta
    } else {
        releases.stable
    };
    let release = release.filter(|r| is_newer(&r.tag_name, CURRENT_VERSION))?;
    let version = release.tag_name.trim_start_matches('v').to_string();
    // Only the version the user asked to ignore is skipped; a newer release is
    // still reported.
    if ignored.is_some_and(|ig| version.eq_ignore_ascii_case(normalize_version(ig))) {
        return None;
    }
    let label = platform_label();
    let ext = asset_ext();
    let name = format!("Purrly-v{version}-{label}.{ext}");
    // Some releases (e.g. manual dispatch) have no matching platform asset;
    // treat as no update available.
    let asset = release.assets.iter().find(|a| a.name == name).or_else(|| {
        release
            .assets
            .iter()
            .find(|a| a.name.starts_with(&format!("Purrly-v{version}-{label}.")))
    })?;
    Some(Release {
        version,
        asset_url: asset.browser_download_url.clone(),
        checksum_url: format!("{}.sha256", asset.browser_download_url),
        html_url: release.html_url,
    })
}

/// Whole percents of a download that are done; 0 while its size is unknown.
fn percent_done(written: u64, total: Option<u64>) -> u64 {
    match total {
        Some(total) if total > 0 => (written * 100 / total).min(100),
        _ => 0,
    }
}

/// The install going on now, if any: its latest state and who follows it.
struct Install {
    last: UpdateState,
    followers: Vec<async_channel::Sender<UpdateState>>,
}

impl Install {
    /// Reports the latest state and every later one.
    fn follow(&mut self) -> async_channel::Receiver<UpdateState> {
        let (tx, rx) = async_channel::unbounded();
        let _ = tx.try_send(self.last.clone());
        self.followers.push(tx);
        rx
    }

    fn report(&mut self, state: UpdateState) {
        for follower in &self.followers {
            let _ = follower.try_send(state.clone());
        }
        self.last = state;
    }
}

fn running_install() -> std::sync::MutexGuard<'static, Option<Install>> {
    static RUNNING: std::sync::Mutex<Option<Install>> = std::sync::Mutex::new(None);
    RUNNING.lock().unwrap_or_else(|e| e.into_inner())
}

/// Installs `release` in the background and reports each step, the last one
/// being [`UpdateState::Installed`] (the app must quit then) or
/// [`UpdateState::Error`]. While an install is going on, another one is not
/// started: the caller gets the steps of the first.
pub fn start_install(release: Release) -> async_channel::Receiver<UpdateState> {
    let mut running = running_install();
    if let Some(install) = running.as_mut() {
        return install.follow();
    }
    let steps = running
        .insert(Install {
            last: UpdateState::Downloading(release.clone(), 0.0),
            followers: Vec::new(),
        })
        .follow();
    drop(running);
    // On a plain thread, so that the UI stays responsive.
    std::thread::spawn(move || {
        let progress_release = release.clone();
        let result = install(&release, move |done| {
            if let Some(install) = running_install().as_mut() {
                install.report(UpdateState::Downloading(progress_release.clone(), done));
            }
        });
        let mut running = running_install();
        let Some(install) = running.as_mut() else {
            return;
        };
        match result {
            // Stays the running one: the app quits now.
            Ok(restart) => install.report(UpdateState::Installed {
                version: release.version,
                restart,
            }),
            Err(e) => {
                install.report(UpdateState::Error(e));
                // It can be tried again.
                *running = None;
            }
        }
    });
    steps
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
    let tmp = std::env::temp_dir().join(format!("{DOWNLOAD_PREFIX}{}", release.version));
    let _ = std::fs::create_dir_all(&tmp);
    let result = install_from(&tmp, release, progress);
    // On Windows the installer is still running from there then: a later start
    // deletes it.
    if result.is_err() || cfg!(target_os = "macos") {
        let _ = std::fs::remove_dir_all(&tmp);
    }
    result
}

/// How the folders with a downloaded installer are called.
const DOWNLOAD_PREFIX: &str = "purrly-update-";

/// Deletes the installers downloaded for earlier updates.
pub fn delete_old_downloads() {
    let max_age = std::time::Duration::from_secs(60 * 60);
    delete_downloads_in(&std::env::temp_dir(), max_age);
}

/// Deletes the download folders in `dir` last changed at least `max_age` ago:
/// a newer one may be in use.
fn delete_downloads_in(dir: &Path, max_age: std::time::Duration) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let ours = entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.starts_with(DOWNLOAD_PREFIX));
        // Of the entry itself: a link is not followed.
        let old = entry.metadata().is_ok_and(|m| {
            m.is_dir()
                && m.modified()
                    .is_ok_and(|at| at.elapsed().is_ok_and(|age| age >= max_age))
        });
        if ours && old {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// [`install`] with the installer downloaded into `dir`.
fn install_from(
    dir: &Path,
    release: &Release,
    progress: impl Fn(f32) + Send + 'static,
) -> Result<bool, String> {
    let label = platform_label();
    let ext = asset_ext();
    let installer = dir.join(format!("Purrly-v{}-{label}.{ext}", release.version));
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

/// macOS: copies the new `.app` out of the DMG beside the installed one and
/// starts a helper that swaps them once we exit, and relaunches. The installed
/// app is not touched before the new one is complete.
fn install_macos(dmg: &Path, version: &str) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
    // /Applications/Purrly.app/Contents/MacOS/purrly -> /Applications/Purrly.app
    let app = exe
        .parent() // MacOS
        .and_then(|p| p.parent()) // Contents
        .and_then(|p| p.parent()) // Purrly.app
        .filter(|p| p.extension().is_some_and(|e| e == "app"))
        .ok_or_else(|| "not running from a .app bundle".to_string())?;
    let mount = std::env::temp_dir().join(format!("purrly-mount-{version}"));
    // Left over from an install that was cut short.
    detach(&mount);
    let _ = std::fs::remove_dir(&mount);
    let status = std::process::Command::new("hdiutil")
        .args(["attach", "-nobrowse", "-readonly", "-mountpoint"])
        .arg(&mount)
        .arg(dmg)
        .status()
        .map_err(|e| format!("hdiutil attach: {e}"))?;
    if !status.success() {
        return Err("could not mount the update DMG".into());
    }
    let staged = with_suffix(app, ".new");
    let copied = copy_app_from(&mount, &staged);
    detach(&mount);
    if let Err(e) = copied {
        let _ = std::fs::remove_dir_all(&staged);
        return Err(e);
    }
    swap_app_command(std::process::id(), app, &staged)
        .spawn()
        .map_err(|e| format!("spawn helper: {e}"))?;
    Ok(())
}

/// `path` with `suffix` added to its name.
fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

fn detach(mount: &Path) {
    if mount.exists() {
        let _ = std::process::Command::new("hdiutil")
            .args(["detach", "-quiet"])
            .arg(mount)
            .status();
    }
}

/// Copies the `.app` in the folder `from` to `staged`.
fn copy_app_from(from: &Path, staged: &Path) -> Result<(), String> {
    let new_app = std::fs::read_dir(from)
        .map_err(|e| format!("list dmg: {e}"))?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|e| e == "app"))
        .ok_or_else(|| "no .app found in update DMG".to_string())?;
    // `cp` would copy into a folder that is already there.
    if staged.exists() {
        std::fs::remove_dir_all(staged).map_err(|e| format!("remove old copy: {e}"))?;
    }
    let output = std::process::Command::new("cp")
        .arg("-R")
        .arg(&new_app)
        .arg(staged)
        .output()
        .map_err(|e| format!("copy app: {e}"))?;
    if !output.status.success() {
        let reason = String::from_utf8_lossy(&output.stderr);
        let reason = reason.lines().next().unwrap_or("unknown error");
        return Err(format!("could not copy the new version: {reason}"));
    }
    Ok(())
}

/// Waits for the process `$1` to exit, puts the app `$3` in place of `$2` and
/// opens it. Only renames, so that `$2` is always a complete app: the old one
/// comes back if the new one cannot take its place.
const SWAP_SCRIPT: &str = r#"
while kill -0 "$1" 2>/dev/null; do sleep 0.2; done
rm -rf "$2.old"
if mv "$2" "$2.old"; then
    mv "$3" "$2" || mv "$2.old" "$2"
fi
rm -rf "$3"
[ -d "$2" ] && rm -rf "$2.old"
open -n "$2"
"#;

fn swap_app_command(pid: u32, app: &Path, staged: &Path) -> std::process::Command {
    let mut command = std::process::Command::new("/bin/sh");
    // The paths are arguments: a quote or a `$` in them is not run as code.
    command
        .args(["-c", SWAP_SCRIPT, "purrly-update"])
        .arg(pid.to_string())
        .arg(app)
        .arg(staged);
    command
}

#[cfg(test)]
mod tests {
    #[test]
    fn old_downloads_are_deleted() {
        let dir = std::env::temp_dir().join(format!("purrly-downloads-{}", std::process::id()));
        let download = dir.join("purrly-update-1.2.3");
        let other = dir.join("other");
        for dir in [&download, &other] {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join("file"), b"x").unwrap();
        }
        super::delete_downloads_in(&dir, std::time::Duration::from_secs(3600));
        assert!(download.exists());
        super::delete_downloads_in(&dir, std::time::Duration::ZERO);
        assert!(!download.exists() && other.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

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
    fn a_second_install_follows_the_first() {
        let release = Release {
            version: "9.9.9".into(),
            asset_url: String::new(),
            checksum_url: String::new(),
            html_url: String::new(),
        };
        let mut install = Install {
            last: UpdateState::Downloading(release.clone(), 0.0),
            followers: Vec::new(),
        };
        let first = install.follow();
        install.report(UpdateState::Downloading(release, 0.5));
        let second = install.follow();
        install.report(UpdateState::Error("offline".into()));
        drop(install);

        let steps = |rx: async_channel::Receiver<UpdateState>| {
            let mut steps = Vec::new();
            while let Ok(state) = rx.try_recv() {
                steps.push(match state {
                    UpdateState::Downloading(_, done) => format!("{done}"),
                    UpdateState::Error(e) => e,
                    other => format!("{other:?}"),
                });
            }
            // Nobody waits forever for a failed install.
            assert!(rx.is_closed());
            steps
        };
        assert_eq!(steps(first), ["0", "0.5", "offline"]);
        assert_eq!(steps(second), ["0.5", "offline"]);
    }

    /// A folder with an app in it and a stand-in for `open`, which writes the
    /// version of the app it opens to `opened`.
    #[cfg(unix)]
    struct FakeApps(PathBuf);

    #[cfg(unix)]
    impl FakeApps {
        fn new(name: &str) -> Self {
            use std::os::unix::fs::PermissionsExt as _;
            // A name that is only safe when it is not read as shell code.
            let dir = std::env::temp_dir().join(format!(
                "purrly-swap-{name}-{}-\"$(touch pwned)'",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(dir.join("bin")).unwrap();
            let open = dir.join("bin/open");
            std::fs::write(&open, "#!/bin/sh\ncat \"$2/version\" > \"$OPENED\"\n").unwrap();
            std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o755)).unwrap();
            Self(dir)
        }

        fn add(&self, name: &str, version: &str) -> PathBuf {
            let app = self.0.join(name);
            std::fs::create_dir_all(&app).unwrap();
            std::fs::write(app.join("version"), version).unwrap();
            app
        }

        /// Runs the helper for an app that has already quit, and returns the
        /// version it opened.
        fn swap(&self, app: &Path, staged: &Path) -> String {
            let mut gone = std::process::Command::new("true").spawn().unwrap();
            gone.wait().unwrap();
            let path = std::env::var("PATH").unwrap();
            let opened = self.0.join("opened");
            swap_app_command(gone.id(), app, staged)
                .env("PATH", format!("{}:{path}", self.0.join("bin").display()))
                .env("OPENED", &opened)
                .stderr(std::process::Stdio::null())
                .status()
                .unwrap();
            std::fs::read_to_string(opened).unwrap()
        }

        fn names(&self) -> Vec<String> {
            let mut names: Vec<_> = std::fs::read_dir(&self.0)
                .unwrap()
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .filter(|n| n != "bin" && n != "opened")
                .collect();
            names.sort();
            names
        }
    }

    #[cfg(unix)]
    impl Drop for FakeApps {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_new_app_takes_the_place_of_the_old_one() {
        let apps = FakeApps::new("ok");
        let app = apps.add("Purrly.app", "old");
        // Left behind by an earlier update.
        apps.add("Purrly.app.old", "older");
        let staged = apps.add("Purrly.app.new", "new");
        assert_eq!(apps.swap(&app, &staged), "new");
        assert_eq!(apps.names(), ["Purrly.app"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_swap_brings_the_old_app_back() {
        let apps = FakeApps::new("fail");
        let app = apps.add("Purrly.app", "old");
        assert_eq!(apps.swap(&app, &with_suffix(&app, ".new")), "old");
        assert_eq!(apps.names(), ["Purrly.app"]);
    }

    #[cfg(unix)]
    #[test]
    fn an_app_is_copied_over_a_partial_copy() {
        let apps = FakeApps::new("copy");
        apps.add("dmg/Purrly.app", "new");
        let staged = apps.add("Purrly.app.new", "partial");
        std::fs::write(staged.join("leftover"), "").unwrap();
        copy_app_from(&apps.0.join("dmg"), &staged).unwrap();
        assert_eq!(
            std::fs::read_to_string(staged.join("version")).unwrap(),
            "new"
        );
        assert!(!staged.join("leftover").exists());

        // Nowhere to copy to: an error that can be shown.
        let error = copy_app_from(&apps.0.join("dmg"), Path::new("/dev/null/x")).unwrap_err();
        assert!(
            error.starts_with("could not copy the new version"),
            "{error}"
        );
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
    fn the_offered_release_depends_on_the_settings() {
        let release = |version: &str| {
            let name = format!("Purrly-v{version}-{}.{}", platform_label(), asset_ext());
            serde_json::json!({
                "tag_name": format!("v{version}"),
                "html_url": "page",
                "assets": [{ "name": name, "browser_download_url": "file" }],
            })
        };
        let offered = |include_beta, ignored| {
            let releases = serde_json::from_value(serde_json::json!({
                "stable": release("999.0.0"),
                "beta": release("999.1.0-beta.1"),
            }))
            .unwrap();
            pick(releases, include_beta, ignored).map(|r| r.version)
        };
        assert_eq!(offered(false, None).as_deref(), Some("999.0.0"));
        assert_eq!(offered(true, None).as_deref(), Some("999.1.0-beta.1"));
        assert_eq!(offered(false, Some("v999.0.0")), None);

        let none = serde_json::from_str(r#"{"stable": null, "beta": null}"#).unwrap();
        assert!(pick(none, true, None).is_none());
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
