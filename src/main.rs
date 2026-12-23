#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod autocomplete;
mod bttv;
mod chat;
mod chatline;
mod command;
mod config;
mod emoji;
mod emote_panel;
mod emote_tip;
mod emotes;
mod eventsub;
mod ffz;
mod http;
mod image_cache;
mod image_viewer;
mod irc;
mod oauth;
mod pasta;
mod preview;
mod proxy;
mod recent;
mod settings;
mod seventv;
mod theme;
mod twitch;
mod updater;
mod upload;

use gpui_kit::*;

actions!(
    purrly,
    [
        Quit,
        Cut,
        Copy,
        Paste,
        SelectAll,
        ResyncEmotes,
        IgnoreTab,
        ReplyMentions,
        ToggleMentions,
        TogglePin
    ]
);

/// Switch to the tab at `index` (1-based, Cmd+1..9).
#[derive(Clone, PartialEq, Eq, gpui_kit::Action)]
#[action(namespace = purrly, no_json)]
pub struct SelectTab {
    pub index: usize,
}

/// Open the active tab's stream in the browser (Cmd+O).
#[derive(Clone, PartialEq, Eq, gpui_kit::Action)]
#[action(namespace = purrly, no_json)]
pub struct OpenTabStream;

// The default component icon bundle plus the extra icons the message-row
// buttons use.
gpui_kit::assets::icon_assets!(
    ExtraIcons,
    [
        CornerUpLeft,
        Send,
        Copy,
        Archive,
        MessageCircleReply,
        FaceSlightlySmiling,
        Cog,
        MessageSquare,
        Keyboard,
        SwatchBook,
        Pin,
        PinOff
    ]
);

/// The app icon (also the source for the macOS Dock icon), embedded so the UI
/// can draw it regardless of the working directory or install location.
const APP_ICON_PNG: &[u8] = include_bytes!("../assets/icon.png");

#[derive(Clone, Copy, Debug, Default)]
struct AppAssets;

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> gpui_kit::Result<Option<std::borrow::Cow<'static, [u8]>>> {
        if path == "icon.png" {
            return Ok(Some(std::borrow::Cow::Borrowed(APP_ICON_PNG)));
        }
        if let Some(bytes) = ExtraIcons.load(path)? {
            return Ok(Some(bytes));
        }
        gpui_kit::assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> gpui_kit::Result<Vec<gpui_kit::SharedString>> {
        let mut paths = gpui_kit::assets::Assets.list(path)?;
        paths.extend(ExtraIcons.list(path)?);
        paths.push("icon.png".into());
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}

fn main() {
    config::migrate_legacy_data();
    // Scan the emote image cache in the background so the first chat frame
    // does not stat the filesystem per emote (and decode them synchronously).
    image_cache::warm_image_cache();
    let http_client = http::new();
    gpui_kit::application()
        .with_assets(AppAssets)
        .with_http_client(http_client.clone())
        // Quit when the last window is closed (including macOS).
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(|cx| {
            gpui_kit::init(cx);
            set_dock_icon();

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
            let config_before_theme = config::Config::load();
            // Configurable shortcuts (reply, mentions, open stream, resync,
            // pin, tab switching) are bound from the loaded settings and
            // rebound live — must run after `Config::load` fills them in.
            settings::bind_shortcuts(cx);
            proxy::apply(&config_before_theme.settings);
            // Load the emoji catalogue (disk cache now, refreshed from the
            // network in the background).
            emoji::init(cx);
            let _ = &config_before_theme;
            // Catppuccin Frappé (base #303446), loaded from the bundled theme
            // file, with any user colour overrides from the settings applied.
            theme::apply(cx);
            // Scrollbars fade in/out while scrolling instead of sliding in
            // from the edge (the default hover mode's entrance).
            gpui_kit::component::theme::Theme::set_scrollbar_mode(
                gpui_kit::component::scroll::ScrollbarMode::Scrolling,
                cx,
            );
            // Restore the last window position and size, when it is still on
            // a connected display.
            let saved = config_before_theme.window;
            let restored = saved.and_then(|g| {
                if g.width < 200.0 || g.height < 200.0 {
                    return None;
                }
                let bounds = Bounds {
                    origin: point(px(g.x), px(g.y)),
                    size: size(px(g.width), px(g.height)),
                };
                let on_screen = cx.displays().iter().any(|d| {
                    let d = d.visible_bounds();
                    bounds.origin.x < d.right()
                        && bounds.right() > d.origin.x
                        && bounds.origin.y < d.bottom()
                        && bounds.bottom() > d.origin.y
                });
                on_screen.then_some(bounds)
            });
            let window_bounds =
                restored.unwrap_or_else(|| Bounds::centered(None, size(px(1000.0), px(720.0)), cx));
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(window_bounds)),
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
                    traffic_light_position: Some(point(px(12.), px(10.0))),
                }),
                window_decorations: Some(WindowDecorations::Client),
                // The tab strip moves the window itself (via
                // `start_window_move`), so AppKit must not treat it as a
                // system-owned drag region.
                app_owns_titlebar_drag: true,
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, move |window, cx| {
                window.activate_window();
                cx.new(|cx| app::App::new(window, cx, http_client.clone()))
            })
            .detach_and_log_err(cx);
            // Bring the app to the foreground when launched from a terminal
            // (e.g. `cargo run`), so the window isn't opened behind it.
            cx.activate(true);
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

