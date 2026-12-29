//! The settings window: a sidebar with sections (Appearance, Chat, Shortcuts)
//! and their controls. Every change is saved to the config file immediately
//! and repaints the chat windows.

mod about;
mod appearance;
mod chat;
mod emotes;
mod layout;
mod notifications;
mod presets;
mod search;
mod shortcuts;
mod theme;

pub use shortcuts::{APP_KEY_CONTEXT, VIEWER_KEY_CONTEXT, init_shortcuts};

use gpui::prelude::FluentBuilder as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Icon;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::color_picker::{ColorPickerEvent, ColorPickerState};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::slider::{SliderEvent, SliderState};
use gpui_kit::component::theme::ThemeColor;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::*;

use crate::config::{self, Field, Settings, SoundEvent};
use crate::platform::window::{HEADER_HEIGHT, WindowCaptionButtons, traffic_light_position};
use layout::Card;
use search::Query;
use shortcuts::{Shortcut, bind_shortcuts};
use theme::theme_slot_color;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Appearance,
    Chat,
    Notifications,
    Theme,
    Emotes,
    Shortcuts,
    Presets,
    About,
}

impl Section {
    /// The sidebar's entries, with a gap between the groups.
    const GROUPS: [&'static [Section]; 4] = [
        &[Section::Appearance, Section::Theme],
        &[
            Section::Chat,
            Section::Notifications,
            Section::Emotes,
            Section::Shortcuts,
        ],
        &[Section::Presets],
        &[Section::About],
    ];

    fn label(self) -> &'static str {
        match self {
            Section::Appearance => "Appearance",
            Section::Chat => "Chat",
            Section::Notifications => "Notifications",
            Section::Theme => "Theme",
            Section::Emotes => "Emotes",
            Section::Shortcuts => "Shortcuts",
            Section::Presets => "Presets",
            Section::About => "About",
        }
    }

    /// The icon in the sidebar, and the colour of the square behind it.
    fn icon(self, colors: &ThemeColor) -> (IconName, Hsla) {
        match self {
            Section::Appearance => (IconName::Palette, colors.blue),
            Section::Theme => (IconName::SwatchBook, colors.magenta),
            Section::Chat => (IconName::MessageSquare, colors.green),
            Section::Notifications => (IconName::Bell, colors.red),
            Section::Emotes => (IconName::FaceSlightlySmiling, colors.yellow),
            // Peach and Teal in the theme file.
            Section::Shortcuts => (IconName::Keyboard, colors.yellow_light),
            Section::Presets => (IconName::Copy, colors.green_light),
            Section::About => (IconName::Info, colors.muted_foreground),
        }
    }
}

