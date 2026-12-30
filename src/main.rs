#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod actions;
mod app;
mod assets;
mod chat;
mod config;
mod images;
mod pasta;
mod platform;
mod settings;
mod sound;
mod ui;
mod updater;

use purrly_core::{bounded, command, emotes, net, time, twitch};

use gpui_kit::*;

use actions::{Copy, Cut, IgnoreTab, Paste, Quit, SelectAll};
use assets::AppAssets;
use net::{http, online};
use platform::{dock_icon::set_dock_icon, window_place};
use ui::theme;

fn main() {
    config::migrate_legacy_data();
    purrly_core::old_cache::move_to_cache();
    twitch::oauth::set_token_store(config::SavedTokens);
    // Scan the emote image cache in the background so the first chat frame
    // does not stat the filesystem per emote (and decode them synchronously).
    images::cache::warm_image_cache();
    // Image files expire while the app runs too.
    std::thread::spawn(|| {
        loop {
            images::preview_files::prune_previews();
            images::cache::prune_images();
            images::avatar::prune();
            updater::delete_old_downloads();
            std::thread::sleep(std::time::Duration::from_secs(60 * 60));
        }
    });
    let http_client = http::new();
    let background = platform::starts_in_background();
    let mut application = gpui_kit::application();
    // Keeps the app out of the Dock. Its window still opens and draws on
    // macOS, but would not on Linux.
    if background && cfg!(target_os = "macos") {
        application = application.with_windowing(WindowingRequest::Headless);
    }
    application
        .with_assets(AppAssets)
        .with_http_client(http_client.clone())
        // Quit when the last window is closed (including macOS).
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(move |cx| {
            gpui_kit::init(cx);
            // Windows and Linux show it with the system notifications. The
            // identifier is the one in Packager.toml.
            cx.set_app_identity("com.purrly.app", "Purrly");
            set_dock_icon();
            // Connections are checked and retried right after the computer
            // wakes or the network comes back.
            cx.on_system_wake(|_| online::announce()).detach();
            online::watch();

            // Tab / Shift-Tab must not move focus between elements: the
            // Root-context binding shadows the base layer's focus traversal
            // (deeper contexts, like the message input's, still handle Tab).
            let mut bindings = vec![
                KeyBinding::new("tab", IgnoreTab, Some("Root")),
                KeyBinding::new("shift-tab", IgnoreTab, Some("Root")),
            ];
            // Cmd+Q is the conventional quit shortcut on macOS only (Ctrl+Q
            // is not standard on Windows/Linux, where closing the window
            // quits). It also gives the app menu's "Quit Purrly" item its
            // Cmd+Q key equivalent.
            if cfg!(target_os = "macos") {
                bindings.push(load_binding("secondary-q", Box::new(Quit), None, cx));
            }
            cx.bind_keys(bindings);
            cx.on_action(|_: &Quit, cx| cx.quit());
            // Not left to the app's view, which is gone by the time the last
            // window was closed.
            cx.on_app_quit(|_| {
                config::save_before_quit();
                async {}
            })
            .detach();
            // A matched binding needs a handler: with one, Tab stops at the
            // no-op action instead of falling through to default handling.
            cx.on_action(|_: &IgnoreTab, _| {});

            cx.set_menus(vec![
                Menu::new("Purrly").items(vec![MenuItem::action("Quit Purrly", Quit)]),
                Menu::new("Edit").items(vec![
                    MenuItem::os_action("Cut", Cut, OsAction::Cut),
                    MenuItem::os_action("Copy", Copy, OsAction::Copy),
                    MenuItem::os_action("Paste", Paste, OsAction::Paste),
                    MenuItem::os_action("Select All", SelectAll, OsAction::SelectAll),
                ]),
            ]);

            // Load the config (and with it the shared settings) before the
            // theme is built, so theme colour overrides are applied.
            let saved = config::Config::load();
            // Configurable shortcuts (reply, mentions, open stream, resync,
            // pin, tab switching) are bound from the loaded settings and
            // rebound live — must run after `Config::load` fills them in.
            settings::init_shortcuts(cx);
            saved.settings.apply_proxy();
            let http = http_client.clone();
            cx.spawn(async move |cx| {
                let repaint = || cx.update(|cx| cx.refresh_windows());
                emotes::emoji::load(http, repaint).await;
            })
            .detach();
            images::cache::init_dims_reader(cx);
            // The chosen theme, loaded from the bundled theme files,
            // with any user colour overrides from the settings applied.
            theme::set_system_appearance(cx.window_appearance());
            theme::apply(cx);
            // Scrollbars fade in/out while scrolling instead of sliding in
            // from the edge (the default hover mode's entrance).
            gpui_kit::component::theme::Theme::set_scrollbar_mode(
                gpui_kit::component::scroll::ScrollbarMode::Scrolling,
                cx,
            );
            // Every blink of the text cursor redraws the chat, so it stops
            // while nothing is typed.
            gpui_kit::component::theme::Theme::update(cx, |theme| {
                theme.cursor_blink = gpui_kit::base::input::CursorBlink::default()
                    .with_idle_timeout(std::time::Duration::from_secs(5));
            });
            // Restore the last window position and size, when it is still on
            // a connected display.
            let restored = saved
                .window
                .as_ref()
                .and_then(|g| window_place::resolve(g, None, cx));
            let display_id = restored.map(|(display, _)| display);
            let window_bounds = restored.map_or_else(
                || Bounds::centered(None, size(px(1000.0), px(720.0)), cx),
                |(_, bounds)| bounds,
            );
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(window_bounds)),
                display_id,
                // Frameless on every platform:
                // - macOS/Windows: `titlebar: Some(appears_transparent)` hides
                //   the system titlebar (the content draws over it) while
                //   keeping the window resizable — macOS only adds
                //   `NSWindowStyleMask::Resizable` in the `Some(titlebar)`
                //   branch, so `titlebar: None` would make it non-resizable.
                // - Linux: `window_decorations: Client` removes the WM
                //   titlebar; gpui-component's `Root` (`window_border()`)
                //   handles edge resizing.
                titlebar: Some(TitlebarOptions {
                    title: Some("Purrly".into()),
                    appears_transparent: true,
                    traffic_light_position: Some(platform::window::traffic_light_position(
                        platform::window::main_header_height(),
                    )),
                }),
                window_decorations: Some(WindowDecorations::Client),
                // The tab strip moves the window itself (via
                // `start_window_move`), so AppKit must not treat it as a
                // system-owned drag region.
                app_owns_titlebar_drag: true,
                focus: !background,
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, move |window, cx| {
                if !background {
                    window.activate_window();
                }
                cx.new(|cx| app::App::new(window, cx, http_client.clone()))
            })
            .detach_and_log_err(cx);
            // Bring the app to the foreground when launched from a terminal
            // (e.g. `cargo run`), so the window isn't opened behind it.
            if !background {
                cx.activate(true);
            }
        });
}

/// Loads a key binding, resolving `secondary` against the host OS (Cmd on
/// macOS, Ctrl elsewhere). Panics on a malformed keystroke, like
/// `KeyBinding::new`.
fn load_binding(
    keystrokes: &str,
    action: Box<dyn Action>,
    context: Option<&str>,
    cx: &gpui_kit::App,
) -> KeyBinding {
    let predicate =
        context.map(|c| std::rc::Rc::new(gpui_kit::KeyBindingContextPredicate::parse(c).unwrap()));
    KeyBinding::load(keystrokes, action, predicate, false, None, cx)
        .unwrap_or_else(|e| panic!("invalid key binding {keystrokes:?}: {e:?}"))
}
