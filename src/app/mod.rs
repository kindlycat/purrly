//! Main window: channel bar, tabs, chat list, message input, auth panel.

mod account;
mod action_handlers;
mod archive;
mod autocomplete;
mod blocked_users;
pub mod body;
mod chat_view;
mod commands;
mod compose;
mod composer_view;
pub(crate) mod contrast;
pub mod emote_picker;
mod follows;
mod input_tokens;
mod live_events;
mod live_notice;
mod message_menu;
mod message_row;
mod moderation;
mod pasta_popup;
mod pinned_message;
mod poll;
mod prediction;
pub mod presets;
mod round_card;
mod sent_history;
mod side_panel;
mod status_bar;
mod system_notice;
mod tab_bar;
mod tabs;
mod thread;
mod update_notice;
mod whisper_notice;

use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::input::{InputEvent, InputState, TextareaMode, TextareaState};
use gpui_kit::component::list::ListState;
use gpui_kit::component::v_flex;
use gpui_kit::http_client::HttpClient;
use gpui_kit::*;

use crate::chat::{self, ChatTab};
use crate::config::{self, Config};
use crate::platform::window::{WindowCaptionButtons, main_header_height, set_window_always_on_top};
use crate::twitch::oauth;
use crate::ui::autocomplete::NickDelegate;
use crate::ui::chatline::EmoteLayer;
use account::AuthState;
use action_handlers::register_actions;
use archive::{ArchivePopup, ArchiveView, render_archive_overlay};
use body::{AppBody, EmoteOverlay};
use chat_view::{ChatHandlers, ChatRowStyles, LineRow};
use compose::Uploads;
use composer_view::render_autocomplete_popup;
use emote_picker::{EmotePicker, render_emote_panel_overlay};
use follows::FollowsState;
use live_events::LiveEvents;
use live_notice::LiveNotice;
use message_menu::{MessageMenu, render_message_menu};
use moderation::{ModPopup, render_mod_overlay};
use pasta_popup::{PastaPopup, PastaView, render_pasta_overlay};
use pinned_message::PinTimerPopup;
pub use system_notice::{
    refused as system_notifications_refused, supported as system_notifications_supported,
};
use tab_bar::{TitlebarState, popup_left, popup_right};
use thread::{THREAD_ROW_OFFSET, ThreadPopup, ThreadView, render_thread_overlay};
use update_notice::UpdateNotice;
use whisper_notice::{WhisperEmotes, WhisperNotice};

type OnCloseFn = Rc<dyn Fn(&mut Window, &mut gpui_kit::App)>;

type OnPickFn = Rc<dyn Fn(&str, &mut Window, &mut gpui_kit::App)>;

