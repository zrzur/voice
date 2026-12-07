//! Streaming while Zrzur Voice is open over the game: its windows (the
//! main one, the side tab, the overlay) are left out of screen captures,
//! so OBS, the Game Bar, a recording or a screen share of your own never
//! show your chats, while you still see them. Off unless the person turns
//! it on in Settings (it also keeps the app out of screenshots).
//!
//! - Windows 10 2004 and newer: `WDA_EXCLUDEFROMCAPTURE` (the window is
//!   simply not in the picture). Older Windows: `WDA_MONITOR` (it shows black).
//! - macOS: the window's sharing type "none". Apps that use the newer
//!   ScreenCaptureKit on macOS 15 may still see it: the system decides.

use slint::winit_030::winit;
use std::sync::atomic::{AtomicBool, Ordering};

/// The setting, read by every window as it opens
pub static HIDE: AtomicBool = AtomicBool::new(false);

/// Apply the setting to one window
pub fn apply(w: &winit::window::Window) {
    set(w, HIDE.load(Ordering::Relaxed));
}

#[cfg(windows)]
fn set(w: &winit::window::Window, hide: bool) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE, WDA_MONITOR, WDA_NONE};
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let Ok(handle) = w.window_handle() else { return };
    let RawWindowHandle::Win32(h) = handle.as_raw() else { return };
    let hwnd = h.hwnd.get() as windows_sys::Win32::Foundation::HWND;
    unsafe {
        if !hide {
            SetWindowDisplayAffinity(hwnd, WDA_NONE);
        } else if SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) == 0 {
            // before Windows 10 2004: black in captures, at least
            SetWindowDisplayAffinity(hwnd, WDA_MONITOR);
        }
    }
}

#[cfg(target_os = "macos")]
fn set(w: &winit::window::Window, hide: bool) {
    use objc2::msg_send;
    use objc2::runtime::AnyObject;
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let Ok(handle) = w.window_handle() else { return };
    let RawWindowHandle::AppKit(h) = handle.as_raw() else { return };
    unsafe {
        let view: &AnyObject = &*(h.ns_view.as_ptr() as *const AnyObject);
        let window: *mut AnyObject = msg_send![view, window];
        if let Some(window) = window.as_ref() {
            // NSWindowSharingNone 0, NSWindowSharingReadOnly 1
            let kind: usize = if hide { 0 } else { 1 };
            let _: () = msg_send![window, setSharingType: kind];
        }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
fn set(_w: &winit::window::Window, _hide: bool) {}
