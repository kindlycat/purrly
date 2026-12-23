//! The cached view holding the window content, and the uncached emote overlay
//! painted above it.

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{TextareaMode, TextareaState};
use gpui_kit::component::list::ListState;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::*;

use super::App;
use super::status_bar::{auth_status_row, render_status_bar};
use crate::chat::ChatTab;
use crate::config;
use crate::ui::autocomplete::NickDelegate;

/// The cached view holding the window content: title bar, chat panel and
/// composer. GPUI reuses a cached view's last layout and paint while the view
/// is not notified, so an animation tick (which only notifies
/// [`EmoteOverlay`]) does not re-render, re-lay-out or repaint the chat rows.
///
/// It is notified when App state changes (`App::changed`) and observes the
/// entities it shows directly (the channel tabs, the theme revision, the
/// message input and the nick list).
pub struct AppBody {
    app: WeakEntity<App>,
    /// The tabs currently observed for changes (new messages, live state).
    observed_tabs: Vec<EntityId>,
    /// Subscriptions keeping the observed tabs (and their scrollers) wired to
    /// this view.
    tab_subscriptions: Vec<Subscription>,
}

thread_local! {
    /// The cached chat-body view showing the window's content (registered on
    /// every render). Image downloads notify it directly instead of refreshing
    /// the whole window, which would rebuild it and its hover listeners.
    static BODY_VIEW: std::cell::Cell<Option<gpui_kit::EntityId>> =
        const { std::cell::Cell::new(None) };
}

/// Notifies the cached chat-body view (if any) so it repaints after an image
/// download, without refreshing the whole window.
pub fn notify_body_view(cx: &mut gpui_kit::App) {
    if let Some(view) = BODY_VIEW.with(|v| v.get()) {
        cx.notify(view);
    }
}

impl AppBody {
    fn new(
        app: WeakEntity<App>,
        message_input: Entity<TextareaState>,
        nick_list: Entity<ListState<NickDelegate<TextareaMode>>>,
        cx: &mut Context<Self>,
    ) -> Self {
        // The input's and the nick list's own notifications (typing, the
        // autocomplete list) repaint the body.
        cx.observe(&message_input, |_, _, cx| cx.notify()).detach();
        cx.observe(&nick_list, |_, _, cx| cx.notify()).detach();
        // Theme changes repaint the body.
        crate::ui::theme::register_view(cx);
        Self {
            app,
            observed_tabs: Vec::new(),
            tab_subscriptions: Vec::new(),
        }
    }

    /// (Re)wires the observation of the App's tabs: a tab notifies when a new
    /// message arrives or its live state changes, and its scroller when the
    /// list is reset/remapped.
    fn observe_tabs(&mut self, tabs: Vec<Entity<ChatTab>>, cx: &mut Context<Self>) {
        let ids: Vec<EntityId> = tabs.iter().map(|tab| tab.entity_id()).collect();
        if ids == self.observed_tabs {
            return;
        }
        self.tab_subscriptions.clear();
        for tab in &tabs {
            self.tab_subscriptions
                .push(cx.observe(tab, |_, _, cx| cx.notify()));
            let scroller = tab.read(cx).scroller.clone();
            self.tab_subscriptions
                .push(cx.observe(&scroller, |_, _, cx| cx.notify()));
        }
        self.observed_tabs = ids;
    }
}

impl Render for AppBody {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        BODY_VIEW.with(|v| v.set(Some(window.current_view())));
        let Some(app) = self.app.upgrade() else {
            return div().size_full().into_any_element();
        };
        let tabs = app.read(cx).tabs.clone();
        self.observe_tabs(tabs, cx);
        // A fresh body render pass: the lines painted in it re-register their
        // animated emote atoms for the overlay.
        crate::ui::chatline::begin_emote_pass();
        // Once this frame has painted (its prepaint re-noted every visible
        // image), drop decoded images that have not been referenced for a
        // while: keeps the asset cache bounded to roughly what is on screen.
        cx.defer(crate::images::cache::evict_unseen_images);
        app.update(cx, |app, app_cx| app.render_body(window, app_cx))
            .into_any_element()
    }
}

/// The uncached view painted above the cached [`AppBody`]: it repaints the
/// animated emote atoms registered by the chat lines inside the body, paced
/// by the animation clock. The animation tick notifies this view, not the
/// body, so only the overlay re-renders.
pub struct EmoteOverlay;