pub struct SettingsWindow {
    focus: FocusHandle,
    section: Section,
    search: Entity<InputState>,
    search_scroll: ScrollHandle,
    controls: Controls,
    /// The error about a file picked as a custom sound (unreadable or
    /// undecodable), and what the sound was for.
    sound_error: Option<(SoundEvent, String)>,
    /// The sound under the pointer in a menu (`None`: the custom one), and the
    /// task that plays it.
    hovered_sound: Option<(Option<&'static str>, Task<()>)>,
    /// Whether system notifications are turned on, but the system was told not
    /// to show them.
    notifications_refused: bool,
    /// Which shortcut (if any) is waiting for a key combination to be pressed.
    capturing: Option<Shortcut>,
    /// The keys just pressed for it, which are needed for editing text.
    refused_keys: Option<String>,
    /// Set on a header-bar press until the pointer moves: dragging the
    /// custom title bar moves the window.
    titlebar_should_move: bool,
    /// Auto-updater state shown in the About section.
    update: crate::updater::UpdateState,
}

/// The stateful widgets. They hold their own values, so they are rebuilt when
/// a preset changes the settings underneath them.
struct Controls {
    mention_picker: Entity<ColorPickerState>,
    own_picker: Entity<ColorPickerState>,
    /// By the number of the [`SoundEvent`].
    sound_volumes: [Entity<SliderState>; SoundEvent::ALL.len()],
    scrollback_input: Entity<InputState>,
    /// Applies the limit typed into `scrollback_input` after a pause.
    scrollback_task: Option<Task<()>>,
    preview_max_input: Entity<InputState>,
    proxy_input: Entity<InputState>,
    /// Applies the address typed into `proxy_input` after a pause.
    proxy_task: Option<Task<()>>,
    /// One colour picker per theme slot: (slot key, label, picker).
    theme_pickers: Vec<(&'static str, &'static str, Entity<ColorPickerState>)>,
    /// One name field per preset.
    preset_inputs: Vec<Entity<InputState>>,
    /// Index of the preset in use.
    active_preset: usize,
}

thread_local! {
    /// The handle of the open settings window, if any. Clicking the settings
    /// button while it is open focuses that window instead of opening a
    /// second one.
    static SETTINGS_WINDOW: std::cell::RefCell<Option<(AnyWindowHandle, WeakEntity<SettingsWindow>)>> =
        const { std::cell::RefCell::new(None) };
    /// Whether that window is about to appear.
    static OPENING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Opens the settings window, or focuses the one that is already open.
pub fn open(cx: &mut App) {
    // An open settings window is activated (brought to the front) rather
    // than opening another one. `update` fails once the window is closed.
    if let Some((handle, _)) = SETTINGS_WINDOW.with(|w| w.borrow().clone())
        && handle
            .update(cx, |_, window, _| window.activate_window())
            .is_ok()
    {
        return;
    }
    if OPENING.replace(true) {
        return;
    }
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(820.0), px(600.0)),
            cx,
        ))),
        // No title bar: the sidebar reaches the top of the window, with the
        // traffic lights floating over it.
        titlebar: Some(TitlebarOptions {
            title: Some("Settings".into()),
            appears_transparent: true,
            traffic_light_position: Some(traffic_light_position(HEADER_HEIGHT)),
        }),
        app_owns_titlebar_drag: true,
        // The same on Linux, where it needs asking for.
        window_decorations: Some(WindowDecorations::Client),
        // Narrower, the controls would no longer fit next to their labels.
        window_min_size: Some(size(px(680.0), px(400.0))),
        focus: true,
        show: true,
        ..Default::default()
    };
    let task = gpui_kit::open_window(options, cx, move |window, cx| {
        cx.new(|cx| SettingsWindow::new(window, cx))
    });
    cx.spawn(async move |cx| {
        if let Ok((handle, view)) = task.await {
            // Follow the main window's pin state so the settings window is
            // not buried under a pinned chat window.
            cx.update(|cx| {
                let on_top = config::settings().always_on_top;
                let _ = handle.update(cx, |_, window, _| {
                    if on_top {
                        crate::platform::window::set_window_always_on_top(window, true);
                    }
                });
            });
            SETTINGS_WINDOW.with(|w| *w.borrow_mut() = Some((handle, view.downgrade())));
        }
        OPENING.set(false);
    })
    .detach();
}

/// Brings an open settings window in line with settings that changed all at
/// once: another preset or theme.
pub fn reload_controls(cx: &mut App) {
    let Some((handle, view)) = SETTINGS_WINDOW.with(|w| w.borrow().clone()) else {
        return;
    };
    let _ = handle.update(cx, |_, window, cx| {
        crate::platform::window::set_window_always_on_top(window, config::settings().always_on_top);
        let Some(view) = view.upgrade() else {
            return;
        };
        view.update(cx, |this, cx| {
            this.rebuild_controls(window, cx);
        });
    });
}

/// Applies what was just typed into an open settings window: another preset is
/// about to replace the settings it belongs to.
pub fn apply_typed(cx: &mut App) {
    let view = SETTINGS_WINDOW.with(|w| w.borrow().as_ref().and_then(|(_, view)| view.upgrade()));
    if let Some(view) = view {
        view.update(cx, |this, cx| this.apply_typed(cx));
    }
}

/// How long after the last key a typed proxy address or scrollback limit is
/// applied.
const TYPING_DELAY: std::time::Duration = std::time::Duration::from_secs(1);