pub struct App {
    config: Config,
    http: Arc<dyn HttpClient>,
    pub(crate) tabs: Vec<Entity<ChatTab>>,
    active: usize,
    channel_input: Option<Entity<InputState>>,
    message_input: Entity<TextareaState>,
    nick_list: Entity<ListState<NickDelegate<TextareaMode>>>,
    /// Bounds of the message box in window coordinates, measured each frame;
    /// the autocomplete popup is positioned against them.
    input_bounds: Rc<std::cell::Cell<Bounds<Pixels>>>,
    /// The message row currently under the mouse (tab entity, stream
    /// index); only that row renders its hover action buttons.
    hovered_row: Option<(EntityId, usize)>,
    /// Set while the user is scrolling: the timer that ends the scroll. The
    /// hovered row's buttons stay hidden until then.
    scroll_settle: Option<gpui_kit::Task<()>>,
    /// The latest scroll movements, for the speed.
    scroll_track: crate::ui::scrolling::ScrollTrack,
    /// The glide that is being evened out, see [`Self::hold_glide_event`].
    glide: Option<crate::ui::scrolling::Glide>,
    /// Whether [`Self::next_glide_step`] will run in the next frame.
    glide_scheduled: bool,
    /// Whether the scroll event being handled is a step of the evened-out glide.
    passing_glide_step: bool,
    follows: FollowsState,
    /// The title bar and tab strips: pointer state and measurements.
    titlebar: TitlebarState,
    /// The native window: focus, pinning and the geometry waiting to be saved.
    window: WindowState,
    /// The popups and popovers that may be open over the chat.
    popups: Popups,
    /// The emote panel.
    emote_picker: EmotePicker,
    /// Image uploads.
    uploads: Uploads,
    /// Why the command in the message box could not be run, shown in the status
    /// bar until dismissed or until the text changes.
    command_error: Option<String>,
    /// The EventSub session.
    live_events: LiveEvents,
    /// The notice about a new version, while it is shown.
    update_notice: Option<UpdateNotice>,
    /// The release the user was last notified about.
    announced_update: Option<crate::updater::Release>,
    /// The channels in the notice about streams that started.
    live_notices: Vec<LiveNotice>,
    /// The notices about whispers, until the user closes them.
    whisper_notices: Vec<WhisperNotice>,
    /// The emotes in these.
    whisper_emotes: WhisperEmotes,
    /// Signing in, token refreshes and the account's emotes.
    auth: AuthState,
    /// The cached view holding the whole window content (title bar, chat list,
    /// composer). Animation ticks only notify the emote overlay, so this view's
    /// past output is reused instead of re-rendering the chat every tick.
    body: Option<Entity<AppBody>>,
    /// The uncached view that paints the animated emote atoms on top of the
    /// cached body. Notified by the animation tick.
    emote_overlay: Option<Entity<EmoteOverlay>>,
}

/// The native window: focus, pinning and the geometry waiting to be saved.
struct WindowState {
    /// Whether the window is the active (key) window.
    active: bool,
    pause_key: PauseKey,
    /// Window geometry waiting to be saved (the save is debounced while the
    /// window is being moved or resized).
    pending_geometry: Option<crate::config::WindowGeometry>,
    /// The debounce timer task for saving the window geometry.
    save_task: Option<gpui_kit::Task<()>>,
    /// Set while a preset moves the window: bounds reported until then are
    /// not saved, so a clamped or in-between position does not overwrite the
    /// preset.
    ignore_bounds_until: Option<std::time::Instant>,
    /// Handle of this chat window (the action handlers in `App::new` have no
    /// `Window` of their own and look it up through this).
    handle: AnyWindowHandle,
    /// Whether the window is pinned above all other windows (title bar pin
    /// button).
    always_on_top: bool,
}

/// The modifier that pauses the scrolling while it is held.
#[derive(Default)]
struct PauseKey {
    /// It was down when the window was left. Its release went to another window
    /// (Alt+Tab), so it counts as down here until the next key or mouse event.
    left_down: bool,
}

impl PauseKey {
    /// Whether the scrolling is paused, given whether the modifier is `down` and
    /// the window `active`.
    fn pauses(&mut self, down: bool, active: bool) -> bool {
        self.left_down = down && (self.left_down || !active);
        down && !self.left_down
    }
}

/// The popups and popovers that may be open over the chat.
struct Popups {
    /// The reply-thread popup, when open.
    thread: Option<ThreadPopup>,
    /// The mentions archive panel, when open.
    archive: Option<ArchivePopup>,
    /// The copypasta search popup (`/pasta <query>`), when open.
    pasta: Option<PastaPopup>,
    /// The menu of a message (right click), when open.
    message_menu: Option<MessageMenu>,
    /// The moderation popup (Cmd+click on a message), when open.
    moderation: Option<ModPopup>,
    /// Focus handle of the moderation popup (focused while it is open, so
    /// Esc closes it).
    moderation_focus: FocusHandle,
    /// Custom-timeout text field of the moderation popup, created while the
    /// popup is open.
    timeout_input: Option<Entity<InputState>>,
    /// The popover to choose when the pinned message is unpinned, when open.
    pin_timer: Option<PinTimerPopup>,
    /// Whether the account menu popover (person icon in the tab bar) is open.
    account_open: bool,
    /// Whether the panel with the followed live channels (heart icon) is open.
    follows_open: bool,
    /// The side panel that the last press closed, and where that press was.
    closed_by_press: Option<(side_panel::SidePanel, Point<Pixels>)>,
}

