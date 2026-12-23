//! The settings window: a sidebar with sections (Appearance, Chat, Shortcuts)
//! and their controls. Every change is saved to the config file immediately
//! and repaints the chat windows.

use gpui::prelude::FluentBuilder as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::Icon;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::color_picker::{ColorPicker, ColorPickerEvent, ColorPickerState};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::link::Link;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::*;

use crate::app::presets::PresetOp;
use crate::config::{self, Settings};
use crate::platform::window::TITLEBAR_HEIGHT;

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

/// A shortcut that can be re-bound in the settings.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Shortcut {
    Reply,
    Mentions,
    OpenStream,
    Resync,
    Pin,
    NextPreset,
    PreviousPreset,
    /// Modifier prefix for switching to tab N (`<prefix>-1` .. `<prefix>-9`).
    TabPrefix,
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

/// Key context of the main chat window's root (where the configurable
/// shortcuts are matched).
pub const APP_KEY_CONTEXT: &str = "PurrlyApp";

/// (Re)binds the configurable shortcuts from the current settings, replacing
/// any previous shortcut bindings.
pub fn bind_shortcuts(cx: &mut App) {
    let settings = config::settings();
    let keymap = cx.key_bindings();
    let (mut kept, replaced): (Vec<KeyBinding>, bool) = {
        let map = keymap.borrow();
        let mut kept = Vec::new();
        let mut replaced = false;
        for binding in map.bindings() {
            // Namespaced actions (`purrly::SelectTab`) carry their namespace
            // in `name()`; compare the bare type name so old bindings are
            // actually removed when a shortcut changes.
            let name = binding.action().name();
            let bare = name.rsplit("::").next().unwrap_or(name);
            if matches!(
                bare,
                "ReplyMentions"
                    | "ToggleMentions"
                    | "OpenTabStream"
                    | "ResyncEmotes"
                    | "TogglePin"
                    | "NextPreset"
                    | "PreviousPreset"
                    | "SelectTab"
            ) {
                replaced = true;
            } else {
                kept.push(binding.clone());
            }
        }
        (kept, replaced)
    };
    let fresh = shortcut_bindings(cx, &settings);
    if replaced {
        // `Keymap` has no per-binding removal: rebuild without the old ones.
        keymap.borrow_mut().clear();
        kept.extend(fresh);
        keymap.borrow_mut().add_bindings(kept);
    } else {
        keymap.borrow_mut().add_bindings(fresh);
    }
    cx.refresh_windows();
}

fn shortcut_bindings(cx: &App, settings: &Settings) -> Vec<KeyBinding> {
    let mut bindings = Vec::new();
    let context = gpui_kit::KeyBindingContextPredicate::parse(APP_KEY_CONTEXT)
        .ok()
        .map(std::rc::Rc::new);
    let mut push = |keys: &str, action: Box<dyn Action>| {
        let keys = keys.trim();
        if keys.is_empty() {
            return;
        }
        if let Ok(binding) = KeyBinding::load(keys, action, context.clone(), false, None, cx) {
            bindings.push(binding);
        }
    };
    for (keys, action_name) in [
        (settings.shortcut_reply.as_str(), "reply"),
        (settings.shortcut_mentions.as_str(), "mentions"),
        (settings.shortcut_open_stream.as_str(), "open-stream"),
        (settings.shortcut_resync.as_str(), "resync"),
        (settings.shortcut_pin.as_str(), "pin"),
    ] {
        let action: Box<dyn Action> = match action_name {
            "reply" => Box::new(crate::actions::ReplyMentions),
            "mentions" => Box::new(crate::actions::ToggleMentions),
            "open-stream" => Box::new(crate::actions::OpenTabStream),
            "pin" => Box::new(crate::actions::TogglePin),
            _ => Box::new(crate::actions::ResyncEmotes),
        };
        push(keys, action);
    }
    // Switch to tab N: `<prefix>-1` .. `<prefix>-9`. The prefix is modifiers
    // only (`control`/`cmd` normalized to the portable spellings).
    let prefix: String = settings
        .shortcut_tab
        .trim()
        .split('-')
        .map(|part| {
            let lower = part.to_ascii_lowercase();
            match lower.as_str() {
                "control" => "ctrl".to_string(),
                "cmd" => "secondary".to_string(),
                _ => lower,
            }
        })
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    if !prefix.is_empty() {
        for index in 1..=9 {
            push(
                &format!("{prefix}-{index}"),
                Box::new(crate::actions::SelectTab { index }),
            );
        }
    }
    bindings.extend(preset_bindings(cx, settings));
    bindings
}

