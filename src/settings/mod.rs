//! The settings window: a sidebar with sections (Appearance, Chat, Shortcuts)
//! and their controls. Every change is saved to the config file immediately
//! and repaints the chat windows.

mod about;
mod appearance;
mod chat;
mod emotes;
mod presets;
mod shortcuts;
mod theme;

pub use shortcuts::{APP_KEY_CONTEXT, bind_shortcuts};

use gpui::prelude::FluentBuilder as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Icon;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::color_picker::{ColorPickerEvent, ColorPickerState};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::slider::{SliderEvent, SliderState};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::*;

use crate::config::{self, Settings};
use crate::platform::window::TITLEBAR_HEIGHT;
use shortcuts::Shortcut;
use theme::theme_slot_color;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Appearance,
    Chat,
    Theme,
    Emotes,
    Shortcuts,
    Presets,
    About,
}

pub struct SettingsWindow {
    focus: FocusHandle,
    section: Section,
    controls: Controls,
    /// Error shown under the custom mention-sound picker (unreadable or
    /// undecodable file).
    sound_error: Option<String>,
    /// Which shortcut (if any) is waiting for a key combination to be pressed.
    capturing: Option<Shortcut>,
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
    mention_volume: Entity<SliderState>,
    scrollback_input: Entity<InputState>,
    preview_max_input: Entity<InputState>,
    proxy_input: Entity<InputState>,
    /// One colour picker per theme slot: (slot key, label, picker).
    theme_pickers: Vec<(&'static str, &'static str, Entity<ColorPickerState>)>,
    /// One name field per preset.
    preset_inputs: Vec<Entity<InputState>>,
}

thread_local! {
    /// The handle of the open settings window, if any. Clicking the settings
    /// button while it is open focuses that window instead of opening a
    /// second one.
    static SETTINGS_WINDOW: std::cell::RefCell<Option<(AnyWindowHandle, WeakEntity<SettingsWindow>)>> =
        const { std::cell::RefCell::new(None) };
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
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(760.0), px(520.0)),
            cx,
        ))),
        // A transparent title bar: the window draws its own header bar in
        // the tab bar colour, with the traffic lights floating over it.
        titlebar: Some(TitlebarOptions {
            title: Some("Settings".into()),
            appears_transparent: true,
            traffic_light_position: Some(point(px(12.), px(10.0))),
        }),
        app_owns_titlebar_drag: true,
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
    })
    .detach();
}

/// Brings an open settings window in line with the active preset.
pub fn presets_changed(cx: &mut App) {
    let Some((handle, view)) = SETTINGS_WINDOW.with(|w| w.borrow().clone()) else {
        return;
    };
    let _ = handle.update(cx, |_, window, cx| {
        crate::platform::window::set_window_always_on_top(window, config::settings().always_on_top);
        let Some(view) = view.upgrade() else {
            return;
        };
        view.update(cx, |this, cx| {
            this.controls = Controls::new(window, cx);
            this.sound_error = None;
            // The focused field may be one that was just replaced.
            window.focus(&this.focus, cx);
            cx.notify();
        });
    });
}