/// Applies the theme again when the system went from light to dark mode or
/// back.
fn follow_system_appearance(window: &Window, cx: &mut gpui_kit::App) {
    if crate::ui::theme::set_system_appearance(window.appearance()) {
        // Deferred: the change callbacks update the chat window's view.
        cx.defer(crate::ui::theme::apply);
        cx.defer(crate::settings::reload_controls);
    }
}

impl App {
    pub fn new(window: &mut Window, cx: &mut Context<Self>, http: Arc<dyn HttpClient>) -> Self {
        let config = Config::load();
        crate::images::preview::set_helix_auth(
            oauth::CLIENT_ID,
            config.tokens.as_ref().map(|t| t.access_token.as_str()),
        );

        // Auto-growing chat box: one row when empty, growing with the text
        // up to a cap. Enter sends. Twitch messages have no line breaks, so
        // Shift+Enter sends too (see `accept_on_enter`), and pasted text goes
        // through `compose::single_line`.
        let message_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder("Send a message…")
                .auto_grow(1, 8)
                .submit_on_enter(true)
        });

        cx.subscribe_in(
            &message_input,
            window,
            |this, _, ev: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = ev {
                    this.send_message(window, cx);
                }
            },
        )
        .detach();

        Self::watch_window(window, cx);
        Self::watch_system_notifications(cx);

        let nick_list = Self::build_nick_list(&message_input, window, cx);
        cx.subscribe_in(&message_input, window, Self::on_message_event)
            .detach();
        // Re-render when the list's rows or selection change (searches are
        // started by the delegate, Cmd+R and the key captures).
        cx.observe(&nick_list, |this, _, cx| this.changed(cx))
            .detach();

        Self::watch_emoji_catalogue(&message_input, cx);
        register_actions(cx);

        crate::ui::theme::register_view(cx);
        // The window knows the system's light or dark mode better than the app
        // does at startup: Linux reports it late.
        follow_system_appearance(window, cx);
        cx.observe_window_appearance(window, |_, window, cx| {
            follow_system_appearance(window, cx);
        })
        .detach();
        // Theme colours are read when each message row is rendered: drop the
        // chat lists' cached rows so existing messages repaint with the new
        // colours instead of only new ones.
        {
            let weak_app = cx.weak_entity();
            crate::ui::theme::on_change(move |cx| {
                if let Some(app) = weak_app.upgrade() {
                    app.update(cx, |this, cx| {
                        for tab in &this.tabs {
                            tab.update(cx, |tab, cx| tab.remeasure_rows(cx));
                        }
                    });
                }
            });
        }
        let mut app = Self {
            config,
            http,
            tabs: Vec::new(),
            active: 0,
            channel_input: None,
            message_input,
            nick_list,
            input_bounds: Rc::new(std::cell::Cell::new(Bounds::default())),
            hovered_row: None,
            scroll_settle: None,
            scroll_track: Default::default(),
            glide: None,
            glide_scheduled: false,
            passing_glide_step: false,
            follows: FollowsState::default(),
            titlebar: TitlebarState::new(),
            window: WindowState {
                active: window.is_window_active(),
                pause_key: PauseKey::default(),
                pending_geometry: None,
                save_task: None,
                ignore_bounds_until: None,
                handle: window.window_handle(),
                always_on_top: false,
            },
            popups: Popups {
                thread: None,
                archive: None,
                pasta: None,
                message_menu: None,
                moderation: None,
                moderation_focus: cx.focus_handle(),
                timeout_input: None,
                pin_timer: None,
                account_open: false,
                follows_open: false,
                closed_by_press: None,
            },
            emote_picker: EmotePicker::default(),
            uploads: Uploads::default(),
            command_error: None,
            live_events: LiveEvents::default(),
            update_notice: None,
            announced_update: None,
            live_notices: Vec::new(),
            whisper_notices: Vec::new(),
            whisper_emotes: WhisperEmotes::default(),
            auth: AuthState::default(),
            body: None,
            emote_overlay: None,
        };

        let weak = cx.weak_entity();
        crate::ui::emote_tip::set_samples(move |cx| weak.upgrade()?.read(cx).random_emote(cx));

        app.restore_tabs(window, cx);
        app.fetch_missing_login(cx);

        // EventSub session (AutoMod review, chat notifications) and live
        // checks: started at app startup in parallel with the IRC
        // connections; per-channel topics are subscribed as each tab's
        // broadcaster id becomes known.
        app.start_eventsub(cx);

        // Load the signed-in account's Twitch emotes once; they are shared by
        // every tab (and re-applied to tabs already started above).
        app.reload_account_emotes(cx);
        app.load_blocked_users(cx);

        // Silent check for a newer release; a notice pops up only
        // when one is available and not ignored.
        app.check_updates_periodically(cx);

        // Bring the window above normal windows if it was pinned when last
        // saved.
        app.window.always_on_top = config::settings().always_on_top;
        if app.window.always_on_top {
            set_window_always_on_top(window, true);
        }

        // Start with keyboard focus in the message box so the user can type
        // right away.
        app.focus_message_input(window, cx);
        app
    }

    /// Follows the window's activation, position and size.
    fn watch_window(window: &mut Window, cx: &mut Context<Self>) {
        // Re-render when the window is activated or deactivated: emote
        // animations pause while it is not focused and resume on activation.
        cx.observe_window_activation(window, |this, window, cx| {
            this.window.active = window.is_window_active();
            this.changed(cx);
        })
        .detach();

        // Remember the window's position and size (saved shortly after it
        // settles, so dragging/resizing does not write the config on every
        // frame).
        cx.observe_window_bounds(window, |this, window, cx| {
            if this
                .window
                .ignore_bounds_until
                .is_some_and(|until| std::time::Instant::now() < until)
            {
                return;
            }
            if let WindowBounds::Windowed(bounds) = window.window_bounds() {
                this.window.pending_geometry =
                    Some(crate::platform::window_place::current(window, bounds, cx));
                this.window.save_task = Some(cx.spawn(async move |weak, cx| {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(500))
                        .await;
                    cx.update(|cx| {
                        if let Some(app) = weak.upgrade() {
                            app.update(cx, |this, _| {
                                if let Some(geometry) = this.window.pending_geometry.take() {
                                    this.config.window = Some(geometry);
                                    this.config.save();
                                }
                            });
                        }
                    });
                }));
            }
        })
        .detach();
    }

    /// Holds back the scroller updates while the pause modifier is down.
    fn hold_scrolling_while_modifier_down(&mut self, window: &Window, cx: &mut Context<Self>) {
        // Auto-scrolling to new messages pauses while Option or Cmd is held
        // down: while held the scroller updates are held back, and they are
        // applied (resuming tail following) once the modifier is released.
        // `on_modifiers_changed` in `render` re-renders the app as the
        // modifier is pressed and released, so this sees each change.
        let down = {
            let m = window.modifiers();
            match config::settings().pause_scroll_modifier.as_str() {
                "cmd" => m.platform,
                "control" => m.control,
                "shift" => m.shift,
                _ => m.alt,
            }
        };
        let active = window.is_window_active();
        let modifiers_held = self.window.pause_key.pauses(down, active);
        chat::set_autoscroll_suppressed(modifiers_held);
        if !modifiers_held && self.tabs.iter().any(|tab| tab.read(cx).scroller_stale()) {
            for tab in self.tabs.clone() {
                tab.update(cx, |tab, cx| tab.flush_scroller(cx));
            }
        }
    }

    /// Whether Esc has something to close: an overlay, or an active reply.
    fn overlay_open(&self, cx: &gpui_kit::App) -> bool {
        self.emote_picker.open
            || self.popups.message_menu.is_some()
            || self.popups.moderation.is_some()
            || self.popups.pin_timer.is_some()
            || self.side_panel_open()
            || self.popups.pasta.is_some()
            || self
                .tabs
                .get(self.active)
                .is_some_and(|tab| tab.read(cx).reply_target.is_some())
    }

    /// Notifies the views showing App state: the cached content view and, in
    /// turn (as its ancestor), App itself.
    fn changed(&mut self, cx: &mut Context<Self>) {
        if let Some(body) = &self.body {
            body.update(cx, |_, cx| cx.notify());
        } else {
            cx.notify();
        }
    }
}

