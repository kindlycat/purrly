//! Checking for a new release, and the notice that offers and installs it.

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::*;

use super::contrast::readable_on;
use super::{App, system_notice};
use crate::config;
use crate::ui::style::{self, notice_button, pill_button};
use crate::updater::{Release, UpdateState};

/// Size of the app icon in the notice.
const ICON: Pixels = px(36.0);

/// The notice in the top right corner of the chat.
pub(super) struct UpdateNotice {
    release: Release,
    /// Available, downloading, installed or failed.
    state: UpdateState,
}

impl UpdateNotice {
    fn new(release: Release) -> Self {
        Self {
            state: UpdateState::Available(release.clone()),
            release,
        }
    }

    /// Whether the update is being installed, which can't be interrupted.
    fn installing(&self) -> bool {
        matches!(
            self.state,
            UpdateState::Downloading(..) | UpdateState::Installed { .. }
        )
    }
}

impl App {
    /// Checks GitHub Releases once at startup and then every hour; when a
    /// newer build exists that the user has not ignored, shows a notice in
    /// the top right corner, or a system notification. "Skip this version" on it is remembered; the
    /// About page still offers the update then.
    pub(super) fn check_updates_periodically(&mut self, cx: &mut Context<Self>) {
        if !cfg!(any(target_os = "macos", target_os = "windows")) {
            return;
        }
        cx.spawn(async move |weak, cx| {
            loop {
                let last = smol::unblock(|| config::Config::read_file().last_update_check).await;
                let due = config::settings().notify_updates
                    && crate::updater::check_due(crate::time::now_secs(), last);
                let result = if due {
                    let include_beta = config::settings().beta_updates;
                    smol::unblock(move || {
                        let ignored = config::Config::read_file().ignored_update;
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
                    weak.update(cx, |this, cx| this.offer_update(release, cx))
                        .is_ok()
                });
                if !alive {
                    break;
                }
                smol::Timer::after(std::time::Duration::from_secs(60 * 60)).await;
            }
        })
        .detach();
    }

    fn offer_update(&mut self, release: Release, cx: &mut Context<Self>) {
        let installing = self
            .update_notice
            .as_ref()
            .is_some_and(UpdateNotice::installing);
        if installing || !config::settings().notify_updates {
            return;
        }
        cx.spawn(async move |weak, cx| {
            let system = system_notice::usable().await;
            let _ = weak.update(cx, |this, cx| {
                // Said once, not after every check.
                let announced = this.announced_update.as_ref();
                if announced.is_none_or(|r| r.version != release.version) {
                    crate::sound::play_for(config::SoundEvent::Update);
                    if system {
                        system_notice::show_update(&release, cx);
                    }
                    this.announced_update = Some(release.clone());
                }
                if !system {
                    this.show_update_notice(release, cx);
                }
            });
        })
        .detach();
    }

    fn show_update_notice(&mut self, release: Release, cx: &mut Context<Self>) {
        let installing = |notice: &UpdateNotice| notice.installing();
        if !self.update_notice.as_ref().is_some_and(installing) {
            self.update_notice = Some(UpdateNotice::new(release));
            self.changed(cx);
        }
    }

    /// Shows the notice for the update that a system notification was about,
    /// after a click on that.
    pub(super) fn show_announced_update(&mut self, cx: &mut Context<Self>) {
        if self.update_notice.is_none()
            && let Some(release) = self.announced_update.clone()
        {
            self.update_notice = Some(UpdateNotice::new(release));
            self.changed(cx);
        }
    }

    fn close_update_notice(&mut self, cx: &mut Context<Self>) {
        self.update_notice = None;
        self.changed(cx);
    }

    /// Downloads and installs the offered release. The app quits once that is
    /// done (macOS relaunches the new bundle, Windows launches the silent NSIS
    /// installer); if it fails, the notice says why.
    fn install_update(&mut self, cx: &mut Context<Self>) {
        let Some(notice) = self.update_notice.as_mut().filter(|n| !n.installing()) else {
            return;
        };
        notice.state = UpdateState::Downloading(notice.release.clone(), 0.0);
        let steps = crate::updater::start_install(notice.release.clone());
        self.changed(cx);
        cx.spawn(async move |weak, cx| {
            while let Ok(state) = steps.recv().await {
                let installed = matches!(state, UpdateState::Installed { .. });
                let _ = weak.update(cx, |this, cx| {
                    if let Some(notice) = &mut this.update_notice {
                        notice.state = state;
                    }
                    this.changed(cx);
                });
                if installed {
                    // Let the notice say so before the app quits.
                    smol::Timer::after(std::time::Duration::from_millis(800)).await;
                    cx.update(|cx| cx.quit());
                }
            }
        })
        .detach();
    }

    /// The notice; `render_notices` places it.
    pub(super) fn render_update_notice(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let notice = self.update_notice.as_ref()?;
        let colors = cx.theme().colors;
        let mut detail_color = colors.muted_foreground;
        let mut progress = None;
        let mut buttons = Vec::new();
        let (title, detail) = match &notice.state {
            UpdateState::Available(release) => {
                let version = release.version.clone();
                buttons.push(install_button("Update", cx));
                buttons.push(release_page_button("Release notes", release, cx));
                buttons.push(
                    notice_button("update-skip", "Skip this version", cx).on_click(cx.listener(
                        move |this, _, _, cx| {
                            ignore_update_version(&version);
                            this.close_update_notice(cx);
                        },
                    )),
                );
                (
                    format!("Purrly {} is available", release.version),
                    concat!("You have ", env!("CARGO_PKG_VERSION")).to_string(),
                )
            }
            UpdateState::Downloading(release, done) => {
                progress = Some(*done);
                (
                    format!("Downloading Purrly {}", release.version),
                    format!("{:.0}%", done * 100.0),
                )
            }
            UpdateState::Installed { version, restart } => (
                format!("Installing Purrly {version}"),
                crate::updater::after_install_note(*restart).to_string(),
            ),
            UpdateState::Error(error) => {
                detail_color = readable_on(colors.danger, style::notice_bg(&colors));
                buttons.push(install_button("Try again", cx));
                buttons.push(release_page_button(
                    "Open release page",
                    &notice.release,
                    cx,
                ));
                ("Update failed".to_string(), error.clone())
            }
            UpdateState::Idle | UpdateState::Checking | UpdateState::UpToDate => return None,
        };
        let close = (!notice.installing()).then(|| {
            div().self_start().child(
                style::notice_close_button("update-close", cx)
                    .tooltip("Close")
                    .on_click(cx.listener(|this, _, _, cx| this.close_update_notice(cx))),
            )
        });
        let heading = h_flex()
            .min_h(ICON)
            .gap_2()
            .items_center()
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(1.0))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .child(div().text_xs().text_color(detail_color).child(detail)),
            )
            .children(close);
        let progress = progress.map(|done| {
            div()
                .mt(px(8.0))
                .mb(px(2.0))
                .h(px(4.0))
                .rounded_full()
                .bg(colors.secondary_hover)
                .child(
                    div()
                        .h_full()
                        .w(relative(done))
                        .rounded_full()
                        .bg(colors.primary),
                )
        });
        let buttons =
            (!buttons.is_empty()).then(|| h_flex().mt(px(10.0)).gap(px(6.0)).children(buttons));
        Some(
            style::notice(&colors)
                .flex_none()
                .child(
                    h_flex()
                        .items_start()
                        .gap(px(12.0))
                        .p(px(12.0))
                        .child(img(ImageSource::from("icon.png")).size(ICON).flex_none())
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(heading)
                                .children(progress)
                                .children(buttons),
                        ),
                )
                .into_any_element(),
        )
    }
}

fn install_button(label: &'static str, cx: &mut Context<App>) -> Button {
    pill_button("update-install", label)
        .primary()
        .on_click(cx.listener(|this, _, _, cx| this.install_update(cx)))
}

fn release_page_button(label: &'static str, release: &Release, cx: &gpui_kit::App) -> Button {
    let url = release.html_url.clone();
    notice_button("update-release-page", label, cx).on_click(move |_, _, cx| cx.open_url(&url))
}

/// Remembers `version` as ignored so the notice is not shown for it again.
fn ignore_update_version(version: &str) {
    let version = version.trim().trim_start_matches(['v', 'V']).to_string();
    config::update_later(|config| config.ignored_update = Some(version));
}
