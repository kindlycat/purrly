//! The running app's Dock / taskbar icon.

/// Sets the Dock icon of the running app (the PNG embedded in the binary), so
/// the icon also shows when the app is launched as a plain executable (e.g.
/// `cargo run`) rather than from the `.app` bundle.
#[cfg(target_os = "macos")]
pub fn set_dock_icon() {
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
            crate::assets::APP_ICON_PNG.as_ptr() as *const c_void,
            crate::assets::APP_ICON_PNG.len(),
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
pub fn set_dock_icon() {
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
pub fn set_dock_icon() {}