impl Render for App {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.hold_scrolling_while_modifier_down(window, cx);
        self.place_traffic_lights(window, cx);
        let colors = cx.theme().colors;

        if self.active >= self.tabs.len() {
            self.active = self.tabs.len().saturating_sub(1);
        }

        // The cached content view: reused on animation ticks (which only
        // notify the emote overlay), re-rendered when App state changes
        // (`App::changed`) or an observed entity notifies.
        let body = self.body_entity(cx);
        let overlay = self.emote_overlay_entity(cx);

        crate::images::decoded::begin_frame();
        if !self.emote_picker.open {
            // Lets go of the images of the closed panel.
            crate::images::decoded::panel_closed();
            crate::ui::chatline::begin_emote_pass(EmoteLayer::Panel);
        }

        // Popups sit above the emote overlay (so the overlay cannot paint
        // over their backdrops) and are not cached: they are only shown while
        // open, and an animation tick re-renders them cheaply.
        let popups = self.render_popups(window, cx);

        let tab_bar_height = self.titlebar.height.clone();
        let click_height = tab_bar_height.clone();
        let weak_app = cx.weak_entity();
        let mut root = v_flex()
            .id("app-root")
            .key_context(crate::settings::APP_KEY_CONTEXT)
            .on_modifiers_changed(cx.listener(|this, _: &ModifiersChangedEvent, _window, cx| {
                // Re-render so the auto-scroll pause (read from the
                // window's modifiers in `render`) follows the modifier
                // being pressed and released. A modifier press alone
                // changes no app state, so nothing else would trigger it.
                this.changed(cx);
            }))
            .relative()
            .size_full()
            .text_color(colors.foreground)
            .bg(crate::ui::style::content_bg(&colors));
        if self.overlay_open(cx) {
            root = root.capture_action(cx.listener(
                |this, _: &gpui_kit::base::input::Escape, window, cx| {
                    this.close_topmost_overlay(window, cx);
                    cx.stop_propagation();
                },
            ));
        }
        root.on_click(cx.listener(move |this, event: &ClickEvent, window, _cx| {
            // Only the title bar's background zooms: a control under the
            // pointer consumed the press (`should_move` is set
            // on mouse-down from the same check), so double-clicking a
            // button or a tab does not maximise the window.
            if event.click_count() >= 2
                && this.titlebar.should_move
                && event.position().y <= px(click_height.get())
                && !window.default_prevented()
            {
                window.titlebar_double_click();
            }
        }))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, event: &MouseDownEvent, window, _cx| {
                // Windows moves the window natively from the caption hit-test
                // (`WindowControlArea::Drag`), so only the other platforms use
                // the manual move below.
                if cfg!(target_os = "windows") {
                    return;
                }
                // Controls (tabs, buttons) consume their press first.
                this.titlebar.should_move =
                    event.position.y <= px(tab_bar_height.get()) && !window.default_prevented();
            }),
        )
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(|this, _, _, cx| this.end_titlebar_drag(cx)),
        )
        .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
            this.drag_titlebar(event, window, cx)
        }))
        // Before the body, and in the capture phase: the message scroller
        // handles scroll events too and may stop them. The same goes for
        // the pointer leaving the window and coming back.
        .child(
            canvas(
                |_, _, _| {},
                move |_, (), window, _| {
                    let weak = weak_app.clone();
                    window.on_mouse_event(move |_: &MouseExitEvent, phase, _, cx| {
                        if phase == DispatchPhase::Capture
                            && let Some(app) = weak.upgrade()
                        {
                            app.update(cx, |this, cx| this.set_pointer_outside(true, cx));
                        }
                    });
                    let weak = weak_app.clone();
                    window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                        if phase == DispatchPhase::Capture
                            && let Some(app) = weak.upgrade()
                        {
                            // A drag keeps reporting moves outside the window.
                            let inside = Bounds::new(Point::default(), window.viewport_size())
                                .contains(&event.position);
                            app.update(cx, |this, cx| this.set_pointer_outside(!inside, cx));
                        }
                    });
                    window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                        if phase != DispatchPhase::Capture {
                            return;
                        }
                        let Some(app) = weak_app.upgrade() else {
                            return;
                        };
                        if app.update(cx, |this, cx| this.hold_glide_event(event, window, cx)) {
                            cx.stop_propagation();
                            return;
                        }
                        let delta = event.delta.pixel_delta(window.line_height());
                        if !delta.y.is_zero() {
                            app.update(cx, |this, cx| this.note_scroll(delta.y, cx));
                        }
                    });
                },
            )
            .absolute()
            .size_0(),
        )
        .child(body.cached(StyleRefinement::default().size_full()))
        // The caption buttons are drawn outside the cached body: when the
        // body is reused from the previous frame, the control hitboxes it
        // painted would not be recorded for the new frame, and Windows's
        // caption hit-test (which asks for the hitbox under the pointer at
        // `WM_NCHITTEST`) would stop finding the buttons. Keeping them in
        // the always-built window root keeps their hitboxes fresh every
        // frame.
        .child(
            div()
                .absolute()
                .top_0()
                .right_0()
                .h(px(main_header_height()))
                .child(WindowCaptionButtons::default()),
        )
        .child(overlay)
        .children(popups)
    }
}

