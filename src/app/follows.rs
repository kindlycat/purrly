//! The panel listing followed channels that are live.

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::*;

use super::App;
use super::account::account_id;
use super::contrast::readable_on;
use super::side_panel::{SidePanel, panel_note, panel_row, render_side_panel};
use crate::ui::style;

/// How long an opened follows panel reuses its list before refetching.
const FOLLOWS_FRESH: std::time::Duration = std::time::Duration::from_secs(120);

/// The followed live channels panel's list state.
#[derive(Default)]
pub(super) struct FollowsState {
    pub(super) streams: Vec<crate::twitch::FollowedStream>,
    pub(super) cursor: Option<String>,
    pub(super) loading: bool,
    pub(super) loading_more: bool,
    pub(super) error: Option<String>,
    /// When the list was last fetched (debounces reopening the panel).
    pub(super) fetched_at: Option<std::time::Instant>,
    /// Bumped on sign-out so in-flight requests are dropped.
    pub(super) generation: u64,
    pub(super) scroll: gpui_kit::ScrollHandle,
}

impl App {
    /// Opens or closes the panel. The list is only refetched when it is older
    /// than [`FOLLOWS_FRESH`], not on every open.
    pub(super) fn toggle_follows(&mut self, cx: &mut Context<Self>) {
        let open = !self.popups.follows_open;
        self.close_side_panels(cx);
        if open {
            self.popups.follows_open = true;
            self.refresh_follows_if_stale(cx);
        }
    }

    /// The panel with the followed channels that are live, when open.
    pub(super) fn render_follows_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.popups.follows_open {
            return None;
        }
        self.load_more_follows_near_bottom(&self.follows.scroll, cx);
        let rows = self.render_follows_rows(cx);
        Some(render_side_panel(
            SidePanel::Follows,
            "Live channels you follow",
            &self.follows.scroll,
            rows,
            cx,
        ))
    }

    /// Fetches the next page once the list is scrolled close to the bottom
    /// (re-armed as new pages arrive). Not done while a page is in flight;
    /// the completion re-renders and re-arms this check.
    fn load_more_follows_near_bottom(
        &self,
        scroll: &gpui_kit::ScrollHandle,
        cx: &mut Context<Self>,
    ) {
        // After a failure the next attempt is up to the user.
        if self.follows.cursor.is_some()
            && self.follows.error.is_none()
            && !self.follows.loading_more
            && !self.follows.loading
        {
            let scroll_obs = scroll.clone();
            let weak_app = cx.weak_entity();
            cx.defer(move |cx| {
                let Some(app) = weak_app.upgrade() else {
                    return;
                };
                // The offset is negative.
                let max_y = scroll_obs.max_offset().y;
                let near_bottom = max_y > px(0.0) && max_y + scroll_obs.offset().y < px(160.0);
                if near_bottom {
                    app.update(cx, |this, cx| {
                        if !this.follows.loading_more {
                            this.load_follows_page(cx);
                        }
                    });
                }
            });
        }
    }

    fn render_follows_rows(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let colors = cx.theme().colors;
        let muted = colors.muted_foreground;
        if self.follows.loading && self.follows.streams.is_empty() {
            return vec![panel_note("Loading…", muted)];
        }
        let error = self.follows.error.as_ref().map(|err| {
            let color = readable_on(colors.danger, style::raised_bg(&colors));
            panel_note(err.clone(), color)
        });
        if self.follows.streams.is_empty()
            && let Some(error) = error
        {
            return vec![error];
        }
        if self.follows.streams.is_empty() {
            return vec![panel_note("No followed channels are live.", muted)];
        }
        let streams = self.follows.streams.iter().enumerate();
        let rows = streams
            .map(|(ix, stream)| render_followed_stream(ix, stream, colors, cx).into_any_element())
            .collect();
        let mut rows = style::separated(rows, &colors);
        if self.follows.loading_more {
            rows.push(panel_note("Loading more…", muted));
        } else if self.follows.cursor.is_some() {
            let label = if error.is_some() {
                "Try again"
            } else {
                "Load more"
            };
            // Below the channels loaded before it.
            rows.extend(error);
            let more = style::pill_button("follows-load-more", label)
                .on_click(cx.listener(|this, _, _, cx| this.load_follows_page(cx)));
            rows.push(
                h_flex()
                    .justify_center()
                    .py(px(6.0))
                    .child(more)
                    .into_any_element(),
            );
        }
        rows
    }

    /// Fetches the followed-live list when the panel opens unless it was fetched
    /// within [`FOLLOWS_FRESH`] (so reopening does not hit the API).
    fn refresh_follows_if_stale(&mut self, cx: &mut Context<Self>) {
        if self.config.tokens.is_none() || self.follows.loading {
            return;
        }
        let fresh = self
            .follows
            .fetched_at
            .is_some_and(|t| t.elapsed() < FOLLOWS_FRESH);
        if fresh && self.follows.error.is_none() {
            return;
        }
        self.follows.loading = true;
        self.follows.error = None;
        self.follows.cursor = None;
        self.follows.streams.clear();
        self.load_follows_page(cx);
    }

    /// Loads one page of followed live channels (`cursor` in the state).
    fn load_follows_page(&mut self, cx: &mut Context<Self>) {
        let Some(helix) = self.helix_authed() else {
            return;
        };
        if self.follows.loading_more {
            return;
        }
        self.follows.loading = true;
        self.follows.loading_more = true;
        self.follows.error = None;
        let saved_id = self.config.user_id.clone();
        let after = self.follows.cursor.clone();
        let generation = self.follows.generation;
        cx.spawn(async move |weak, cx| {
            let result = async {
                let id = account_id(&helix, saved_id).await?;
                helix.followed_streams(&id, after.as_deref()).await
            }
            .await;
            if let Some(app) = weak.upgrade() {
                app.update(cx, |this, cx| {
                    if this.follows.generation != generation {
                        return;
                    }
                    this.follows.loading = false;
                    this.follows.loading_more = false;
                    match result {
                        Ok(page) => {
                            let first_page = after.is_none();
                            if first_page {
                                this.follows.streams = page.streams;
                            } else {
                                this.follows.streams.extend(page.streams);
                            }
                            this.follows.cursor = page.cursor;
                            this.follows.error = None;
                            if first_page {
                                this.follows.fetched_at = Some(std::time::Instant::now());
                            }
                        }
                        Err(e) => {
                            this.follows.error =
                                Some(format!("Failed to load followed channels: {e}"));
                            if after.is_none() {
                                this.follows.streams.clear();
                                this.follows.fetched_at = None;
                            }
                        }
                    }
                    this.changed(cx);
                });
            }
        })
        .detach();
    }
}

