//! The popover listing followed channels that are live.

use gpui::prelude::FluentBuilder as _;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::*;

use super::App;

/// How long an opened follows popover reuses its list before refetching.
const FOLLOWS_FRESH: std::time::Duration = std::time::Duration::from_secs(120);

/// The followed live channels popover's list state.
#[derive(Default)]
pub(super) struct FollowsState {
    pub(super) streams: Vec<crate::twitch::FollowedStream>,
    pub(super) cursor: Option<String>,
    pub(super) loading: bool,
    pub(super) loading_more: bool,
    pub(super) error: Option<String>,
    /// When the list was last fetched (debounces reopening the popover).
    pub(super) fetched_at: Option<std::time::Instant>,
    /// Bumped on sign-out so in-flight requests are dropped.
    pub(super) generation: u64,
    pub(super) scroll: Option<gpui_kit::ScrollHandle>,
}

impl App {
    /// The followed-live-channels popover (heart icon in the tab bar). Needs a
    /// signed-in user; the list is only refetched when it is older than
    /// [`FOLLOWS_FRESH`], not on every open.
    pub(super) fn render_follows_menu(&mut self, cx: &mut Context<Self>) -> AnyElement {
        use gpui_kit::component::popover::Popover;
        let colors = cx.theme().colors;
        let logged_in = self.config.tokens.is_some();

        let weak_open = cx.weak_entity();
        let weak_more = cx.weak_entity();
        let scroll = self
            .follows
            .scroll
            .get_or_insert_with(gpui_kit::ScrollHandle::new)
            .clone();
        // Fetch the next page once the list is scrolled close to the bottom
        // (re-armed as new pages arrive). Not done while a page is in flight;
        // the completion re-renders and re-arms this check.
        let has_more = self.follows.cursor.is_some();
        if has_more && !self.follows.loading_more && !self.follows.loading {
            let scroll_obs = scroll.clone();
            let weak_app = cx.weak_entity();
            cx.defer(move |cx| {
                let Some(app) = weak_app.upgrade() else {
                    return;
                };
                let max_y = scroll_obs.max_offset().y;
                let near_bottom = max_y > px(0.0) && max_y - scroll_obs.offset().y < px(160.0);
                if near_bottom {
                    app.update(cx, |this, cx| {
                        if !this.follows.loading_more {
                            this.load_follows_page(cx);
                        }
                    });
                }
            });
        }

        let mut list = v_flex().id("follows-list").flex_1().min_h_0();
        let body: AnyElement = if self.follows.loading && self.follows.streams.is_empty() {
            div()
                .px_3()
                .py_3()
                .text_sm()
                .text_color(colors.muted_foreground)
                .child("Loading…")
                .into_any_element()
        } else if let Some(err) = &self.follows.error {
            div()
                .px_3()
                .py_3()
                .text_sm()
                .text_color(colors.danger)
                .child(err.clone())
                .into_any_element()
        } else if self.follows.streams.is_empty() {
            div()
                .px_3()
                .py_3()
                .text_sm()
                .text_color(colors.muted_foreground)
                .child("No followed channels are live.")
                .into_any_element()
        } else {
            for (ix, stream) in self.follows.streams.iter().enumerate() {
                let thumb = stream
                    .thumbnail_url
                    .replace("{width}", "320")
                    .replace("{height}", "180");
                let url = format!("https://www.twitch.tv/{}", stream.user_login);
                let login = stream.user_login.clone();
                let tip = stream.title.clone();
                let weak_app = cx.weak_entity();
                list = list.child(
                    h_flex()
                        .id(("followed-stream", ix))
                        .cursor_pointer()
                        .hover(|s| s.bg(colors.border))
                        .gap_2()
                        .px_3()
                        .py_2()
                        .items_start()
                        .border_b_1()
                        .border_color(colors.border)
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
                                        this.add_tab(login.clone(), window, cx);
                                    });
                                }
                            } else {
                                cx.open_url(&url);
                            }
                        })
                        .child(
                            gpui::img(crate::images::cache::image_source(&thumb, cx))
                                .w(px(128.0))
                                .h(px(72.0))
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
                                        .font_weight(gpui_kit::FontWeight::BOLD)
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
                                .child(div().text_xs().text_color(colors.muted_foreground).child(
                                    format!(
                                        "{} · {} viewers",
                                        stream.game_name, stream.viewer_count
                                    ),
                                )),
                        ),
                );
            }
            if self.follows.loading_more {
                list = list.child(
                    div()
                        .px_3()
                        .py_2()
                        .text_xs()
                        .text_color(colors.muted_foreground)
                        .child("Loading more…"),
                );
            }
            div()
                .id("follows-scroll")
                .flex_1()
                .min_h_0()
                .max_h(px(420.0))
                .overflow_y_scroll()
                .track_scroll(&scroll)
                .child(list)
                .into_any_element()
        };

        Popover::new("follows-popover")
            .anchor(Anchor::TopRight)
            .open(self.follows_popover_open)
            .on_open_change(move |open: &bool, _, cx| {
                if let Some(app) = weak_open.upgrade() {
                    app.update(cx, |this, cx| {
                        this.follows_popover_open = *open;
                        if *open {
                            this.refresh_follows_if_stale(cx);
                        }
                        this.changed(cx);
                    });
                }
            })
            .trigger(
                Button::new("follows")
                    .ghost()
                    .xsmall()
                    .disabled(!logged_in)
                    .icon(gpui_kit::component::Icon::new(
                        gpui_kit::assets::IconName::Heart,
                    ))
                    .tooltip(if logged_in {
                        "Followed channels"
                    } else {
                        "Sign in to see followed channels"
                    }),
            )
            .child(
                v_flex()
                    .gap_2()
                    .w(px(520.0))
                    .max_h(px(420.0))
                    .when(logged_in, |el| {
                        el.child(body)
                            .when(has_more && !self.follows.loading, |el| {
                                el.child(
                                    Button::new("follows-load-more")
                                        .xsmall()
                                        .label("Load more")
                                        .on_click(move |_, _, cx| {
                                            if let Some(app) = weak_more.upgrade() {
                                                app.update(cx, |this, cx| {
                                                    this.load_follows_page(cx)
                                                });
                                            }
                                        }),
                                )
                            })
                    }),
            )
            .into_any_element()
    }

    /// Fetches the followed-live list on popover open unless it was fetched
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
        let after = self.follows.cursor.clone();
        let generation = self.follows.generation;
        cx.spawn(async move |weak, cx| {
            let result = async {
                let me = helix
                    .current_user()
                    .await?
                    .ok_or_else(|| anyhow::anyhow!("not signed in"))?;
                helix.followed_streams(&me.id, after.as_deref()).await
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