/// The key contexts of the preset shortcuts. Text inputs use `ctrl-[` and
/// `ctrl-]` for outdent and indent on Windows/Linux, and the message box
/// usually has focus, so they are also bound inside inputs: at that depth the
/// later binding (ours) wins.
const PRESET_KEY_CONTEXTS: [&str; 2] = [APP_KEY_CONTEXT, "PurrlyApp > Input"];

fn preset_bindings(cx: &App, settings: &Settings) -> Vec<KeyBinding> {
    let mut bindings = Vec::new();
    for context in PRESET_KEY_CONTEXTS {
        let context = gpui_kit::KeyBindingContextPredicate::parse(context)
            .ok()
            .map(std::rc::Rc::new);
        let actions: [(&str, Box<dyn Action>); 2] = [
            (
                &settings.shortcut_next_preset,
                Box::new(crate::actions::NextPreset),
            ),
            (
                &settings.shortcut_previous_preset,
                Box::new(crate::actions::PreviousPreset),
            ),
        ];
        for (keys, action) in actions {
            let keys = keys.trim();
            if !keys.is_empty()
                && let Ok(binding) =
                    KeyBinding::load(keys, action, context.clone(), false, None, cx)
            {
                bindings.push(binding);
            }
        }
    }
    bindings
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

    fn set_scrollback(&mut self, text: &str, cx: &mut Context<Self>) {
        match text.trim().parse::<usize>() {
            Ok(n) if n >= 50 => self.update_settings(cx, |s| s.scrollback_lines = n),
            _ => {}
        }
    }

    fn set_preview_max(&mut self, text: &str, cx: &mut Context<Self>) {
        match text.trim().parse::<u32>() {
            Ok(mb) if config::PREVIEW_MB_RANGE.contains(&mb) => {
                self.update_settings(cx, |s| s.preview_max_mb = mb)
            }
            _ => {}
        }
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

    fn render_appearance(&self, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme().colors;
        let settings = config::settings();

        // Font family dropdown: "Default" plus the installed font families.
        let families = cx.text_system().all_font_names();
        let current = settings
            .font_family
            .clone()
            .unwrap_or_else(|| "Default".to_string());
        let weak = cx.weak_entity();
        let font_family = Button::new("font-family")
            .ghost()
            .xsmall()
            .label(current)
            .dropdown_menu(move |menu, _window, _cx| {
                let weak_default = weak.clone();
                let mut menu =
                    menu.item(PopupMenuItem::new("Default").on_click(move |_, _, cx| {
                        if let Some(app) = weak_default.upgrade() {
                            app.update(cx, |this, cx| {
                                this.update_settings(cx, |s| s.font_family = None);
                                cx.notify();
                            });
                        }
                    }));
                for family in &families {
                    let weak = weak.clone();
                    let family = family.clone();
                    menu = menu.item(PopupMenuItem::new(family.clone()).on_click(
                        move |_, _, cx| {
                            if let Some(app) = weak.upgrade() {
                                app.update(cx, |this, cx| {
                                    this.update_settings(cx, |s| {
                                        s.font_family = Some(family.clone())
                                    });
                                    cx.notify();
                                });
                            }
                        },
                    ));
                }
                menu
            });

        let size = settings.font_size;
        let font_size = h_flex()
            .gap_2()
            .items_center()
            .child(div().text_sm().child("Font size"))
            .child(
                Button::new("font-smaller")
                    .ghost()
                    .xsmall()
                    .icon(gpui_kit::component::Icon::new(
                        gpui_kit::assets::IconName::Minus,
                    ))
                    .on_click(cx.listener(|this, _, _window, cx| {
                        this.update_settings(cx, |s| s.font_size = (s.font_size - 1.0).max(9.0));
                    })),
            )
            .child(div().w(px(32.0)).text_center().child(format!("{size:.0}")))
            .child(
                Button::new("font-bigger")
                    .ghost()
                    .xsmall()
                    .icon(gpui_kit::component::Icon::new(
                        gpui_kit::assets::IconName::Plus,
                    ))
                    .on_click(cx.listener(|this, _, _window, cx| {
                        this.update_settings(cx, |s| s.font_size = (s.font_size + 1.0).min(32.0));
                    })),
            );

        v_flex()
            .gap_4()
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .text_color(colors.muted_foreground)
                            .child("Font family"),
                    )
                    .child(font_family),
            )
            .child(font_size)
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .text_color(colors.muted_foreground)
                            .child("Tab bar"),
                    )
                    .child(
                        h_flex().gap_2().children(
                            [
                                ("top", "Top compact"),
                                ("top_wrapped", "Top"),
                                ("left", "Left"),
                                ("right", "Right"),
                            ]
                            .into_iter()
                            .map(|(value, label)| {
                                let active = settings.tab_bar_position == value;
                                let weak = cx.weak_entity();
                                Button::new(ElementId::Name(
                                    format!("tabbar-position-{label}").into(),
                                ))
                                .xsmall()
                                .when(active, |b| b.primary())
                                .label(label)
                                .on_click(move |_, _, cx| {
                                    if let Some(app) = weak.upgrade() {
                                        app.update(cx, |this, cx| {
                                            this.update_settings(cx, |s| {
                                                s.tab_bar_position = value.to_string()
                                            });
                                        });
                                    }
                                })
                            }),
                        ),
                    ),
            )
            .into_any_element()
    }

    /// The custom mention-sound row: a native file picker button, the chosen
    /// file's name, and a reset to the bundled sound.
    fn render_mention_sound_picker(&self, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme().colors;
        let settings = config::settings();
        let custom = settings
            .mention_sound_file
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty());
        let display = custom
            .map(|p| {
                std::path::Path::new(p)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(p)
                    .to_string()
            })
            .unwrap_or_else(|| "Default".to_string());
        h_flex()
            .gap_3()
            .items_center()
            .child(div().text_sm().child("Mention sound"))
            .child(
                Button::new("mention-sound-choose")
                    .ghost()
                    .xsmall()
                    .label("Choose file…")
                    .on_click(cx.listener(|this, _, _window, cx| {
                        this.pick_mention_sound_file(cx);
                    })),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(colors.muted_foreground)
                    .child(display),
            )
            .when(custom.is_some(), |el| {
                el.child(
                    Button::new("mention-sound-reset")
                        .ghost()
                        .xsmall()
                        .label("Reset")
                        .on_click(cx.listener(|this, _, _window, cx| {
                            this.sound_error = None;
                            this.update_settings(cx, |s| s.mention_sound_file = None);
                        })),
                )
            })
            .when_some(self.sound_error.clone(), |el, error| {
                el.child(div().text_xs().text_color(colors.danger).child(error))
            })
            .into_any_element()
    }

    /// Opens the platform file chooser for a custom mention sound, validates
    /// the picked file decodes as audio, then saves it to the settings.
    fn pick_mention_sound_file(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        cx.spawn(async move |weak, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            // Decode off the UI thread; a big file's read must not stall
            // the settings window.
            let validate_path = path.clone();
            let result = cx
                .background_spawn(async move { crate::sound::validate_sound_file(&validate_path) })
                .await;
            let _ = weak.update(cx, |this, cx| match result {
                Ok(()) => {
                    this.sound_error = None;
                    let path = path.to_string_lossy().to_string();
                    this.update_settings(cx, |s| s.mention_sound_file = Some(path));
                }
                Err(error) => {
                    this.sound_error = Some(error);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn render_chat(&self, cx: &mut Context<Self>) -> AnyElement {
        let settings = config::settings();
        let mention_sound_picker = self.render_mention_sound_picker(cx);

        let highlight_row = |id: &'static str,
                             label: &'static str,
                             checked: bool,
                             set: fn(&mut Settings, bool),
                             picker: &Entity<ColorPickerState>| {
            h_flex()
                .gap_3()
                .items_center()
                .child(
                    Checkbox::new(id)
                        .label(label)
                        .checked(checked)
                        .on_click(cx.listener(move |this, checked: &bool, _window, cx| {
                            this.update_settings(cx, |s| set(s, *checked));
                        })),
                )
                .child(
                    h_flex()
                        .gap_1()
                        .items_center()
                        .child(div().size(px(8.0)))
                        .child(ColorPicker::new(picker).xsmall()),
                )
                .into_any_element()
        };

        v_flex()
            .gap_4()
            .child(
                Checkbox::new("message-separators")
                    .label("Display messages with separator")
                    .checked(settings.message_separators)
                    .on_click(cx.listener(|this, checked: &bool, _window, cx| {
                        this.update_settings(cx, |s| s.message_separators = *checked);
                    })),
            )
            .child(
                Checkbox::new("alternating-rows")
                    .label("Display messages with alternating background colors")
                    .checked(settings.alternating_rows)
                    .on_click(cx.listener(|this, checked: &bool, _window, cx| {
                        this.update_settings(cx, |s| s.alternating_rows = *checked);
                    })),
            )
            .child(
                Checkbox::new("mention-username-colors")
                    .label("Display mentions in chat with username colors")
                    .checked(settings.mention_username_colors)
                    .on_click(cx.listener(|this, checked: &bool, _window, cx| {
                        this.update_settings(cx, |s| s.mention_username_colors = *checked);
                    })),
            )
            .child(
                Checkbox::new("mention-sound")
                    .label("Play sound on mention")
                    .checked(settings.mention_sound)
                    .on_click(cx.listener(|this, checked: &bool, _window, cx| {
                        this.update_settings(cx, |s| s.mention_sound = *checked);
                    })),
            )
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(div().text_sm().child("Mention sound volume"))
                    .child(
                        div()
                            .w(px(160.0))
                            .child(Slider::new(&self.controls.mention_volume).horizontal()),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(format!("{:.0}%", settings.mention_sound_volume * 100.0)),
                    ),
            )
            .child(mention_sound_picker)
            .child(highlight_row(
                "highlight-mentions",
                "Highlight mentions",
                settings.highlight_mentions,
                |s, v| s.highlight_mentions = v,
                &self.controls.mention_picker,
            ))
            .child(highlight_row(
                "highlight-own",
                "Highlight my messages",
                settings.highlight_own,
                |s, v| s.highlight_own = v,
                &self.controls.own_picker,
            ))
            .child(
                Checkbox::new("preview-images")
                    .label("Preview images")
                    .checked(settings.preview_images)
                    .on_click(cx.listener(|this, checked: &bool, _window, cx| {
                        this.update_settings(cx, |s| s.preview_images = *checked);
                    })),
            )
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(div().text_sm().child("Max preview image size (MB)"))
                    .child(
                        div()
                            .w(px(120.0))
                            .child(Input::new(&self.controls.preview_max_input).xsmall()),
                    ),
            )
            .child(
                Checkbox::new("preview-clips")
                    .label("Preview clips")
                    .checked(settings.preview_clips)
                    .on_click(cx.listener(|this, checked: &bool, _window, cx| {
                        this.update_settings(cx, |s| s.preview_clips = *checked);
                    })),
            )
            .child(
                Checkbox::new("allow-duplicate-messages")
                    .label("Allow duplicate messages (bypass unique-chat)")
                    .checked(settings.allow_duplicate_messages)
                    .on_click(cx.listener(|this, checked: &bool, _window, cx| {
                        this.update_settings(cx, |s| s.allow_duplicate_messages = *checked);
                    })),
            )
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(div().text_sm().child("Scrollback lines"))
                    .child(
                        div()
                            .w(px(120.0))
                            .child(Input::new(&self.controls.scrollback_input).xsmall()),
                    ),
            )
            .child({
                let current = crate::chat::TimestampFormat::from_key(&settings.timestamp_format);
                let weak = cx.weak_entity();
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(div().text_sm().child("Message timestamp format"))
                    .child(
                        Button::new("timestamp-format")
                            .ghost()
                            .xsmall()
                            .label(current.label())
                            .dropdown_menu(move |menu, _window, _cx| {
                                let mut menu = menu;
                                for format in crate::chat::TimestampFormat::ALL {
                                    let weak = weak.clone();
                                    menu = menu.item(PopupMenuItem::new(format.label()).on_click(
                                        move |_, _, cx| {
                                            if let Some(app) = weak.upgrade() {
                                                app.update(cx, |this, cx| {
                                                    this.update_settings(cx, |s| {
                                                        s.timestamp_format =
                                                            format.key().to_string()
                                                    });
                                                });
                                            }
                                        },
                                    ));
                                }
                                menu
                            }),
                    )
            })
            .into_any_element()
    }

    fn render_theme(&self, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme().colors;
        let settings = config::settings();
        let rows: Vec<AnyElement> = self
            .controls
            .theme_pickers
            .iter()
            .map(|(slot, label, picker)| {
                let slot: &'static str = slot;
                let mut picker_row = h_flex().gap_2().items_center();
                if settings.theme.get(slot).is_some() {
                    picker_row = picker_row.child(
                        Button::new(ElementId::Name(format!("theme-reset-{slot}").into()))
                            .ghost()
                            .xsmall()
                            .label("Reset")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                // Bring the picker back to the bundled
                                // palette's colour (`cx.theme()` still holds
                                // the override until `theme::apply` runs).
                                if let Some(color) = crate::ui::theme::default_slot_color(cx, slot)
                                    && let Some((_, _, picker)) = this
                                        .controls
                                        .theme_pickers
                                        .iter()
                                        .find(|(s, _, _)| *s == slot)
                                {
                                    picker.update(cx, |state, cx| {
                                        state.set_value(color, window, cx);
                                    });
                                }
                                this.update_settings(cx, |s| s.theme.set(slot, None));
                                cx.notify();
                            })),
                    );
                }
                picker_row = picker_row.child(ColorPicker::new(picker).xsmall());
                h_flex()
                    .w_full()
                    .gap_3()
                    .items_center()
                    .justify_between()
                    .child(div().text_sm().child(*label))
                    .child(picker_row)
                    .into_any_element()
            })
            .collect();
        v_flex()
            .w_full()
            .gap_3()
            .child(
                div()
                    .w_full()
                    .text_xs()
                    .text_color(colors.muted_foreground)
                    .child("Colour overrides on top of the bundled Catppuccin Frappé palette"),
            )
            .children(rows)
            .into_any_element()
    }

    fn render_emotes(&self, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme().colors;
        let settings = config::settings();

        let current_style = crate::emotes::emoji::Style::from_key(&settings.emoji_style);
        let weak = cx.weak_entity();
        let style = Button::new("emoji-style")
            .ghost()
            .xsmall()
            .label(current_style.label())
            .dropdown_menu(move |menu, _window, _cx| {
                let mut menu = menu;
                for style in crate::emotes::emoji::Style::ALL {
                    let weak = weak.clone();
                    menu =
                        menu.item(PopupMenuItem::new(style.label()).on_click(move |_, _, cx| {
                            if let Some(app) = weak.upgrade() {
                                app.update(cx, |this, cx| {
                                    this.update_settings(cx, |s| {
                                        s.emoji_style = style.key().to_string()
                                    });
                                });
                            }
                        }));
                }
                menu
            });

        let current_tone = settings.emoji_tone;
        let tone = h_flex().gap_2().items_center().children((0u8..=5).map(|t| {
            let active = t == current_tone;
            let weak = cx.weak_entity();
            // The neutral option (0) shows the base hand (yellow), the
            // others the same hand in each skin tone.
            let glyph = crate::emotes::emoji::shortcode("wave")
                .map(|e| crate::emotes::emoji::resolve_glyph(e, t))
                .unwrap_or_default();
            Button::new(ElementId::Name(format!("emoji-tone-{t}").into()))
                .xsmall()
                .when(active, |b| b.primary())
                .label(glyph)
                .on_click(move |_, _, cx| {
                    if let Some(app) = weak.upgrade() {
                        app.update(cx, |this, cx| {
                            this.update_settings(cx, |s| s.emoji_tone = t);
                        });
                    }
                })
        }));

        v_flex()
            .gap_4()
            .child(
                Checkbox::new("animate-emotes")
                    .label("Animate emotes")
                    .checked(settings.animate_emotes)
                    .on_click(cx.listener(|this, checked: &bool, _window, cx| {
                        this.update_settings(cx, |s| s.animate_emotes = *checked);
                    })),
            )
            .child(
                Checkbox::new("animate-when-focused")
                    .label("Animate only when Purrly is focused")
                    .checked(settings.animate_when_focused)
                    .on_click(cx.listener(|this, checked: &bool, _window, cx| {
                        this.update_settings(cx, |s| s.animate_when_focused = *checked);
                    })),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .text_color(colors.muted_foreground)
                            .child("Emoji set"),
                    )
                    .child(style),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .text_color(colors.muted_foreground)
                            .child("Skin tone"),
                    )
                    .child(tone),
            )
            .child(self.render_proxy(cx))
            .into_any_element()
    }

    fn render_proxy(&self, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme().colors;
        let settings = config::settings();
        let valid = crate::net::proxy::is_valid_base(&settings.proxy_url);
        let is_default = settings.proxy_url.trim() == crate::net::proxy::DEFAULT_URL;
        v_flex()
            .gap_4()
            .child(
                Checkbox::new("proxy-enabled")
                    .label("Enable proxy")
                    .checked(settings.proxy_enabled)
                    .on_click(cx.listener(|this, checked: &bool, _window, cx| {
                        this.update_settings(cx, |s| s.proxy_enabled = *checked);
                    })),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(colors.muted_foreground)
                    .child("Route 7TV, BetterTTV and FrankerFaceZ requests through the proxy."),
            )
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(div().text_sm().child("Proxy address"))
                    .child(
                        div()
                            .w(px(320.0))
                            .child(Input::new(&self.controls.proxy_input).xsmall()),
                    )
                    .when(!is_default, |el| {
                        el.child(
                            Button::new(ElementId::Name("proxy-reset".into()))
                                .ghost()
                                .xsmall()
                                .label("Reset")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    let value = crate::net::proxy::DEFAULT_URL.to_string();
                                    this.controls.proxy_input.update(cx, |state, cx| {
                                        state.set_value(value.clone(), window, cx);
                                    });
                                    this.update_settings(cx, |s| s.proxy_url = value);
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .when(!valid, |el| {
                el.child(
                    div()
                        .text_xs()
                        .text_color(colors.danger)
                        .child("Must be an http:// or https:// URL with a host and no path."),
                )
            })
            .into_any_element()
    }

    fn render_shortcuts(&self, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme().colors;
        let settings = config::settings();

        let shortcut_button =
            |shortcut: Shortcut, binding: &str, default: &'static str| -> AnyElement {
                let capturing = self.capturing == Some(shortcut);
                let label = if capturing {
                    "Press keys…".to_string()
                } else {
                    format_key_binding(binding)
                };
                Button::new(ElementId::Name(format!("shortcut-{default}").into()))
                    .ghost()
                    .xsmall()
                    .when(capturing, |b| b.primary())
                    .label(label)
                    .on_click(cx.listener(move |this, _, _window, cx| {
                        this.capturing = Some(shortcut);
                        cx.notify();
                    }))
                    .into_any_element()
            };

        let shortcut_row = |label: &'static str, description: &'static str, button: AnyElement| {
            h_flex()
                .w_full()
                .gap_4()
                .items_center()
                .justify_between()
                .child(
                    v_flex().child(div().text_sm().child(label)).child(
                        div()
                            .text_xs()
                            .text_color(colors.muted_foreground)
                            .child(description),
                    ),
                )
                .child(button)
                .into_any_element()
        };

        v_flex()
            .gap_4()
            .child(shortcut_row(
                "Fast reply",
                "Open the list of recent mentions to reply to",
                shortcut_button(Shortcut::Reply, &settings.shortcut_reply, "reply"),
            ))
            .child(shortcut_row(
                "Open mentions",
                "Show or hide the mentions archive",
                shortcut_button(Shortcut::Mentions, &settings.shortcut_mentions, "mentions"),
            ))
            .child(shortcut_row(
                "Open stream in browser",
                "Open the active tab's Twitch stream in the browser",
                shortcut_button(
                    Shortcut::OpenStream,
                    &settings.shortcut_open_stream,
                    "open-stream",
                ),
            ))
            .child(shortcut_row(
                "Reload emotes/badges",
                "Drop the emote caches and reload emotes and badges",
                shortcut_button(Shortcut::Resync, &settings.shortcut_resync, "resync"),
            ))
            .child(shortcut_row(
                "Pin window on top",
                "Toggle whether the window floats above all other windows",
                shortcut_button(Shortcut::Pin, &settings.shortcut_pin, "pin"),
            ))
            .child(shortcut_row(
                "Next preset",
                "Switch to the next settings preset",
                shortcut_button(
                    Shortcut::NextPreset,
                    &settings.shortcut_next_preset,
                    "next-preset",
                ),
            ))
            .child(shortcut_row(
                "Previous preset",
                "Switch to the previous settings preset",
                shortcut_button(
                    Shortcut::PreviousPreset,
                    &settings.shortcut_previous_preset,
                    "previous-preset",
                ),
            ))
            .child(shortcut_row(
                "Switch to tab",
                "Modifier for switching to tab 1–9: press a modifier to record it",
                shortcut_button(
                    Shortcut::TabPrefix,
                    &format!("{}-1", settings.shortcut_tab),
                    "tab-prefix",
                ),
            ))
            .child(
                v_flex()
                    .gap_1()
                    .child(div().text_sm().child("Pause scrolling"))
                    .child(
                        div()
                            .text_xs()
                            .text_color(colors.muted_foreground)
                            .child("Modifier that pauses auto-scrolling while held"),
                    )
                    .child(
                        h_flex().gap_2().mt_1().children(
                            [
                                ("option", pause_label("Option", "Alt")),
                                ("cmd", pause_label("Cmd", "Ctrl")),
                                ("control", "Ctrl"),
                                ("shift", "Shift"),
                            ]
                            .into_iter()
                            .map(|(value, label)| {
                                let active = settings.pause_scroll_modifier == value;
                                let weak = cx.weak_entity();
                                Button::new(ElementId::Name(
                                    format!("pause-modifier-{label}").into(),
                                ))
                                .xsmall()
                                .when(active, |b| b.primary())
                                .label(label)
                                .on_click(move |_, _, cx| {
                                    if let Some(app) = weak.upgrade() {
                                        app.update(cx, |this, cx| {
                                            this.update_settings(cx, |s| {
                                                s.pause_scroll_modifier = value.to_string()
                                            });
                                        });
                                    }
                                })
                            }),
                        ),
                    ),
            )
            .into_any_element()
    }

    fn render_presets(&self, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme().colors;
        let config = config::Config::read_file();
        let only_one = config.presets.len() <= 1;
        let rows = self
            .controls
            .preset_inputs
            .iter()
            .enumerate()
            .map(|(index, input)| {
                let active = index == config.active_preset;
                h_flex()
                    .w_full()
                    .gap_2()
                    .items_center()
                    .child(
                        Button::new(("preset-use", index))
                            .xsmall()
                            .w(px(64.0))
                            .when(active, |b| b.primary())
                            .label(if active { "Active" } else { "Use" })
                            .on_click(move |_, _, cx| {
                                crate::app::presets::run_preset_op(cx, PresetOp::Select(index));
                            }),
                    )
                    .child(div().flex_1().min_w_0().child(Input::new(input).small()))
                    .child(
                        Button::new(("preset-delete", index))
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::Trash))
                            .tooltip("Delete preset")
                            .disabled(only_one)
                            .on_click(move |_, _, cx| {
                                crate::app::presets::run_preset_op(cx, PresetOp::Delete(index));
                            }),
                    )
            });

        v_flex()
            .gap_3()
            .child(
                div()
                    .text_xs()
                    .text_color(colors.muted_foreground)
                    .child(format!(
                        "A preset keeps the look and behaviour settings and the window's \
                         position and size; changes are saved into the active one. \
                         Shortcuts, proxy and updates are shared. {} and {} switch \
                         to the previous and next preset.",
                        format_key_binding(&config::settings().shortcut_previous_preset),
                        format_key_binding(&config::settings().shortcut_next_preset)
                    )),
            )
            .children(rows)
            .child(
                h_flex().child(
                    Button::new("preset-add")
                        .small()
                        .label("Add preset")
                        .on_click(|_, _, cx| crate::app::presets::run_preset_op(cx, PresetOp::Add)),
                ),
            )
            .into_any_element()
    }

    fn render_about(&self, cx: &mut Context<Self>) -> AnyElement {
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
            .child(
                Checkbox::new("beta-updates")
                    .label("Receive beta updates")
                    .checked(config::settings().beta_updates)
                    .on_click(cx.listener(|this, checked: &bool, _window, cx| {
                        this.update_settings(cx, |s| s.beta_updates = *checked);
                    })),
            )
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

    /// A modifier press while capturing the tab-switch prefix: records the
    /// held modifiers as `<prefix>` (so `<prefix>-1` .. `<prefix>-9` switch
    /// tabs). Modifier keys arrive as `ModifiersChanged`, not `KeyDown`.
    fn on_capture_modifiers(
        &mut self,
        event: &ModifiersChangedEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.capturing != Some(Shortcut::TabPrefix) {
            return false;
        }
        let m = event.modifiers;
        let mut parts: Vec<&str> = Vec::new();
        if m.control {
            parts.push("ctrl");
        }
        if m.alt {
            parts.push("alt");
        }
        if m.platform {
            parts.push("secondary");
        }
        if m.shift {
            parts.push("shift");
        }
        // Only record when a modifier is held (ignore the release to none).
        if parts.is_empty() {
            return true;
        }
        parts.sort_unstable();
        let binding = parts.join("-");
        self.update_settings(cx, |s| s.shortcut_tab = binding);
        self.capturing = None;
        cx.notify();
        true
    }

    /// A key press while capturing a shortcut: records the combination.
    fn on_capture_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) -> bool {
        let Some(shortcut) = self.capturing else {
            return false;
        };
        let key = event.keystroke.key.to_ascii_lowercase();
        // Escape cancels, plain modifiers are ignored (wait for the key).
        if key == "escape" {
            self.capturing = None;
            cx.notify();
            return true;
        }
        let m = &event.keystroke.modifiers;
        let mut parts: Vec<&str> = Vec::new();
        if m.control {
            parts.push("ctrl");
        }
        if m.alt {
            parts.push("alt");
        }
        if m.platform {
            // Record the portable `secondary` modifier (Cmd on macOS, Ctrl
            // on Windows/Linux) instead of a platform-specific `cmd`.
            parts.push("secondary");
        }
        if m.shift {
            parts.push("shift");
        }
        if [
            "shift", "control", "alt", "platform", "cmd", "ctrl", "option",
        ]
        .contains(&key.as_str())
        {
            return true;
        }
        // The tab prefix is captured from modifier presses
        // (`on_capture_modifiers`); ignore ordinary keys here.
        if shortcut == Shortcut::TabPrefix {
            return true;
        }
        parts.push(&key);
        let binding = parts.join("-");
        match shortcut {
            Shortcut::Reply => self.update_settings(cx, |s| s.shortcut_reply = binding),
            Shortcut::Mentions => self.update_settings(cx, |s| s.shortcut_mentions = binding),
            Shortcut::OpenStream => self.update_settings(cx, |s| s.shortcut_open_stream = binding),
            Shortcut::Resync => self.update_settings(cx, |s| s.shortcut_resync = binding),
            Shortcut::Pin => self.update_settings(cx, |s| s.shortcut_pin = binding),
            Shortcut::NextPreset => self.update_settings(cx, |s| s.shortcut_next_preset = binding),
            Shortcut::PreviousPreset => {
                self.update_settings(cx, |s| s.shortcut_previous_preset = binding)
            }
            Shortcut::TabPrefix => unreachable!(),
        }
        self.capturing = None;
        cx.notify();
        true
    }
}

