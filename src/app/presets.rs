//! Settings presets, as far as they touch the chat window.

use gpui_kit::*;

use super::App;
use crate::config::{self, Config};
use crate::platform::window::set_window_always_on_top;

impl App {
    /// Toggles whether the window floats above all other windows and saves
    /// the choice in the settings.
    pub(super) fn toggle_always_on_top(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.window.always_on_top = !self.window.always_on_top;
        set_window_always_on_top(window, self.window.always_on_top);
        config::update_settings(|s| s.always_on_top = self.window.always_on_top);
        cx.notify();
    }

    /// Changes the presets and applies the resulting settings and window
    /// geometry. Use [`run_preset_op`].
    fn apply_preset_op(&mut self, op: PresetOp, window: &mut Window, cx: &mut Context<Self>) {
        // Save the geometry of the preset being left, including a move still
        // waiting for its debounce, or one never recorded with a monitor.
        self.window.save_task = None;
        let unrecorded = self
            .config
            .window
            .as_ref()
            .is_none_or(|g| g.display.is_none());
        let mut geometry = self.window.pending_geometry.take();
        if geometry.is_none()
            && unrecorded
            && let WindowBounds::Windowed(bounds) = window.window_bounds()
        {
            geometry = Some(crate::platform::window_place::current(window, bounds, cx));
        }
        if let Some(geometry) = geometry {
            self.config.window = Some(geometry);
            self.config.save();
        }

        let previous_window = self.config.window.clone();
        let grouped = config::settings().group_online_tabs;
        let saved = Config::update_presets(|config| match op {
            PresetOp::Add => config.add_preset(),
            PresetOp::Select(index) => config.switch_preset(index),
            PresetOp::Next => config.next_preset(),
            PresetOp::Previous => config.previous_preset(),
            PresetOp::Delete(index) => config.delete_preset(index),
        });
        self.config.settings = saved.settings;
        self.config.window = saved.window;
        self.config.presets = saved.presets;
        self.config.active_preset = saved.active_preset;

        self.window.always_on_top = self.config.settings.always_on_top;
        set_window_always_on_top(window, self.window.always_on_top);
        self.titlebar.side_tab_drag = None;
        if self.config.settings.group_online_tabs && !grouped {
            self.regroup_tabs(&[], cx);
        }
        // Deferred: its change callbacks update this view.
        cx.defer(crate::ui::theme::apply);

        // A fullscreen or maximized window keeps its geometry. (macOS calls
        // any window filling the screen "zoomed", so only fullscreen counts.)
        let fixed = window.is_fullscreen() || (!cfg!(target_os = "macos") && window.is_maximized());
        if self.config.window != previous_window
            && !fixed
            && let Some(geometry) = &self.config.window
        {
            self.window.ignore_bounds_until =
                Some(std::time::Instant::now() + std::time::Duration::from_millis(500));
            crate::platform::window_place::apply(geometry, window, cx);
        }
        self.changed(cx);
        cx.refresh_windows();
    }
}

/// A change to the settings presets.
#[derive(Debug, Clone, Copy)]
pub(crate) enum PresetOp {
    Add,
    Select(usize),
    Next,
    Previous,
    Delete(usize),
}

thread_local! {
    /// The chat window's view, which carries out preset operations (it owns
    /// the window geometry and the pin state).
    pub(super) static CHAT_APP: std::cell::RefCell<Option<gpui_kit::WeakEntity<App>>> =
        const { std::cell::RefCell::new(None) };
}

/// Puts the tabs of online channels first: the setting was turned on.
pub(crate) fn group_online_tabs(cx: &mut gpui_kit::App) {
    if let Some(app) = CHAT_APP.with(|app| app.borrow().as_ref().and_then(|a| a.upgrade())) {
        app.update(cx, |this, cx| this.regroup_tabs(&[], cx));
    }
}

/// Runs a preset operation once the current update has finished, then brings
/// an open settings window up to date.
pub(crate) fn run_preset_op(cx: &mut gpui_kit::App, op: PresetOp) {
    cx.defer(move |cx| {
        let Some(app) = CHAT_APP.with(|app| app.borrow().as_ref().and_then(|a| a.upgrade())) else {
            return;
        };
        let handle = app.read_with(cx, |this, _| this.window.handle);
        let _ = handle.update(cx, |_, window, cx| {
            app.update(cx, |this, cx| this.apply_preset_op(op, window, cx));
        });
        // After the deferred theme change, which the colour pickers read.
        cx.defer(crate::settings::reload_controls);
    });
}