impl Controls {
    fn new(window: &mut Window, cx: &mut Context<SettingsWindow>) -> Self {
        let settings = config::settings();
        let colors = crate::ui::theme::configured_colors(cx);
        let mention = crate::ui::theme::mention_color(&settings, &colors);
        let own = crate::ui::theme::own_color(&settings, &colors);
        let mention_picker = cx.new(|cx| ColorPickerState::new(window, cx).default_value(mention));
        let own_picker = cx.new(|cx| ColorPickerState::new(window, cx).default_value(own));
        cx.subscribe(&mention_picker, |this, _, event: &ColorPickerEvent, cx| {
            if let ColorPickerEvent::Change(Some(color)) = event {
                this.update_settings(cx, |s| s.mention_color = config::hex_color(*color));
            }
            cx.notify();
        })
        .detach();
        cx.subscribe(&own_picker, |this, _, event: &ColorPickerEvent, cx| {
            if let ColorPickerEvent::Change(Some(color)) = event {
                this.update_settings(cx, |s| s.own_color = config::hex_color(*color));
            }
            cx.notify();
        })
        .detach();

        let sound_volumes = SoundEvent::ALL.map(|event| {
            let field = event.fields().volume;
            let volume = *field(&mut (*settings).clone());
            let slider = cx.new(|_| {
                SliderState::new()
                    .min(0.0)
                    .max(100.0)
                    .step(1.0)
                    .default_value(volume.clamp(0.0, 1.0) * 100.0)
            });
            cx.subscribe(&slider, move |this, _, event: &SliderEvent, cx| {
                if let SliderEvent::Change(value) = event {
                    let volume = (value.end() / 100.0).clamp(0.0, 1.0);
                    let current = *field(&mut (*config::settings()).clone());
                    if (volume - current).abs() > f32::EPSILON {
                        this.update_settings(cx, |s| *field(s) = volume);
                    }
                }
            })
            .detach();
            slider
        });

        let scrollback = config::settings().scrollback_lines.to_string();
        let scrollback_input = cx.new(|cx| InputState::new(window, cx).placeholder("1000"));
        scrollback_input.update(cx, |state, cx| {
            state.set_value(scrollback, window, cx);
        });
        cx.subscribe_in(
            &scrollback_input,
            window,
            |this, _, event: &InputEvent, _window, cx| match event {
                InputEvent::Change => {
                    // Not with every digit: the start of a larger number is a
                    // smaller limit, which would drop messages.
                    this.controls.scrollback_task = Some(cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(TYPING_DELAY).await;
                        let _ = this.update(cx, |this, cx| {
                            this.apply_scrollback(cx);
                            cx.notify();
                        });
                    }));
                }
                InputEvent::PressEnter { .. } | InputEvent::Blur => {
                    this.controls.scrollback_task = None;
                    this.apply_scrollback(cx);
                    cx.notify();
                }
                _ => {}
            },
        )
        .detach();

        let preview_max = config::settings().preview_max_mb.to_string();
        let preview_max_input = cx.new(|cx| InputState::new(window, cx).placeholder("10"));
        preview_max_input.update(cx, |state, cx| {
            state.set_value(preview_max, window, cx);
        });
        cx.subscribe_in(
            &preview_max_input,
            window,
            |this, input, event: &InputEvent, _window, cx| {
                if let InputEvent::Change = event {
                    let text = input.read(cx).value().to_string();
                    this.set_preview_max(&text, cx);
                }
            },
        )
        .detach();

        let proxy_url = config::settings().proxy_url.clone();
        let proxy_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(crate::net::proxy::DEFAULT_URL));
        proxy_input.update(cx, |state, cx| {
            state.set_value(proxy_url, window, cx);
        });
        cx.subscribe_in(
            &proxy_input,
            window,
            |this, _, event: &InputEvent, _window, cx| {
                if let InputEvent::Change = event {
                    // Not with every letter: requests would go to the hosts
                    // that a half-typed address names.
                    this.controls.proxy_task = Some(cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(TYPING_DELAY).await;
                        let _ = this.update(cx, |this, cx| {
                            this.apply_proxy_address(cx);
                            cx.notify();
                        });
                    }));
                }
            },
        )
        .detach();

        // Theme colour pickers: each starts at the override when set, else
        // the theme's current colour.
        let mut overrides = config::settings().theme.clone();
        let theme_pickers = overrides
            .slots_mut()
            .into_iter()
            .map(|(slot, label, value)| {
                let color = value
                    .as_deref()
                    .and_then(config::parse_hex_color)
                    .unwrap_or_else(|| theme_slot_color(colors, slot));
                let picker = cx.new(|cx| ColorPickerState::new(window, cx).default_value(color));
                let slot: &'static str = slot;
                cx.subscribe(&picker, move |this, _, event: &ColorPickerEvent, cx| {
                    if let ColorPickerEvent::Change(Some(color)) = event {
                        this.update_settings(cx, |s| {
                            s.theme.set(slot, Some(config::hex_color(*color)))
                        });
                    }
                    cx.notify();
                })
                .detach();
                (slot, label, picker)
            })
            .collect();

        let (presets, active_preset) = config::presets();
        let preset_inputs = presets
            .into_iter()
            .enumerate()
            .map(|(index, preset)| {
                let input = cx.new(|cx| InputState::new(window, cx).placeholder("Preset name"));
                input.update(cx, |state, cx| state.set_value(preset.name, window, cx));
                cx.subscribe_in(
                    &input,
                    window,
                    move |_, input, event: &InputEvent, _, cx| {
                        if let InputEvent::Change = event {
                            let name = input.read(cx).value().to_string();
                            config::rename_preset(index, &name);
                        }
                    },
                )
                .detach();
                input
            })
            .collect();

        Self {
            mention_picker,
            own_picker,
            sound_volumes,
            scrollback_input,
            scrollback_task: None,
            preview_max_input,
            proxy_input,
            proxy_task: None,
            theme_pickers,
            preset_inputs,
            active_preset,
        }
    }
}

