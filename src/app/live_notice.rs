//! The notice that a stream started in one of the open channels.

use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::*;

use super::tab_bar::live_dot;
use super::{App, system_notice};
use crate::config::{self, SoundEvent};
use crate::images::{avatar, decoded};
use crate::sound;
use crate::twitch::LiveStream;
use crate::ui::style::{self, notice_button, pill_button};

/// How long a channel stays in the notice.
const SHOWN_FOR: Duration = Duration::from_secs(10);

/// How long the notice waits for the avatar.
const AVATAR_TIMEOUT: Duration = Duration::from_secs(5);

/// The width and height of the avatars.
const AVATAR_SIZE: Pixels = px(40.0);

/// A channel in the notice.
pub(super) struct LiveNotice {
    login: String,
    stream: LiveStream,
    /// The file with the avatar, if it could be downloaded.
    avatar: Option<PathBuf>,
    /// False while the avatar is downloaded, or a system notification may be
    /// shown instead.
    shown: bool,
    /// Shows it and takes it away after [`SHOWN_FOR`]; dropping it cancels
    /// that.
    _progress: Task<()>,
}

/// Updates the notice after a check of `login`: `started` when its stream was
/// seen starting, `live` when it is running.
fn update_notices(
    notices: &mut Vec<LiveNotice>,
    login: &str,
    started: Option<LiveNotice>,
    live: bool,
) {
    if started.is_some() || !live {
        notices.retain(|n| n.login != login);
    }
    if let Some(notice) = started {
        notices.insert(0, notice);
    }
}

impl App {
    /// Notifies, as the settings say, that the `stream` of `login` started
    /// when its live state `changed`, and takes the notice away once there is
    /// no stream.
    pub(super) fn note_live(
        &mut self,
        login: &str,
        changed: bool,
        stream: Option<&LiveStream>,
        cx: &mut Context<Self>,
    ) {
        let started = stream.filter(|_| changed && config::settings().notify_live);
        let notice = started.map(|stream| LiveNotice {
            login: login.to_string(),
            stream: stream.clone(),
            avatar: None,
            shown: false,
            _progress: self.run_live_notice(login.to_string(), cx),
        });
        update_notices(&mut self.live_notices, login, notice, stream.is_some());
    }

