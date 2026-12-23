//! Checking for a new release and the notification offering it.

use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::h_flex;
use gpui_kit::*;

use super::App;
use crate::config;

impl App {
    /// Checks GitHub Releases once at startup and then every hour; when a
    /// newer build exists that the user has not ignored, shows a notice in
    /// the top-right corner with "Download & Install", "Release Notes" and
    /// "Ignore".
    pub(super) fn check_updates_periodically(&mut self, cx: &mut Context<Self>) {
        if !cfg!(any(target_os = "macos", target_os = "windows")) {
            return;
        }
        cx.spawn(async move |weak, cx| {
            loop {
                let last = config::Config::read_file().last_update_check;
                let due = crate::updater::check_due(crate::time::now_secs(), last);
                let result = if due {
                    let include_beta = config::settings().beta_updates;
                    let ignored = config::Config::read_file().ignored_update;
                    smol::unblock(move || {
                        crate::updater::check_excluding(include_beta, ignored.as_deref())
                    })
                    .await
                } else {
                    Ok(None)
                };
                if due {
                    // Even a failed check counts, so a blocked network does not
                    // retry every launch.
                    let _ = smol::unblock(crate::updater::record_check).await;
                }
                let Ok(Some(release)) = result else {
                    // Stop when the window has been closed.
                    if weak.upgrade().is_none() {
                        break;
                    }
                    smol::Timer::after(std::time::Duration::from_secs(60 * 60)).await;
                    continue;
                };
                let alive = cx.update(|cx| {
                    if weak.upgrade().is_some() {
                        show_update_notification(release, cx);
                        true
                    } else {
                        false
                    }
                });
                if !alive {
                    break;
                }
                smol::Timer::after(std::time::Duration::from_secs(60 * 60)).await;
            }
        })
        .detach();
    }
}

/// Shows the "update available" notification in the top-right corner of every
/// open window, with buttons to install, open the release notes, or ignore
/// this version (persisted so it is not shown again; the About page still
/// offers the update).
fn show_update_notification(release: crate::updater::Release, cx: &mut gpui_kit::App) {
    use gpui_kit::component::WindowExt as _;

    for handle in cx.windows() {
        let release = release.clone();
        handle
            .update(cx, |_, window, cx| {
                let note = update_notification(release);
                window.push_notification(note, cx);
            })
            .ok();
    }
}

fn update_notification(
    release: crate::updater::Release,
) -> gpui_kit::component::notification::Notification {
    use gpui_kit::component::notification::Notification;

    let version = release.version.clone();
    let html_url = release.html_url.clone();
    Notification::new()
        .title(format!("Purrly {version} is available"))
        .message("A new version of Purrly is ready to install.")
        .autohide(false)
        .placement(Anchor::TopRight)
        .id1::<UpdateNotification>("update-notification")
        .content(move |_note, _window, cx: &mut Context<Notification>| {
            let install_release = release.clone();
            let ignore_version = version.clone();
            let notes_url = html_url.clone();
            let note_handle = cx.weak_entity();
            let note_handle_ignore = note_handle.clone();
            h_flex()
                .gap_2()
                .mt_1()
                .child(
                    Button::new("update-notify-install")
                        .primary()
                        .small()
                        .label("Download & Install")
                        .on_click({
                            let install_release = install_release.clone();
                            move |_, window, cx: &mut gpui_kit::App| {
                                dismiss_notification(&note_handle, window, cx);
                                install_release_from_app(install_release.clone(), cx);
                            }
                        }),
                )
                .child(
                    Button::new("update-notify-notes")
                        .small()
                        .label("Release Notes")
                        .on_click({
                            let notes_url = notes_url.clone();
                            move |_, _window, cx: &mut gpui_kit::App| {
                                cx.open_url(&notes_url);
                            }
                        }),
                )
                .child(
                    Button::new("update-notify-ignore")
                        .small()
                        .label("Ignore")
                        .on_click({
                            let ignore_version = ignore_version.clone();
                            move |_, window, cx: &mut gpui_kit::App| {
                                dismiss_notification(&note_handle_ignore, window, cx);
                                ignore_update_version(ignore_version.clone());
                            }
                        }),
                )
                .into_any_element()
        })
}

fn dismiss_notification(
    note: &WeakEntity<gpui_kit::component::notification::Notification>,
    window: &mut Window,
    cx: &mut gpui_kit::App,
) {
    if let Some(note) = note.upgrade() {
        note.update(cx, |note, cx| note.dismiss(window, cx));
    }
}

/// Remembers `version` as ignored so the startup notification is not shown
/// for it again.
fn ignore_update_version(version: String) {
    let version = version.trim().trim_start_matches(['v', 'V']).to_string();
    let _ = config::Config::update_file(&config::config_path(), |config| {
        config.ignored_update = Some(version);
    });
}

/// Starts downloading and installing `release` from the startup notification.
/// The app quits once installing (macOS relaunches the new bundle, Windows
/// launches the silent NSIS installer).
fn install_release_from_app(release: crate::updater::Release, cx: &mut gpui_kit::App) {
    let (tx, rx) = async_channel::unbounded::<()>();
    std::thread::spawn(move || {
        let _ = crate::updater::install(&release, |_| {});
        let _ = tx.send_blocking(());
    });
    cx.spawn(async move |cx| {
        let _ = rx.recv().await;
        smol::Timer::after(std::time::Duration::from_millis(800)).await;
        cx.update(|cx| cx.quit());
    })
    .detach();
}

/// Placeholder id type for the update notification so re-showing it replaces
/// the previous one instead of stacking.
struct UpdateNotification;