/// One live channel: its thumbnail, name, title and game.
fn render_followed_stream(
    ix: usize,
    stream: &crate::twitch::FollowedStream,
    colors: gpui_kit::component::theme::ThemeColor,
    cx: &mut Context<App>,
) -> Stateful<Div> {
    let thumb = stream
        .thumbnail_url
        .replace("{width}", "320")
        .replace("{height}", "180");
    let url = format!("https://www.twitch.tv/{}", stream.user_login);
    let login = stream.user_login.clone();
    let tip = stream.title.clone();
    let weak_app = cx.weak_entity();
    panel_row(("followed-stream", ix), &colors)
        .flex_row()
        .gap(px(10.0))
        .items_center()
        .tooltip(move |window, cx| {
            let max = f32::from(window.viewport_size().width) - 48.0;
            let tip = tip.clone();
            gpui_kit::component::tooltip::Tooltip::element(move |_, cx| {
                div()
                    .max_w(px(max.max(120.0)))
                    .text_sm()
                    .font_weight(gpui_kit::FontWeight::NORMAL)
                    .text_color(cx.theme().popover_foreground)
                    .child(tip.clone())
            })
            .build(window, cx)
        })
        .tooltip_show_delay(std::time::Duration::from_millis(1000))
        .on_click(move |event: &ClickEvent, window, cx| {
            // Shift+click opens the streamer in a new tab instead
            // of in the browser.
            if event.modifiers().shift {
                if let Some(app) = weak_app.upgrade() {
                    app.update(cx, |this, cx| {
                        this.add_live_tab(login.clone(), window, cx);
                    });
                }
            } else {
                cx.open_url(&url);
            }
        })
        .child(
            gpui::img(crate::images::cache::image_source(&thumb, cx))
                .w(px(96.0))
                .h(px(54.0))
                .rounded(px(6.0))
                .flex_none()
                .object_fit(gpui_kit::ObjectFit::Cover),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_0p5()
                .child(
                    div()
                        .text_sm()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(colors.foreground)
                        .child(stream.user_name.clone()),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(colors.foreground)
                        .truncate()
                        .child(stream.title.clone()),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(colors.muted_foreground)
                        .child(format!(
                            "{} · {} viewers",
                            stream.game_name, stream.viewer_count
                        )),
                ),
        )
}
