//! The About page: version and updates.

use gpui::prelude::FluentBuilder as _;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::component::h_flex;
use gpui_kit::component::link::Link;
use gpui_kit::*;

use super::SettingsWindow;
use super::layout::{Card, Row, pill_button, switch_row};
use crate::config;

impl SettingsWindow {
    /// The updater's state: what is going on, more about it, and whether that
    /// is an error.
    fn update_status(&self) -> (String, String, bool) {
        use crate::updater::UpdateState;
        let version = concat!("Version ", env!("CARGO_PKG_VERSION")).to_string();
        let (title, detail, failed) = match &self.update {
            UpdateState::Idle => ("Purrly".to_string(), version, false),
            UpdateState::Checking => ("Checking for updates…".to_string(), version, false),
            UpdateState::UpToDate => ("Purrly is up to date".to_string(), version, false),
            UpdateState::Available(release) => (
                format!("Purrly {} is available", release.version),
                format!("You have {}", env!("CARGO_PKG_VERSION")),
                false,
            ),
            UpdateState::Downloading(release, progress) => (
                format!("Downloading {}… {:.0}%", release.version, progress * 100.0),
                version,
                false,
            ),
            UpdateState::Installed { version, restart } => (
                format!("Installing {version}"),
                if *restart {
                    "Purrly will relaunch automatically".to_string()
                } else {
                    "Purrly will close to finish the update".to_string()
                },
                false,
            ),
            UpdateState::Error(message) => (
                "Purrly".to_string(),
                format!("Update failed: {message}"),
                true,
            ),
        };
        (title, detail, failed)
    }

    pub(super) fn render_about(&self, cx: &mut Context<Self>) -> Vec<Card> {
        use crate::updater::UpdateState;
        let checking = matches!(
            self.update,
            UpdateState::Checking | UpdateState::Downloading(..)
        );
        let can_update = cfg!(any(target_os = "macos", target_os = "windows"));
        let release = match &self.update {
            UpdateState::Available(release) => Some(release.clone()),
            _ => None,
        };
        let buttons = h_flex()
            .gap_2()
            .child(
                pill_button("update-check")
                    .label("Check now")
                    .when(checking || !can_update, |b| b.disabled(true))
                    .on_click(cx.listener(|this, _, _window, cx| this.start_check(cx))),
            )
            .when_some(release.clone(), |el, release| {
                el.child(
                    pill_button("update-install")
                        .primary()
                        .label("Download & Install")
                        .on_click(cx.listener(move |this, _, _window, cx| {
                            this.start_install(release.clone(), cx);
                        })),
                )
            });
        let (title, detail, failed) = self.update_status();
        // The icon is embedded in the binary (see `AppAssets`), not read from
        // the checkout: an installed build has no `assets/` directory.
        let status = Row::new(title, buttons)
            .keywords("check for updates version install")
            .icon(gpui::img(gpui::ImageSource::from("icon.png")).size(px(40.0)))
            .map(|row| {
                if failed {
                    row.error(Some(detail))
                } else {
                    row.description(detail)
                }
            });
        let mut card = Card::new().row(status);
        if let Some(release) = release {
            let notes = pill_button("update-release-notes").label("Release notes");
            card = card.row(Row::new(
                format!("What's new in {}", release.version),
                notes.on_click(move |_, _, cx| cx.open_url(&release.html_url)),
            ));
        }
        let card = card
            .row(
                switch_row(
                    "beta-updates",
                    "Receive beta updates",
                    |s| &mut s.beta_updates,
                    cx,
                )
                .keywords("prerelease version"),
            )
            .row(Row::new(
                "Source code",
                Link::new("about-github")
                    .text_sm()
                    .href("https://github.com/kindlycat/purrly")
                    .child("GitHub"),
            ));
        vec![card]
    }

    /// Checks GitHub Releases for a newer build in the background.
    fn start_check(&mut self, cx: &mut Context<Self>) {
        if matches!(self.update, crate::updater::UpdateState::Checking) {
            return;
        }
        self.update = crate::updater::UpdateState::Checking;
        cx.notify();
        cx.spawn(async move |weak, cx| {
            let include_beta = config::settings().beta_updates;
            let result = smol::unblock(move || crate::updater::check(include_beta)).await;
            let _ = weak.update(cx, |this, cx| {
                this.update = match result {
                    Ok(Some(release)) => crate::updater::UpdateState::Available(release),
                    Ok(None) => crate::updater::UpdateState::UpToDate,
                    Err(e) => crate::updater::UpdateState::Error(e),
                };
                cx.notify();
            });
        })
        .detach();
    }

    /// Downloads, verifies and installs `release`; quits the app afterwards.
    fn start_install(&mut self, release: crate::updater::Release, cx: &mut Context<Self>) {
        self.update = crate::updater::UpdateState::Downloading(release.clone(), 0.0);
        cx.notify();
        let weak = cx.weak_entity();
        let (tx, rx) = async_channel::unbounded::<crate::updater::UpdateState>();
        let progress_tx = tx.clone();
        // Download + verify on a plain thread so the UI stays responsive.
        std::thread::spawn(move || {
            let version = release.version.clone();
            let progress_release = release.clone();
            let result = crate::updater::install(&release, move |p| {
                let _ = progress_tx.try_send(crate::updater::UpdateState::Downloading(
                    progress_release.clone(),
                    p,
                ));
            });
            let final_state = match result {
                Ok(restart) => crate::updater::UpdateState::Installed { version, restart },
                Err(e) => crate::updater::UpdateState::Error(e),
            };
            let _ = tx.send_blocking(final_state);
        });
        cx.spawn(async move |_, cx| {
            while let Ok(state) = rx.recv().await {
                let quit = matches!(state, crate::updater::UpdateState::Installed { .. });
                let _ = weak.update(cx, |this, cx| {
                    this.update = state;
                    cx.notify();
                });
                if quit {
                    // Give the UI a moment to paint the "installing" state;
                    // the helper/installer waits for this process to exit.
                    smol::Timer::after(std::time::Duration::from_millis(800)).await;
                    cx.update(|cx| cx.quit());
                    break;
                }
            }
        })
        .detach();
    }
}