/// Sets the Dock icon of the running app (the PNG embedded in the binary), so
/// the icon also shows when the app is launched as a plain executable (e.g.
/// `cargo run`) rather than from the `.app` bundle.
#[cfg(target_os = "macos")]
fn set_dock_icon() {
    use std::ffi::{CString, c_char, c_void};
    #[link(name = "objc")]
    unsafe extern "C" {
        fn objc_getClass(name: *const c_char) -> *mut c_void;
        fn sel_registerName(name: *const c_char) -> *mut c_void;
        fn objc_msgSend();
    }
    unsafe fn class(name: &str) -> *mut c_void {
        let name = CString::new(name).unwrap();
        unsafe { objc_getClass(name.as_ptr()) }
    }
    unsafe fn sel(name: &str) -> *mut c_void {
        let name = CString::new(name).unwrap();
        unsafe { sel_registerName(name.as_ptr()) }
    }
    unsafe fn send0(obj: *mut c_void, s: *mut c_void) -> *mut c_void {
        let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void =
            unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
        unsafe { f(obj, s) }
    }
    unsafe fn send1(obj: *mut c_void, s: *mut c_void, a: *mut c_void) -> *mut c_void {
        let f: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> *mut c_void =
            unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
        unsafe { f(obj, s, a) }
    }
    unsafe fn send_bytes(
        obj: *mut c_void,
        s: *mut c_void,
        bytes: *const c_void,
        len: usize,
    ) -> *mut c_void {
        let f: unsafe extern "C" fn(*mut c_void, *mut c_void, *const c_void, usize) -> *mut c_void =
            unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
        unsafe { f(obj, s, bytes, len) }
    }
    unsafe {
        let app = send0(class("NSApplication"), sel("sharedApplication"));
        if app.is_null() {
            return;
        }
        let data = send_bytes(
            class("NSData"),
            sel("dataWithBytes:length:"),
            APP_ICON_PNG.as_ptr() as *const c_void,
            APP_ICON_PNG.len(),
        );
        let image = send0(class("NSImage"), sel("alloc"));
        let image = send1(image, sel("initWithData:"), data);
        if !image.is_null() {
            let _ = send1(app, sel("setApplicationIconImage:"), image);
        }
    }
}

/// Sets the window icon of every top-level window of this process from the
/// icon resource (`assets/purrly.rc`) embedded by `build.rs`.
///
/// gpui loads resource `#1` for its window class, but the icon is only a
/// fallback when the window has no `WM_SETICON` icon of its own (which is the
/// case for the taskbar button and Alt-Tab); set it explicitly so those match
/// the exe icon.
#[cfg(target_os = "windows")]
fn set_dock_icon() {
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowThreadProcessId, HICON, ICON_BIG, ICON_SMALL, ICON_SMALL2,
        IMAGE_ICON, LR_DEFAULTCOLOR, LoadImageW, SendMessageW, WM_SETICON,
    };
    use windows_sys::core::{BOOL, PCWSTR};

    // `IDI_ICON1` from `assets/purrly.rc`, as a `MAKEINTRESOURCEW` pointer.
    const IDI_APP_ICON: PCWSTR = 1 as PCWSTR;

    struct Ctx {
        pid: u32,
        small: HICON,
        big: HICON,
    }

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: `lparam` is the `&mut Ctx` passed to EnumWindows below.
        let ctx = unsafe { &mut *(lparam as *mut Ctx) };
        let mut pid = 0u32;
        // SAFETY: `hwnd` is a live window.
        unsafe {
            GetWindowThreadProcessId(hwnd, &mut pid);
        }
        if pid == ctx.pid {
            for (kind, hicon) in [
                (ICON_SMALL as usize, ctx.small),
                (ICON_SMALL2 as usize, ctx.small),
                (ICON_BIG as usize, ctx.big),
            ] {
                // Skip missing sizes instead of clearing the icon gpui may
                // have set from the window class.
                if hicon.is_null() {
                    continue;
                }
                // SAFETY: the icons live for the lifetime of the process and
                // are owned by `hwnd` from here on.
                unsafe {
                    SendMessageW(hwnd, WM_SETICON, kind, hicon as LPARAM);
                }
            }
        }
        1
    }

    let pid = unsafe { GetCurrentProcessId() };
    // Load the icon from the resource embedded by build.rs (the same one
    // Explorer shows for purrly.exe). `LoadImageW` picks the closest size from
    // the ICO group, so the 16/32 px frames are used for the caption buttons
    // and taskbar.
    let hmodule = unsafe { GetModuleHandleW(std::ptr::null()) };
    let small = unsafe { LoadImageW(hmodule, IDI_APP_ICON, IMAGE_ICON, 16, 16, LR_DEFAULTCOLOR) };
    let big = unsafe { LoadImageW(hmodule, IDI_APP_ICON, IMAGE_ICON, 32, 32, LR_DEFAULTCOLOR) };
    let mut ctx = Ctx {
        pid,
        small: small as HICON,
        big: big as HICON,
    };
    // SAFETY: `enum_proc` only touches `ctx` during this call.
    unsafe {
        EnumWindows(Some(enum_proc), &mut ctx as *mut Ctx as LPARAM);
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn set_dock_icon() {}