impl App {
    fn autocomplete_visible(&self, window: &Window, cx: &gpui_kit::App) -> bool {
        self.can_write(cx)
            && self.message_input.focus_handle(cx).is_focused(window)
            && self.nick_list.read(cx).delegate().visible_count(cx) > 0
    }

    /// The popups drawn over the chat body and the emote overlay: the notices,
    /// the followed channels, the autocomplete list, the reply thread, the
    /// mentions archive, the copypasta search, the moderation popup and the times
    /// to unpin a message.
    fn render_popups(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let colors = cx.theme().colors;
        let styles = ChatRowStyles::new(colors);
        let mut popups: Vec<AnyElement> = Vec::new();
        // These need no open tab. The side panels open over the notices.
        popups.extend(self.render_notices(window, cx));
        popups.extend(self.render_whisper_autocomplete(window, cx));
        popups.extend(self.render_follows_overlay(cx));
        let Some(tab_entity) = self.tabs.get(self.active).cloned() else {
            return popups;
        };
        let hovered_row = self.shown_hovered_row(tab_entity.entity_id());
        if self.autocomplete_visible(window, cx) {
            popups.push(render_autocomplete_popup(
                self.nick_list.clone(),
                self.input_bounds.clone(),
                gpui_kit::base::Placement::Top,
                cx,
            ));
        }
        if let Some(popup) = render_emote_panel_overlay(self, window, colors, cx) {
            popups.push(popup);
        }
        if let Some(popup) = self.render_pin_timer(&tab_entity, cx) {
            popups.push(popup);
        }
        if let Some(menu) = &self.popups.message_menu {
            popups.push(render_message_menu(menu));
        }
        let has_overlays = self.popups.thread.is_some()
            || self.popups.archive.is_some()
            || self.popups.pasta.is_some()
            || self.popups.moderation.is_some();
        if !has_overlays {
            return popups;
        }
        let thread = self
            .popups
            .thread
            .as_ref()
            .filter(|t| t.channel == tab_entity.read(cx).login)
            .map(|t| {
                let tab = tab_entity.read(cx);
                let rows = t.rows.get(tab.version, || {
                    let lines = tab.thread_lines(&t.thread_id).into_iter().enumerate();
                    let row = |(ix, line)| LineRow::new(line, THREAD_ROW_OFFSET + ix);
                    lines.map(row).collect()
                });
                ThreadView {
                    rows,
                    scroll: t.scroll.clone(),
                }
            });
        let user_colors = tab_entity.read(cx).user_colors.clone();
        let archive = self.popups.archive.as_ref().map(|a| ArchiveView {
            rows: a
                .rows
                .get(self.tab_versions(cx), || self.mention_archive_rows(cx)),
            user_colors: user_colors.clone(),
            scroll: a.scroll.clone(),
        });
        let pasta = self.popups.pasta.as_ref().map(|p| PastaView {
            query: p.query.clone(),
            items: p.items.clone(),
            loading: p.loading,
            error: p.error.clone(),
            scroll: p.scroll.clone(),
        });
        let handlers = ChatHandlers::new(tab_entity.clone(), self.config.tokens.is_some(), cx);
        if let Some(popup) =
            render_thread_overlay(thread, hovered_row, &handlers, styles, &user_colors, cx)
        {
            popups.push(popup);
        }
        if let Some(popup) = render_archive_overlay(archive, styles, cx) {
            popups.push(popup);
        }
        if let Some(popup) = render_pasta_overlay(pasta, colors, cx) {
            popups.push(popup);
        }
        if let Some(popup) = render_mod_overlay(
            self.popups.moderation.clone(),
            &self.popups.moderation_focus,
            self.popups.timeout_input.as_ref(),
            colors,
            cx,
        ) {
            popups.push(popup);
        }
        popups
    }