impl Render for EmoteOverlay {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The emote/emoji hover tooltip card (chat lines, the message box and
        // the emote panel). It is a deferred draw one priority step above the
        // popups (the emote panel among them), so it draws over the panel,
        // which would otherwise cover a cell's tooltip. Animation ticks notify
        // this view (not the App view), so the preview keeps animating.
        let tooltip: AnyElement =
            match crate::ui::emote_tip::visible(window.viewport_size(), window, cx) {
                Some(card) => deferred(card)
                    .with_priority(gpui_kit::base::POPUP_PRIORITY + 1)
                    .into_any_element(),
                None => div().into_any_element(),
            };
        div()
            .absolute()
            .inset_0()
            .child(canvas(
                |_, _, _| {},
                |_bounds, (), window, cx| {
                    crate::ui::chatline::paint_registered_emotes(window, cx);
                },
            ))
            .child(tooltip)
    }
}

impl App {
    /// The cached content view, created on first use.
    pub(super) fn body_entity(&mut self, cx: &mut Context<Self>) -> Entity<AppBody> {
        if let Some(body) = &self.body {
            return body.clone();
        }
        let weak = cx.weak_entity();
        let message_input = self.message_input.clone();
        let nick_list = self.nick_list.clone();
        let body = cx.new(|cx| AppBody::new(weak, message_input, nick_list, cx));
        self.body = Some(body.clone());
        body
    }

    /// The emote overlay view, created on first use.
    pub(super) fn emote_overlay_entity(&mut self, cx: &mut Context<Self>) -> Entity<EmoteOverlay> {
        if let Some(overlay) = &self.emote_overlay {
            return overlay.clone();
        }
        let overlay = cx.new(|_| EmoteOverlay);
        self.emote_overlay = Some(overlay.clone());
        overlay
    }

    /// Renders the window content (title bar, chat panel, composer) without
    /// the popups: the content of the cached [`AppBody`] view. Popups and the
    /// emote overlay are drawn over it by [`App::render`].
    fn render_body(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let colors = theme.colors;

        if self.active >= self.tabs.len() {
            self.active = self.tabs.len().saturating_sub(1);
        }

        // The top strip (the tab bar when it is at the top, or the window's
        // title bar when the tabs live on a side) is the window's drag area:
        // dragging its background moves the window; double-clicking it does
        // the title bar's zoom/restore. Controls (tabs, buttons) consume
        // their press first (`default_prevented`). The strip's height is
        // measured each frame: 34 for the compact bar, more when the tabs
        // wrap onto several rows.
        let position = config::settings().tab_bar_position.clone();
        let side = match position.as_str() {
            "left" => Some(true),
            "right" => Some(false),
            _ => None,
        };

        let body: AnyElement = if let Some(tab_entity) = self.tabs.get(self.active).cloned() {
            self.render_chat_panel(&tab_entity, window, cx)
        } else if self.config.tokens.is_none() {
            // First launch (not signed in): a centred Sign in button.
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    Button::new("empty-sign-in")
                        .primary()
                        .label("Sign in")
                        .on_click(cx.listener(|this, _, _window, cx| {
                            this.account_popover_open = false;
                            this.start_auth(cx);
                        })),
                )
                .into_any_element()
        } else {
            // Signed in, no tabs: a centred "Add a channel" prompt that opens
            // the add-channel dialog.
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .id("empty-add-channel")
                        .cursor_pointer()
                        .text_color(colors.muted_foreground)
                        .hover(|el| el.text_color(colors.foreground))
                        .child("Add a channel")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_new_channel_dialog(window, cx);
                        })),
                )
                .into_any_element()
        };

        // With no channel open there is no chat to hold the status bar, but
        // signing in still has to report there.
        let body = match &self.auth_notice {
            Some(notice) if self.tabs.is_empty() => {
                let rows = vec![auth_status_row(notice)];
                v_flex()
                    .size_full()
                    .child(div().flex_1().min_h_0().child(body))
                    .children(render_status_bar(rows, colors, cx))
                    .into_any_element()
            }
            _ => body,
        };

        let content: AnyElement = match side {
            // Tabs on a side: a slim title bar on top (traffic lights, drag
            // area, app controls), then the vertical tab strip beside the
            // chat body.
            Some(left) => {
                let topbar = self.render_topbar(cx);
                let strip = self.render_side_tabs(cx);
                let main = if left {
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .child(strip)
                        .child(div().flex_1().min_w_0().h_full().child(body))
                } else {
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .child(div().flex_1().min_w_0().h_full().child(body))
                        .child(strip)
                };
                v_flex()
                    .size_full()
                    .child(topbar)
                    .child(main)
                    .into_any_element()
            }
            // Top: the tab strip doubles as the title bar.
            None => {
                // The title bar grows when the tabs wrap onto several rows;
                // the chat body takes the remaining height (its own root is
                // `size_full()`, so constrain it with `flex_1` + `min_h_0` or
                // it would overlap the taller bar).
                let titlebar = self.render_titlebar(cx);
                v_flex()
                    .size_full()
                    .child(titlebar)
                    .child(div().flex_1().min_h_0().w_full().child(body))
                    .into_any_element()
            }
        };
        content
    }
}