impl Controls {
    fn new(window: &mut Window, cx: &mut Context<SettingsWindow>) -> Self {
        let settings = config::settings();
        let mention = config::parse_hex_color(&settings.mention_color).unwrap_or_default();
        let own = config::parse_hex_color(&settings.own_color).unwrap_or_default();
        let mention_picker = cx.new(|cx| ColorPickerState::new(window, cx).default_value(mention));
        let own_picker = cx.new(|cx| ColorPickerState::new(window, cx).default_value(own));
        cx.subscribe(&mention_picker, |this, _, event: &ColorPickerEvent, cx| {
            if let ColorPickerEvent::Change(Some(color)) = event {
                this.update_settings(cx, |s| s.mention_color = hex_string(*color));
            }
            cx.notify();
        })
        .detach();
        cx.subscribe(&own_picker, |this, _, event: &ColorPickerEvent, cx| {
            if let ColorPickerEvent::Change(Some(color)) = event {
                this.update_settings(cx, |s| s.own_color = hex_string(*color));
            }
            cx.notify();
        })
        .detach();

        let mention_volume = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(100.0)
                .step(1.0)
                .default_value((config::settings().mention_sound_volume.clamp(0.0, 1.0)) * 100.0)
        });
        cx.subscribe(&mention_volume, |this, _, event: &SliderEvent, cx| {
            if let SliderEvent::Change(value) = event {
                let volume = (value.end() / 100.0).clamp(0.0, 1.0);
                if (volume - config::settings().mention_sound_volume).abs() > f32::EPSILON {
                    this.update_settings(cx, |s| s.mention_sound_volume = volume);
                }
            }
        })
        .detach();

        let scrollback = config::settings().scrollback_lines.to_string();
        let scrollback_input = cx.new(|cx| InputState::new(window, cx).placeholder("1000"));
        scrollback_input.update(cx, |state, cx| {
            state.set_value(scrollback, window, cx);
        });
        cx.subscribe_in(
            &scrollback_input,
            window,
            |this, input, event: &InputEvent, _window, cx| {
                if let InputEvent::Change = event {
                    let text = input.read(cx).value().to_string();
                    this.set_scrollback(&text, cx);
                }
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
            |this, input, event: &InputEvent, _window, cx| {
                if let InputEvent::Change = event {
                    let text = input.read(cx).value().to_string();
                    if text != config::settings().proxy_url {
                        this.update_settings(cx, |s| s.proxy_url = text);
                    }
                }
            },
        )
        .detach();

        // Theme colour pickers: each starts at the override when set, else
        // the theme's current colour.
        let mut overrides = config::settings().theme.clone();
        let current_colors = cx.theme().colors;
        let theme_pickers = overrides
            .slots_mut()
            .into_iter()
            .map(|(slot, label, value)| {
                let color = value
                    .as_deref()
                    .and_then(config::parse_hex_color)
                    .unwrap_or_else(|| theme_slot_color(current_colors, slot));
                let picker = cx.new(|cx| ColorPickerState::new(window, cx).default_value(color));
                let slot: &'static str = slot;
                cx.subscribe(&picker, move |this, _, event: &ColorPickerEvent, cx| {
                    if let ColorPickerEvent::Change(Some(color)) = event {
                        this.update_settings(cx, |s| s.theme.set(slot, Some(hex_string(*color))));
                    }
                    cx.notify();
                })
                .detach();
                (slot, label, picker)
            })
            .collect();

        let preset_inputs = config::Config::read_file()
            .presets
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
                            config::Config::update_presets(|c| c.rename_preset(index, &name));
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
            mention_volume,
            scrollback_input,
            preview_max_input,
            proxy_input,
            theme_pickers,
            preset_inputs,
        }
    }
}

impl SettingsWindow {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let controls = Controls::new(window, cx);
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        crate::ui::theme::register_view(cx);
        Self {
            focus,
            section: Section::Appearance,
            controls,
            sound_error: None,
            capturing: None,
            titlebar_should_move: false,
            update: crate::updater::UpdateState::Idle,
        }
    }

    /// Applies `f` to the persisted settings and repaints the chat windows.
    fn update_settings(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut Settings)) {
        let mut settings = (*config::settings()).clone();
        let shortcuts = |s: &Settings| {
            [
                s.shortcut_reply.clone(),
                s.shortcut_mentions.clone(),
                s.shortcut_open_stream.clone(),
                s.shortcut_resync.clone(),
                s.shortcut_pin.clone(),
                s.shortcut_next_preset.clone(),
                s.shortcut_previous_preset.clone(),
                s.shortcut_tab.clone(),
            ]
        };
        let before = shortcuts(&settings);
        let theme_before = serde_json::to_string(&settings.theme).unwrap_or_default();
        let font_family_before = settings.font_family.clone();
        f(&mut settings);
        let after = shortcuts(&settings);
        let theme_after = serde_json::to_string(&settings.theme).unwrap_or_default();
        let font_family_changed = settings.font_family != font_family_before;
        // Publish the new settings first: `Config::save` writes the shared
        // settings. The rest of the config is read without resetting the
        // shared copy (as `Config::load` would).
        config::set_settings(settings.clone());
        let mut config = config::Config::read_file();
        config.settings = settings;
        config.save();
        if before != after {
            // Rebind the configurable shortcuts (deferred: the keymap cannot
            // be borrowed while an element is dispatching this event).
            let cx_app: &mut App = cx;
            cx_app.defer(bind_shortcuts);
        }
        if theme_before != theme_after || font_family_changed {
            let cx_app: &mut App = cx;
            cx_app.defer(crate::ui::theme::apply);
        }
        crate::net::proxy::apply(&config::settings());
        // Re-render this window (controls are controlled: they show the
        // values read back from the settings) and the chat windows.
        cx.notify();
        cx.refresh_windows();
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme().colors;
        let item = |section: Section, label: &'static str, icon: IconName| {
            let active = self.section == section;
            h_flex()
                .id(ElementId::Name(format!("settings-nav-{label}").into()))
                .w_full()
                .gap_2()
                .items_center()
                .px_3()
                .py_2()
                .rounded_md()
                .cursor_pointer()
                .text_sm()
                .when(active, |el| {
                    el.bg(colors.accent).text_color(colors.accent_foreground)
                })
                .when(!active, |el| el.hover(|s| s.bg(colors.secondary)))
                .child(Icon::new(icon))
                .child(label)
                .on_click(cx.listener(move |this, _, _window, cx| {
                    this.section = section;
                    cx.notify();
                }))
                .into_any_element()
        };
        v_flex()
            .w(px(180.0))
            .h_full()
            .p_3()
            .gap_1()
            .border_r_1()
            .border_color(colors.border)
            .bg(colors.sidebar)
            .child(item(Section::Appearance, "Appearance", IconName::Palette))
            .child(item(Section::Chat, "Chat", IconName::MessageSquare))
            .child(item(Section::Theme, "Theme", IconName::SwatchBook))
            .child(item(
                Section::Emotes,
                "Emotes",
                IconName::FaceSlightlySmiling,
            ))
            .child(item(Section::Shortcuts, "Shortcuts", IconName::Keyboard))
            .child(item(Section::Presets, "Presets", IconName::Copy))
            .child(item(Section::About, "About", IconName::Info))
            .into_any_element()
    }
}