    /// The notices about an update, whispers and started streams, one below the
    /// other where the settings say.
    fn render_notices(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let update = self.render_update_notice(cx);
        let whispers = self.render_whisper_notices(window, cx);
        let live = self.render_live_notice(cx);
        if update.is_none() && whispers.is_none() && live.is_none() {
            return None;
        }
        let settings = config::settings();
        let at_bottom = settings.notifications_at_bottom();
        let window_height = window.viewport_size().height;
        let top = px(main_header_height());
        let bottom = if at_bottom {
            self.notices_bottom(window_height)
        } else {
            px(0.0)
        };
        let max_height = (window_height * 0.7).min(window_height - top - bottom);
        let column = v_flex()
            .w(px(376.0))
            .max_h(max_height.max(px(0.0)))
            .gap(px(8.0))
            .children(update)
            .children(whispers)
            .children(live);
        // Only places the column: clicks beside it reach the chat.
        let area = div()
            .absolute()
            .left(popup_left())
            .right(popup_right())
            .flex()
            .child(column);
        let area = match settings.notification_position.as_str() {
            "top_left" | "bottom_left" => area.justify_start(),
            "top_center" | "bottom_center" => area.justify_center(),
            _ => area.justify_end(),
        };
        let area = if at_bottom {
            area.bottom(bottom)
        } else {
            area.top(top)
        };
        Some(area.into_any_element())
    }