    /// Shows the notice for `login` once its avatar is there, or without it
    /// after [`AVATAR_TIMEOUT`], and takes it away after [`SHOWN_FOR`]. Shows a
    /// system notification instead when the user prefers and allows them.
    fn run_live_notice(&self, login: String, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |weak, cx| {
            if system_notice::usable().await {
                let _ = weak.update(cx, |this, cx| {
                    if let Some(notice) = this.live_notices.iter().find(|n| n.login == login) {
                        system_notice::show_live(&login, &notice.stream, cx);
                        sound::play_for(SoundEvent::Live);
                    }
                    this.close_live_notice(&login, cx);
                });
                return;
            }
            let download = weak.update(cx, |this, cx| {
                let helix = this.helix_authed()?;
                let download = avatar::fetch(helix, this.http.clone(), login.clone());
                Some(cx.background_executor().spawn(download))
            });
            let mut avatar = None;
            if let Ok(Some(mut download)) = download {
                avatar = smol::future::or(&mut download, async {
                    smol::Timer::after(AVATAR_TIMEOUT).await;
                    None
                })
                .await;
                // Too late for this notice, but there for the next one.
                download.detach();
            }
            let _ = weak.update(cx, |this, cx| {
                if let Some(notice) = this.live_notices.iter_mut().find(|n| n.login == login) {
                    notice.avatar = avatar;
                    notice.shown = true;
                    sound::play_for(SoundEvent::Live);
                    this.changed(cx);
                }
            });
            smol::Timer::after(SHOWN_FOR).await;
            let _ = weak.update(cx, |this, cx| this.close_live_notice(&login, cx));
        })
    }

    /// Selects the tab of the channel `login`, if it is open.
    pub(super) fn select_channel(&mut self, login: &str, cx: &mut Context<Self>) {
        let tab = self.tabs.iter().position(|t| t.read(cx).login == login);
        if let Some(tab) = tab {
            self.select_tab(tab, cx);
        }
    }

    /// Takes the notice for `login` away: it was closed, shown long enough, or
    /// the channel opened.
    pub(super) fn close_live_notice(&mut self, login: &str, cx: &mut Context<Self>) {
        let before = self.live_notices.len();
        self.live_notices.retain(|n| n.login != login);
        if self.live_notices.len() != before {
            self.changed(cx);
        }
    }

    /// The notice, with a row for every channel; the last to start is on top.
    pub(super) fn render_live_notice(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let rows: Vec<AnyElement> = self
            .live_notices
            .iter()
            .filter(|notice| notice.shown)
            .enumerate()
            .map(|(i, notice)| self.render_live_row(i, notice, cx))
            .collect();
        if rows.is_empty() {
            return None;
        }
        let colors = cx.theme().colors;
        Some(
            style::notice(&colors)
                .id("live-notice")
                .min_h_0()
                .overflow_y_scroll()
                .children(style::separated(rows, &colors))
                .into_any_element(),
        )
    }

    /// The avatar beside the name, the game and the title of the stream, with
    /// the buttons below.
    fn render_live_row(&self, i: usize, notice: &LiveNotice, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme().colors;
        let (login, stream) = (&notice.login, &notice.stream);
        let name = if stream.user_name.is_empty() {
            login
        } else {
            &stream.user_name
        };
        let status = if stream.game_name.is_empty() {
            "Live now".to_string()
        } else {
            format!("Live · {}", stream.game_name)
        };
        let title = (!stream.title.is_empty()).then(|| {
            div()
                .mt(px(4.0))
                .text_sm()
                .line_clamp(2)
                .text_ellipsis()
                .child(stream.title.clone())
        });
        let (chat, watch, close) = (login.clone(), login.clone(), login.clone());
        let buttons = h_flex()
            .mt(px(10.0))
            .gap(px(6.0))
            .child(
                pill_button(("live-chat", i), "Open chat")
                    .primary()
                    .on_click(cx.listener(move |this, _, _, cx| this.select_channel(&chat, cx))),
            )
            .child(
                notice_button(("live-stream", i), "Watch", cx).on_click(cx.listener(
                    move |this, _, _, cx| {
                        cx.open_url(&format!("https://www.twitch.tv/{watch}"));
                        this.close_live_notice(&watch, cx);
                    },
                )),
            );
        h_flex()
            .flex_none()
            .items_start()
            .gap(px(12.0))
            .p(px(12.0))
            .child(render_avatar(notice.avatar.as_deref(), login, cx))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(1.0))
                    .child(
                        div()
                            .truncate()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(name.clone()),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(5.0))
                            .text_xs()
                            .text_color(colors.muted_foreground)
                            .child(live_dot(colors))
                            .child(div().min_w_0().truncate().child(status)),
                    )
                    .children(title)
                    .child(buttons),
            )
            .child(
                style::notice_close_button(("live-close", i), cx)
                    .tooltip("Close")
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.close_live_notice(&close, cx)),
                    ),
            )
            .into_any_element()
    }
}

/// The avatar in `file` in a circle, or the first letter of `login` without one.
pub(super) fn render_avatar(file: Option<&Path>, login: &str, cx: &mut Context<App>) -> AnyElement {
    if let Some(file) = file {
        let resource = Resource::Path(file.into());
        decoded::note_visible(&resource);
        return gpui::img(ImageSource::Resource(resource))
            .flex_none()
            .size(AVATAR_SIZE)
            .rounded_full()
            .object_fit(ObjectFit::Cover)
            .into_any_element();
    }
    let colors = cx.theme().colors;
    let letter: String = login.chars().take(1).collect();
    h_flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(AVATAR_SIZE)
        .rounded_full()
        .bg(style::notice_control_bg(&colors))
        .text_sm()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(colors.muted_foreground)
        .child(letter.to_uppercase())
        .into_any_element()
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_notice_names_the_streams_that_started_and_still_run() {
        let mut notices = Vec::new();
        let mut check = |login: &str, started: bool, live| {
            let notice = started.then(|| super::LiveNotice {
                login: login.to_string(),
                stream: Default::default(),
                avatar: None,
                shown: true,
                _progress: gpui_kit::Task::ready(()),
            });
            super::update_notices(&mut notices, login, notice, live);
            let logins: Vec<&str> = notices.iter().map(|n| n.login.as_str()).collect();
            logins.join(" ")
        };
        // Already live when the tab was opened.
        assert_eq!(check("amy", false, true), "");
        assert_eq!(check("bob", true, true), "bob");
        assert_eq!(check("cat", true, true), "cat bob");
        assert_eq!(check("bob", false, true), "cat bob");
        assert_eq!(check("bob", true, true), "bob cat");
        assert_eq!(check("cat", false, false), "bob");
    }
}
