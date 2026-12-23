//! The About page: version and updates.

use gpui::prelude::FluentBuilder as _;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::link::Link;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::*;

use super::{SettingsWindow, setting_checkbox};
use crate::config;

impl SettingsWindow {
    /// The updater's state, and the buttons it offers.
    fn render_update_state(&self, cx: &mut Context<Self>) -> (Option<AnyElement>, Vec<AnyElement>) {
        use crate::updater::UpdateState;
        let colors = cx.theme().colors;
        let mut actions: Vec<AnyElement> = Vec::new();
        let mut status: Option<AnyElement> = None;
        match &self.update {
            UpdateState::Idle => {}
            UpdateState::Checking => {
                status = Some(
                    div()
                        .text_sm()
                        .text_color(colors.muted_foreground)
                        .child("Checking for updates…")
                        .into_any_element(),
                );
            }
            UpdateState::UpToDate => {
                status = Some(
                    div()
                        .text_sm()
                        .text_color(colors.muted_foreground)
                        .child("You're up to date.")
                        .into_any_element(),
                );
            }
            UpdateState::Available(release) => {
                let release = release.clone();
                status = Some(
                    v_flex()
                        .gap_2()
                        .items_center()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(format!("Purrly {} is available", release.version)),
                        )
                        .into_any_element(),
                );
                let release_page = release.html_url.clone();
                actions.push(
                    h_flex()
                        .gap_2()
                        .child(
                            Button::new("update-install")
                                .primary()
                                .small()
                                .label("Download & Install")
                                .on_click(cx.listener(move |this, _, _window, cx| {
                                    this.start_install(release.clone(), cx);
                                })),
                        )
                        .child(
                            Button::new("update-release-notes")
                                .small()
                                .label("Release Notes")
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    cx.open_url(&release_page);
                                })),
                        )
                        .into_any_element(),
                );
            }
            UpdateState::Downloading(release, progress) => {
                status = Some(
                    v_flex()
                        .gap_2()
                        .items_center()
                        .child(div().text_sm().child(format!(
                            "Downloading {}… {:.0}%",
                            release.version,
                            progress * 100.0
                        )))
                        .into_any_element(),
                );
            }
            UpdateState::Installed { version, restart } => {
                status = Some(
                    div()
                        .text_sm()
                        .text_color(colors.muted_foreground)
                        .child(if *restart {
                            format!("Installing {version}. Purrly will relaunch automatically.")
                        } else {
                            format!("Installing {version}. Purrly will close to finish the update.")
                        })
                        .into_any_element(),
                );
            }
            UpdateState::Error(message) => {
                status = Some(
                    div()
                        .text_sm()
                        .text_color(colors.danger)
                        .child(format!("Update failed: {message}"))
                        .into_any_element(),
                );
            }
        }
        (status, actions)
    }

    pub(super) fn render_about(&self, cx: &mut Context<Self>) -> AnyElement {
        use crate::updater::UpdateState;
        let (status, actions) = self.render_update_state(cx);
        let checking = matches!(
            self.update,
            UpdateState::Checking | UpdateState::Downloading(..)
        );
        let can_update = cfg!(any(target_os = "macos", target_os = "windows"));
        let check_button = Button::new("update-check")
            .small()
            .label("Check for Updates")
            .when(checking || !can_update, |b| b.disabled(true))
            .on_click(cx.listener(|this, _, _window, cx| this.start_check(cx)));
        v_flex()
            .w_full()
            .gap_4()
            .items_center()
            .child(
                // Embedded in the binary (see `AppAssets`), not read from the
                // checkout: an installed build has no `assets/` directory.
                gpui::img(gpui::ImageSource::from("icon.png"))
                    .w(px(128.0))
                    .h(px(128.0)),
            )
            .child(
                div()
                    .text_lg()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(concat!("Purrly ", env!("CARGO_PKG_VERSION"))),
            )
            .child(
                Link::new("about-github")
                    .href("https://github.com/kindlycat/purrly")
                    .child("GitHub"),
            )
            .child(setting_checkbox(
                "beta-updates",
                "Receive beta updates",
                config::settings().beta_updates,
                |s, v| s.beta_updates = v,
                cx,
            ))
            .child(check_button)
            .child(if status.is_some() {
                v_flex()
                    .gap_2()
                    .items_center()
                    .children(status)
                    .children(actions)
                    .into_any_element()
            } else {
                div().into_any_element()
            })
            .into_any_element()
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