impl SettingsWindow {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let controls = Controls::new(window, cx);
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        crate::ui::theme::register_view(cx);
        let search = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Search")
                .clean_on_escape()
        });
        cx.subscribe(&search, |this, _, event: &InputEvent, cx| {
            match event {
                InputEvent::Change => this.search_scroll.set_offset(Point::default()),
                // What is typed now is not a shortcut to record.
                InputEvent::Focus => this.capturing = None,
                _ => return,
            }
            cx.notify();
        })
        .detach();
        // The user may come back from allowing them in the system settings.
        cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.check_notifications(cx);
            }
        })
        .detach();
        // The window may be closed before what was typed is applied.
        cx.on_release(|this, cx| {
            this.apply_proxy_address(cx);
            this.apply_scrollback(cx);
        })
        .detach();
        Self {
            focus,
            section: Section::Appearance,
            search,
            search_scroll: ScrollHandle::new(),
            controls,
            sound_error: None,
            hovered_sound: None,
            notifications_refused: false,
            capturing: None,
            refused_keys: None,
            titlebar_should_move: false,
            update: crate::updater::UpdateState::Idle,
        }
    }

    /// Makes the stateful widgets show settings that were not changed through
    /// them.
    fn rebuild_controls(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.apply_typed(cx);
        self.controls = Controls::new(window, cx);
        self.sound_error = None;
        // The focused field may be one that was just replaced.
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// Applies what was typed in the last moment without waiting any longer.
    fn apply_typed(&mut self, cx: &App) {
        if self.controls.proxy_task.take().is_some() {
            self.apply_proxy_address(cx);
        }
        if self.controls.scrollback_task.take().is_some() {
            self.apply_scrollback(cx);
        }
    }

    /// Uses the proxy address in the text field from now on.
    fn apply_proxy_address(&self, cx: &App) {
        let address = self.controls.proxy_input.read(cx).value().to_string();
        if address != config::settings().proxy_url {
            config::update_settings(|s| s.proxy_url = address);
            config::settings().apply_proxy();
        }
    }

    /// Applies `f` to the persisted settings and repaints the chat windows.
    fn update_settings(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut Settings)) {
        let shortcuts = |s: &Settings| {
            [
                s.shortcut_reply.clone(),
                s.shortcut_mentions.clone(),
                s.shortcut_emotes.clone(),
                s.shortcut_sent.clone(),
                s.shortcut_open_stream.clone(),
                s.shortcut_resync.clone(),
                s.shortcut_pin.clone(),
                s.shortcut_settings.clone(),
                s.shortcut_next_preset.clone(),
                s.shortcut_previous_preset.clone(),
                s.shortcut_tab.clone(),
            ]
        };
        let before = config::settings();
        config::update_settings(f);
        let after = config::settings();
        if before.system_notifications != after.system_notifications {
            self.check_notifications(cx);
        }
        if shortcuts(&before) != shortcuts(&after) {
            // Rebind the configurable shortcuts (deferred: the keymap cannot
            // be borrowed while an element is dispatching this event).
            let cx_app: &mut App = cx;
            cx_app.defer(bind_shortcuts);
        }
        if after.group_online_tabs && !before.group_online_tabs {
            let cx_app: &mut App = cx;
            cx_app.defer(crate::app::presets::group_online_tabs);
        }
        let new_flavor = before.flavor != after.flavor;
        if new_flavor || before.theme != after.theme || before.font_family != after.font_family {
            let cx_app: &mut App = cx;
            cx_app.defer(crate::ui::theme::apply);
        }
        if new_flavor {
            // The colour pickers show the new theme's colours.
            let cx_app: &mut App = cx;
            cx_app.defer(reload_controls);
        }
        after.apply_proxy();
        // Re-render this window (controls are controlled: they show the
        // values read back from the settings) and the chat windows.
        cx.notify();
        cx.refresh_windows();
    }

    /// The cards of a page.
    fn page(&self, section: Section, cx: &mut Context<Self>) -> Vec<Card> {
        match section {
            Section::Appearance => self.render_appearance(cx),
            Section::Chat => self.render_chat(cx),
            Section::Notifications => self.render_notifications(cx),
            Section::Theme => self.render_theme(cx),
            Section::Emotes => self.render_emotes(cx),
            Section::Shortcuts => self.render_shortcuts(cx),
            Section::Presets => self.render_presets(),
            Section::About => self.render_about(cx),
        }
    }

    /// The settings of all pages that `query` finds. They work like on their
    /// own page.
    fn render_search(&self, query: &Query, cx: &mut Context<Self>) -> AnyElement {
        let sections = Section::GROUPS.into_iter().flatten();
        let found: Vec<Card> = sections
            .flat_map(|section| {
                let cards = self.page(*section, cx).into_iter();
                cards.filter_map(|card| card.search(section.label(), query))
            })
            .collect();
        if found.is_empty() {
            return div()
                .px(layout::ROW_INSET)
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(format!(
                    "No settings match \"{}\"",
                    self.search.read(cx).value().trim()
                ))
                .into_any_element();
        }
        layout::cards(found).into_any_element()
    }

    fn render_sidebar(&self, searching: bool, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme().colors;
        let item = |section: Section| {
            let active = !searching && self.section == section;
            let label = section.label();
            let (icon, square) = section.icon(&colors);
            // A light theme's crust is too close to its yellow and orange.
            let icon_color = if colors.background.l > 0.5 {
                gpui::white()
            } else {
                crate::ui::style::crust(&colors)
            };
            h_flex()
                .id(ElementId::Name(format!("settings-nav-{label}").into()))
                .w_full()
                .gap_2()
                .items_center()
                .h(px(30.0))
                .px(px(10.0))
                .rounded(px(8.0))
                .text_sm()
                .when(active, |el| {
                    el.bg(crate::ui::style::selected_bg(&colors))
                        .font_weight(FontWeight::SEMIBOLD)
                })
                .when(!active, |el| {
                    el.hover(|s| s.bg(colors.secondary.opacity(0.3)))
                })
                .child(
                    h_flex()
                        .size(px(20.0))
                        .flex_shrink_0()
                        .items_center()
                        .justify_center()
                        .rounded(px(5.0))
                        .bg(square)
                        .text_color(icon_color)
                        .child(Icon::new(icon).size(px(13.0))),
                )
                .child(label)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.section = section;
                    // The field that was recording a shortcut is gone.
                    this.capturing = None;
                    this.search
                        .update(cx, |input, cx| input.set_value("", window, cx));
                    cx.notify();
                }))
        };
        v_flex()
            .w(px(214.0))
            .flex_shrink_0()
            .h_full()
            .border_r_1()
            .border_color(crate::ui::style::line(&colors))
            .bg(colors.background)
            .child(
                crate::platform::window::window_drag_area()
                    .w_full()
                    .h(px(HEADER_HEIGHT))
                    .flex_shrink_0(),
            )
            .child(
                v_flex()
                    .px(px(10.0))
                    .gap_4()
                    .child(
                        crate::ui::style::search_field(&self.search, &colors)
                            .aria_label("Search settings"),
                    )
                    .children(Section::GROUPS.map(|group| {
                        v_flex()
                            .gap(px(2.0))
                            .children(group.iter().map(|section| item(*section)))
                    })),
            )
            .into_any_element()
    }
}