    /// Distance of notices at the bottom from the bottom of the window: above
    /// the message box, if a channel is open.
    fn notices_bottom(&self, window_height: Pixels) -> Pixels {
        let input = self.input_bounds.get();
        // Not measured before the first frame.
        if self.tabs.is_empty() || input.size.height <= px(0.0) {
            return px(crate::ui::style::EDGE);
        }
        window_height - input.top() + px(8.0)
    }

    /// Esc: closes the topmost overlay, or cancels an active reply.
    fn close_topmost_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.emote_picker.open {
            self.close_emote_panel(window, cx);
        } else if self.popups.message_menu.is_some() {
            self.close_message_menu(window, cx);
        } else if self.popups.moderation.is_some() {
            self.close_mod_popup(window, cx);
        } else if self.popups.pin_timer.is_some() {
            self.close_pin_timer(window, cx);
        } else if self.popups.pasta.is_some() {
            self.close_pasta(cx);
        } else if self.side_panel_open() {
            self.close_side_panels(cx);
        } else {
            self.cancel_reply(cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::PauseKey;

    #[test]
    fn a_modifier_released_in_another_window_does_not_pause() {
        let mut key = PauseKey::default();
        assert!(key.pauses(true, true));
        // Alt+Tab away: the release is not seen.
        assert!(!key.pauses(true, false));
        // Back, before and after the next event that tells the modifiers.
        assert!(!key.pauses(true, true));
        assert!(!key.pauses(false, true));
        assert!(key.pauses(true, true));
    }
}