/// A colour as `#rrggbb`.
fn hex_string(color: Hsla) -> String {
    let rgb = color.to_rgb();
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("#{:02x}{:02x}{:02x}", byte(rgb.r), byte(rgb.g), byte(rgb.b))
}

/// A pause-scroll modifier label: the macOS name on macOS, the PC name
/// elsewhere.
fn pause_label(mac: &'static str, other: &'static str) -> &'static str {
    if cfg!(target_os = "macos") {
        mac
    } else {
        other
    }
}

/// "secondary-r" -> "⌘ R" on macOS, "Ctrl R" elsewhere; "cmd-r" -> "⌘ R".
fn format_key_binding(binding: &str) -> String {
    let mac = cfg!(target_os = "macos");
    binding
        .split('-')
        .map(|part| {
            if mac {
                match part {
                    "cmd" | "secondary" => return "⌘".to_string(),
                    "ctrl" | "control" => return "⌃".to_string(),
                    "alt" | "option" => return "⌥".to_string(),
                    "shift" => return "⇧".to_string(),
                    _ => {}
                }
            } else {
                match part {
                    "cmd" | "secondary" | "ctrl" | "control" => {
                        return "Ctrl".to_string();
                    }
                    "alt" | "option" => return "Alt".to_string(),
                    "shift" => return "Shift".to_string(),
                    _ => {}
                }
            }
            if part.len() == 1 {
                part.to_uppercase()
            } else {
                part.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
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

/// The current value of a theme colour slot on `colors` (for a picker's
/// initial value when no override is set).
fn theme_slot_color(c: gpui_kit::component::theme::ThemeColor, slot: &str) -> Hsla {
    crate::ui::theme::slot_color(c, slot).unwrap_or(c.background)
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui's glob brings its own `#[test]` along.
    use super::{PRESET_KEY_CONTEXTS, Settings};
    use gpui_kit::{
        KeyBinding, KeyBindingContextPredicate, KeyContext, Keymap, Keystroke, actions,
    };

    actions!(preset_test, [Preset, Indent]);

    #[test]
    fn preset_shortcuts_win_inside_the_message_box() {
        let keys = Settings::default();
        assert_eq!(keys.shortcut_next_preset, "ctrl-]");
        assert_eq!(keys.shortcut_previous_preset, "ctrl-[");
        for context in PRESET_KEY_CONTEXTS {
            assert!(KeyBindingContextPredicate::parse(context).is_ok());
        }
        // The input's own binding comes first, as it does at startup.
        let mut keymap = Keymap::default();
        keymap.add_bindings([KeyBinding::new("ctrl-]", Indent, Some("Input"))]);
        keymap.add_bindings(
            PRESET_KEY_CONTEXTS.map(|context| KeyBinding::new("ctrl-]", Preset, Some(context))),
        );
        let focused: Vec<KeyContext> = ["Root", "PurrlyApp", "Input"]
            .map(|c| KeyContext::parse(c).unwrap())
            .into();
        let (matches, _) =
            keymap.bindings_for_input(&[Keystroke::parse("ctrl-]").unwrap()], &focused);
        assert!(matches[0].action().partial_eq(&Preset));
    }
}