fn default_value<T: Clone>(field: Field<T>) -> T {
    field(&mut Settings::default()).clone()
}

/// The value of a setting when it is not the default one.
fn changed_value<T: Clone + PartialEq>(settings: &Settings, field: Field<T>) -> Option<T> {
    let value = field(&mut settings.clone()).clone();
    (value != default_value(field)).then_some(value)
}

/// The button that takes a changed setting back to its default.
fn undo_button(id: &str) -> Button {
    Button::new(ElementId::Name(format!("reset-{id}").into()))
        .ghost()
        .xsmall()
        .icon(Icon::new(IconName::Undo2))
        .tooltip("Reset to default")
}

/// An [`undo_button`] for the setting `field`, unless it is at its default.
fn reset_button<T: Clone + PartialEq + 'static>(
    id: &str,
    field: Field<T>,
    cx: &Context<SettingsWindow>,
) -> Option<Button> {
    changed_value(&config::settings(), field)?;
    Some(
        undo_button(id).on_click(cx.listener(move |this, _, window, cx| {
            this.update_settings(cx, |s| *field(s) = default_value(field));
            this.rebuild_controls(window, cx);
        })),
    )
}

impl Render for SettingsWindow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = cx.theme().colors;
        let query = Query::new(&self.search.read(cx).value());
        let title = match query {
            Some(_) => "Search results",
            None => self.section.label(),
        };
        let page = div().flex_1().min_h_0().w_full().px_5().pt_3().pb_5();
        let page = match &query {
            Some(query) => page
                .id("settings-search-results")
                .track_scroll(&self.search_scroll)
                .child(page_width().child(self.render_search(query, cx))),
            None => page
                // Each page keeps its own scroll position.
                .id(("settings-content", self.section as usize))
                .child(page_width().child(layout::cards(self.page(self.section, cx)))),
        };
        // The drag area stops short of the caption buttons: a control area
        // under them would win Windows's caption hit-test over the buttons.
        let header = h_flex()
            .w_full()
            .h(px(HEADER_HEIGHT))
            .flex_shrink_0()
            .items_start()
            .child(
                crate::platform::window::window_drag_area()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .items_center()
                    .px_5()
                    .child(
                        page_width()
                            .px(layout::ROW_INSET)
                            .child(div().font_weight(FontWeight::SEMIBOLD).child(title)),
                    ),
            )
            .child(
                div()
                    .h_full()
                    .flex_shrink_0()
                    .child(WindowCaptionButtons::default()),
            );
        h_flex()
            .id("settings-root")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                let find = event.keystroke.key == "f" && event.keystroke.modifiers.secondary(cx);
                if this.on_capture_key(event, window, cx) {
                    cx.stop_propagation();
                } else if find {
                    this.search.update(cx, |input, cx| input.focus(window, cx));
                    cx.stop_propagation();
                }
            }))
            .on_modifiers_changed(
                cx.listener(|this, event: &ModifiersChangedEvent, window, cx| {
                    if this.on_capture_modifiers(event, window, cx) {
                        cx.stop_propagation();
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, _cx| {
                    // Windows moves the window natively from the caption
                    // hit-test (`WindowControlArea::Drag`).
                    if cfg!(target_os = "windows") {
                        return;
                    }
                    this.titlebar_should_move =
                        event.position.y <= px(HEADER_HEIGHT) && !window.default_prevented();
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.titlebar_should_move = false),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                if event.pressed_button != Some(MouseButton::Left) {
                    this.titlebar_should_move = false;
                    return;
                }
                if cfg!(target_os = "windows") {
                    return;
                }
                if this.titlebar_should_move {
                    this.titlebar_should_move = false;
                    cx.stop_active_drag(window);
                    window.start_window_move();
                }
            }))
            .size_full()
            .items_start()
            // Slightly darker than the sidebar.
            .bg(crate::ui::style::content_bg(&colors))
            .text_color(colors.foreground)
            .child(self.render_sidebar(query.is_some(), cx))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(header)
                    .child(page.overflow_y_scroll()),
            )
    }
}

/// The column of the page's title and cards. It is centred in a wide window,
/// so that the controls stay near their labels.
fn page_width() -> Div {
    div().w_full().max_w(px(720.0)).mx_auto()
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui's glob brings its own `#[test]` along.
    use super::{Settings, changed_value, default_value};

    #[test]
    fn only_changed_settings_can_be_reset() {
        let mut settings = Settings::default();
        assert_eq!(changed_value(&settings, |s| &mut s.font_size), None);
        assert_eq!(changed_value(&settings, |s| &mut s.font_family), None);

        settings.font_size = 20.0;
        settings.font_family = Some("Menlo".into());
        assert_eq!(changed_value(&settings, |s| &mut s.font_size), Some(20.0));
        assert!(changed_value(&settings, |s| &mut s.font_family).is_some());
        assert_eq!(changed_value(&settings, |s| &mut s.own_color), None);

        settings.font_size = default_value(|s| &mut s.font_size);
        assert_eq!(changed_value(&settings, |s| &mut s.font_size), None);
    }
}