/// A checkbox for an on/off setting.
fn setting_checkbox(
    id: &'static str,
    label: &'static str,
    checked: bool,
    set: fn(&mut Settings, bool),
    cx: &Context<SettingsWindow>,
) -> Checkbox {
    Checkbox::new(id)
        .label(label)
        .checked(checked)
        .on_click(cx.listener(move |this, checked: &bool, _window, cx| {
            this.update_settings(cx, |s| set(s, *checked));
        }))
}

/// A colour as `#rrggbb`.
fn hex_string(color: Hsla) -> String {
    let rgb = color.to_rgb();
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("#{:02x}{:02x}{:02x}", byte(rgb.r), byte(rgb.g), byte(rgb.b))
}

impl Render for SettingsWindow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = cx.theme().colors;
        let content: AnyElement = match self.section {
            Section::Appearance => self.render_appearance(cx),
            Section::Chat => self.render_chat(cx),
            Section::Theme => self.render_theme(cx),
            Section::Emotes => self.render_emotes(cx),
            Section::Shortcuts => self.render_shortcuts(cx),
            Section::Presets => self.render_presets(cx),
            Section::About => self.render_about(cx),
        };
        // Three cells of equal width keep the title centred while the drag
        // area stops short of the caption buttons: a control area under them
        // would win Windows's caption hit-test over the buttons.
        let titlebar = h_flex()
            .w_full()
            .h(px(TITLEBAR_HEIGHT))
            .items_center()
            .bg(colors.tab_bar)
            .border_b_1()
            .border_color(colors.border)
            .child(
                crate::platform::window::window_drag_area()
                    .flex_1()
                    .h_full(),
            )
            .child(
                crate::platform::window::window_drag_area()
                    .h_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(colors.foreground)
                            .child("Settings"),
                    ),
            )
            .child(
                h_flex()
                    .flex_1()
                    .h_full()
                    .justify_end()
                    .child(
                        crate::platform::window::window_drag_area()
                            .flex_1()
                            .h_full(),
                    )
                    .child(crate::platform::window::WindowCaptionButtons),
            );
        v_flex()
            .id("settings-root")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _window, cx| {
                if this.on_capture_key(event, cx) {
                    cx.stop_propagation();
                }
            }))
            .on_modifiers_changed(cx.listener(
                |this, event: &ModifiersChangedEvent, _window, cx| {
                    if this.on_capture_modifiers(event, cx) {
                        cx.stop_propagation();
                    }
                },
            ))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, _cx| {
                    // Windows moves the window natively from the caption
                    // hit-test (`WindowControlArea::Drag`).
                    if cfg!(target_os = "windows") {
                        return;
                    }
                    this.titlebar_should_move =
                        event.position.y <= px(TITLEBAR_HEIGHT) && !window.default_prevented();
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
            .bg(colors.background)
            .text_color(colors.foreground)
            .child(titlebar)
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(self.render_sidebar(cx))
                    .child(
                        div()
                            .id("settings-content")
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .overflow_y_scroll()
                            .p_6()
                            .child(content),
                    ),
            )
    }
}
