//! The overlay: who is in the call, small, in a corner over a full-screen
//! game. It must never get in the game's way:
//!
//! - clicks go through it to the game, and it never takes the keyboard;
//! - it is not in the taskbar or Alt-Tab, and stays above the game;
//! - it is drawn only when something changes (who talks, who joins).
//!
//! It is its own window, not drawn inside the game: nothing is injected, so
//! anti-cheat has nothing to object to. Games in "borderless" or "windowed
//! full screen" show it; "exclusive full screen" covers it.
//!
//! See-through: on Windows the overlay is a layered window fed with real
//! see-through pixels (Slint draws it into a buffer with alpha, Windows
//! blends it over the game): soft edges, see-through labels, nothing around
//! them. macOS: a filter makes the black background clear, and the panel is
//! faded as a whole.

use crate::settings::Settings;
use crate::{OverlayWindow, Person};
use slint::winit_030::{winit, WinitWindowAccessor};
use slint::{ComponentHandle, Model as _, ModelRc, VecModel};
use std::time::Duration;

/// The window title the window hook recognises the overlay by
pub const TITLE: &str = "Zrzur Voice overlay";

/// A screen area in physical pixels
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Area {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

/// What is in front right now
#[derive(Default)]
struct Front {
    /// A window of another app covers its whole screen (a game)
    full_screen: bool,
    /// Zrzur Voice itself is in front: its own window shows the call
    ours: bool,
    /// The screen of the window in front, when known
    area: Option<Area>,
}

pub struct Overlay {
    ui: OverlayWindow,
    people: std::rc::Rc<VecModel<Person>>,
    /// Shown once through Slint, so the native window exists
    created: bool,
    shown: bool,
    want: bool,
    always: bool,
    corner: u8,
    opacity: f32,
    timer: slint::Timer,
    /// Draws again a moment after a change (a new size, a picture that came)
    again: slint::Timer,
    /// What Windows shows now (drawn again only when it changes)
    #[cfg(windows)]
    painted: Vec<u8>,
    /// Left out of screen captures as `privacy::HIDE` says (when last set)
    private: Option<bool>,
}

/// The most people listed; the rest are "+N more"
const MAX_SHOWN: usize = 8;

impl Overlay {
    pub fn new(pictures: ModelRc<slint::Image>) -> Option<Self> {
        // the window hook runs inside new(), before the title is set
        MAKING.with(|m| m.set(true));
        let ui = OverlayWindow::new().map_err(|e| log::warn!("overlay: {e}"));
        MAKING.with(|m| m.set(false));
        let ui = ui.ok()?;
        ui.global::<crate::Pictures>().set_list(pictures);
        ui.set_clear(cfg!(windows));
        ui.set_keyed(cfg!(target_os = "macos"));
        let people = std::rc::Rc::new(VecModel::<Person>::default());
        ui.set_people(ModelRc::from(people.clone()));
        Some(Self {
            ui,
            people,
            created: false,
            shown: false,
            want: false,
            always: false,
            corner: 0,
            opacity: 0.85,
            timer: slint::Timer::default(),
            again: slint::Timer::default(),
            #[cfg(windows)]
            painted: Vec::new(),
            private: None,
        })
    }

    /// The call's people and the settings, after each change
    pub fn update(&mut self, people: &[Person], settings: &Settings, in_call: bool) {
        let mut list: Vec<Person> = people
            .iter()
            .filter(|p| !settings.overlay_speaking_only || p.speaking)
            .cloned()
            .collect();
        let more = list.len().saturating_sub(MAX_SHOWN) as i32;
        list.truncate(MAX_SHOWN);
        // anything that changes what is drawn (only then is it painted:
        // a call sends updates many times a second)
        let mut touched = false;
        if self.ui.get_more() != more {
            self.ui.set_more(more);
            touched = true;
        }
        // only while someone else is in the call with you (alone, there is
        // nobody to show), and only when there is someone to list
        let others = people.iter().any(|p| !p.me);
        let want = settings.overlay && in_call && others && !list.is_empty();
        // only touch the model when something changed: no redraw otherwise
        let same = self.people.row_count() == list.len()
            && list.iter().enumerate().all(|(i, p)| self.people.row_data(i).as_ref() == Some(p));
        if !same {
            self.people.set_vec(list);
            touched = true;
        }
        let scale = match settings.overlay_size {
            0 => 0.85,
            2 => 1.25,
            _ => 1.0,
        };
        if self.ui.get_scale() != scale {
            self.ui.set_scale(scale);
            touched = true;
        }
        if self.ui.get_corner() != settings.overlay_corner as i32 {
            self.ui.set_corner(settings.overlay_corner as i32);
            touched = true;
        }
        let opacity = settings.overlay_opacity.clamp(0.3, 1.0);
        let changed = self.always != settings.overlay_always
            || self.corner != settings.overlay_corner
            || (self.opacity - opacity).abs() > 0.005;
        self.always = settings.overlay_always;
        self.corner = settings.overlay_corner;
        self.opacity = opacity;

        if want != self.want || changed {
            touched = true;
            self.want = want;
            if want {
                // look again each second: games come and go
                self.timer.start(slint::TimerMode::Repeated, Duration::from_secs(1), || {
                    OVERLAY.with(|o| {
                        if let Some(o) = o.borrow_mut().as_mut() {
                            o.refresh();
                        }
                    })
                });
            } else {
                self.timer.stop();
            }
            if changed && self.created {
                self.setup();
            }
            self.refresh();
        } else if want && !same {
            // a bottom corner keeps its place as the list grows
            self.place(None);
        }
        if touched {
            self.paint_soon();
        }
        // Settings changed while it is on screen: in or out of captures now
        if self.shown {
            self.keep_private();
        }
    }

    /// Draw now, and once more a moment later (a size change reaches the
    /// window after a moment; pictures arrive on their own)
    fn paint_soon(&mut self) {
        self.paint();
        self.again.start(slint::TimerMode::SingleShot, Duration::from_millis(150), || {
            OVERLAY.with(|o| {
                if let Some(o) = o.borrow_mut().as_mut() {
                    o.paint();
                }
            })
        });
    }

    /// Windows: hand the overlay's pixels, with their see-through parts, to
    /// the layered window (only when something changed). Elsewhere the
    /// window draws itself.
    fn paint(&mut self) {
        #[cfg(windows)]
        {
            if !self.created || !self.shown {
                return;
            }
            let shot = match self.ui.window().take_snapshot() {
                Ok(shot) => shot,
                Err(e) => return log::debug!("overlay: {e}"),
            };
            let bytes = shot.as_bytes();
            if bytes == self.painted.as_slice() {
                return;
            }
            let opacity = self.opacity;
            let done = self
                .ui
                .window()
                .with_winit_window(|w| native::paint(w, bytes, shot.width(), shot.height(), opacity))
                .unwrap_or(false);
            if done {
                self.painted = bytes.to_vec();
            }
        }
    }

    /// Show or hide for what is in front now, in the right place
    fn refresh(&mut self) {
        let front = native::front();
        let show = self.want && !front.ours && (front.full_screen || self.always);
        if !show {
            self.set_shown(false);
            return;
        }
        if !self.created {
            // the first show makes the native window (not focused, not in
            // the taskbar: see the window hook in main.rs)
            #[cfg(target_os = "macos")]
            native::allow_over_full_screen();
            if let Err(e) = self.ui.show() {
                log::warn!("overlay: {e}");
                return;
            }
            self.created = true;
            self.shown = true;
            self.setup();
        }
        self.place(front.area);
        self.set_shown(true);
        // a picture may have come since the last look
        self.paint();
    }

    /// Clicks through, never focused, on top, see-through
    fn setup(&mut self) {
        let opacity = self.opacity;
        self.ui.window().with_winit_window(|w| native::setup(w, opacity));
        // the new opacity (and, the first time, the first picture)
        #[cfg(windows)]
        self.painted.clear();
        self.paint();
    }

    fn set_shown(&mut self, on: bool) {
        if !self.created || self.shown == on {
            return;
        }
        self.shown = on;
        self.ui.window().with_winit_window(|w| native::show(w, on));
        if on {
            self.keep_private();
            self.paint();
        }
    }

    /// Out of streams, recordings and screenshots (or back in), as Settings says
    fn keep_private(&mut self) {
        let hide = crate::privacy::HIDE.load(std::sync::atomic::Ordering::Relaxed);
        if self.created && self.private != Some(hide) {
            self.ui.window().with_winit_window(crate::privacy::apply);
            self.private = Some(hide);
        }
    }

    /// Into the chosen corner of the screen the game is on
    fn place(&self, area: Option<Area>) {
        if !self.created {
            return;
        }
        let window = self.ui.window();
        let Some(area) = area.or_else(|| {
            window
                .with_winit_window(|w| w.current_monitor().or_else(|| w.primary_monitor()))
                .flatten()
                .map(|m| Area { x: m.position().x, y: m.position().y, w: m.size().width, h: m.size().height })
        }) else {
            return;
        };
        let size = window.size();
        let margin = (16.0 * window.scale_factor()) as i32;
        let right = self.corner == 1 || self.corner == 3;
        let bottom = self.corner >= 2;
        let x = if right { area.x + area.w as i32 - size.width as i32 - margin } else { area.x + margin };
        // below the top edge, where games put little; above the taskbar
        let y = if bottom { area.y + area.h as i32 - size.height as i32 - margin * 4 } else { area.y + margin * 2 };
        let pos = slint::PhysicalPosition::new(x, y);
        if window.position() != pos {
            window.set_position(pos);
        }
    }
}

thread_local! {
    pub static OVERLAY: std::cell::RefCell<Option<Overlay>> = const { std::cell::RefCell::new(None) };
}

thread_local! {
    /// The overlay window is being made: for the window hook
    static MAKING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Is the overlay window being made right now (for the window hook)?
pub fn making() -> bool {
    MAKING.with(|m| m.get())
}

/// Only for the overlay window: made without focus and kept out of the
/// taskbar from the start (the window hook in main.rs)
pub fn attributes(attrs: winit::window::WindowAttributes) -> winit::window::WindowAttributes {
    if !MAKING.with(|m| m.get()) {
        return attrs;
    }
    let attrs = attrs.with_title(TITLE).with_active(false).with_resizable(false);
    #[cfg(windows)]
    let attrs = {
        use winit::platform::windows::WindowAttributesExtWindows;
        attrs.with_skip_taskbar(true)
    };
    attrs
}

#[cfg(windows)]
mod native {
    use super::{winit, Area, Front};
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::Foundation::{HWND, POINT, RECT, SIZE};
    use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
    use windows_sys::Win32::Graphics::Gdi::{
        CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetMonitorInfoW, MonitorFromWindow, SelectObject,
        AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, MONITORINFO,
        MONITOR_DEFAULTTONEAREST,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetClassNameW, GetDesktopWindow, GetForegroundWindow, GetShellWindow, GetWindowLongPtrW, GetWindowRect,
        GetWindowThreadProcessId, IsZoomed, SetWindowLongPtrW, SetWindowPos, ShowWindow, UpdateLayeredWindow,
        GWL_EXSTYLE, GWL_STYLE, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SW_HIDE, SW_SHOWNOACTIVATE,
        ULW_ALPHA, WS_CAPTION, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT,
    };

    fn hwnd(w: &winit::window::Window) -> Option<HWND> {
        match w.window_handle().ok()?.as_raw() {
            RawWindowHandle::Win32(h) => Some(h.hwnd.get() as HWND),
            _ => None,
        }
    }

    /// Opacity comes with each picture (paint)
    pub fn setup(w: &winit::window::Window, _opacity: f32) {
        let _ = w.set_cursor_hittest(false);
        let Some(hwnd) = hwnd(w) else { return };
        unsafe {
            // Windows 11 draws a 1 px border, round corners and a shadow
            // around top-level windows: none of them here, only the people
            const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
            const DWMWA_BORDER_COLOR: u32 = 34;
            const DWMWCP_DONOTROUND: u32 = 1;
            const DWMWA_COLOR_NONE: u32 = 0xFFFF_FFFE;
            for (attr, value) in [(DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND), (DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE)] {
                DwmSetWindowAttribute(hwnd, attr, &value as *const u32 as *const core::ffi::c_void, 4);
            }
            // layered: from now on Windows shows only what paint hands it
            // (the window's own drawing is not shown)
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            let want = (WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW) as isize;
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex | want);
            SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
    }

    /// Show gba (straight alpha, width x height, the window's size)
    /// as the window, each pixel as see-through as it is, the whole faded to
    /// opacity. False if Windows refused.
    pub fn paint(w: &winit::window::Window, rgba: &[u8], width: u32, height: u32, opacity: f32) -> bool {
        let Some(hwnd) = hwnd(w) else { return false };
        if width == 0 || height == 0 || rgba.len() != (width * height * 4) as usize {
            return false;
        }
        unsafe {
            let mut info: BITMAPINFO = std::mem::zeroed();
            info.bmiHeader = BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                // top-down rows, as the picture
                biHeight: -(height as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..std::mem::zeroed()
            };
            let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
            let bitmap = CreateDIBSection(std::ptr::null_mut(), &info, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
            if bitmap.is_null() || bits.is_null() {
                return false;
            }
            // Windows wants blue, green, red, alpha, with the colour already
            // multiplied by the alpha
            let out = std::slice::from_raw_parts_mut(bits as *mut u8, rgba.len());
            for (o, px) in out.as_chunks_mut::<4>().0.iter_mut().zip(rgba.as_chunks::<4>().0) {
                let a = px[3] as u32;
                let mul = |c: u8| ((c as u32 * a + 127) / 255) as u8;
                o[0] = mul(px[2]);
                o[1] = mul(px[1]);
                o[2] = mul(px[0]);
                o[3] = a as u8;
            }
            let dc = CreateCompatibleDC(std::ptr::null_mut());
            let old = SelectObject(dc, bitmap);
            let size = SIZE { cx: width as i32, cy: height as i32 };
            let from = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: (opacity.clamp(0.0, 1.0) * 255.0).round() as u8,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let ok = UpdateLayeredWindow(hwnd, std::ptr::null_mut(), std::ptr::null(), &size, dc, &from, 0, &blend, ULW_ALPHA);
            SelectObject(dc, old);
            DeleteDC(dc);
            DeleteObject(bitmap);
            if ok == 0 {
                log::debug!("overlay: UpdateLayeredWindow: {}", std::io::Error::last_os_error());
            }
            ok != 0
        }
    }

    pub fn show(w: &winit::window::Window, on: bool) {
        let Some(hwnd) = hwnd(w) else { return };
        unsafe {
            if on {
                // winit's own show would take the focus from the game
                ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            } else {
                ShowWindow(hwnd, SW_HIDE);
            }
        }
    }

    pub(super) fn front() -> Front {
        unsafe {
            let fg = GetForegroundWindow();
            if fg.is_null() || fg == GetShellWindow() || fg == GetDesktopWindow() {
                return Front::default();
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(fg, &mut pid);
            if pid == GetCurrentProcessId() {
                return Front { ours: true, ..Default::default() };
            }
            // the desktop behind the icons
            let mut class = [0u16; 32];
            let n = GetClassNameW(fg, class.as_mut_ptr(), class.len() as i32);
            let class = String::from_utf16_lossy(&class[..n.max(0) as usize]);
            if class == "WorkerW" || class == "Progman" || class == "Shell_TrayWnd" {
                return Front::default();
            }
            let monitor = MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST);
            let mut info: MONITORINFO = std::mem::zeroed();
            info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(monitor, &mut info) == 0 {
                return Front::default();
            }
            let m = info.rcMonitor;
            let area = Area { x: m.left, y: m.top, w: (m.right - m.left) as u32, h: (m.bottom - m.top) as u32 };
            let mut r: RECT = std::mem::zeroed();
            // a maximised app with a title bar (a browser, this chat app)
            // also covers the screen when the taskbar hides itself: it is
            // not a game
            let style = GetWindowLongPtrW(fg, GWL_STYLE) as u32;
            let app_window = IsZoomed(fg) != 0 && style & WS_CAPTION == WS_CAPTION;
            let full_screen = !app_window
                && GetWindowRect(fg, &mut r) != 0
                && r.left <= m.left
                && r.top <= m.top
                && r.right >= m.right
                && r.bottom >= m.bottom;
            Front { full_screen, ours: false, area: Some(area) }
        }
    }
}

#[cfg(target_os = "macos")]
mod native {
    use super::{winit, Front};
    use objc2::runtime::{AnyClass, AnyObject, Bool, Sel};
    use objc2::{class, msg_send, sel};
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

    fn ns_window(w: &winit::window::Window) -> Option<*mut AnyObject> {
        match w.window_handle().ok()?.as_raw() {
            RawWindowHandle::AppKit(h) => {
                let view = h.ns_view.as_ptr() as *mut AnyObject;
                let window: *mut AnyObject = unsafe { msg_send![view, window] };
                (!window.is_null()).then_some(window)
            }
            _ => None,
        }
    }

    pub fn setup(w: &winit::window::Window, opacity: f32) {
        let _ = w.set_cursor_hittest(false);
        let Some(win) = ns_window(w) else { return };
        unsafe {
            // NSStatusWindowLevel: above full-screen apps' windows
            let _: () = msg_send![win, setLevel: 25isize];
            // every desktop, beside full-screen apps, not in Cmd-` cycling
            let behaviour: usize = (1 << 0) | (1 << 4) | (1 << 6) | (1 << 8);
            let _: () = msg_send![win, setCollectionBehavior: behaviour];
            let _: () = msg_send![win, setAlphaValue: opacity as f64];
            let _: () = msg_send![win, setHasShadow: false];
            let _: () = msg_send![win, setHidesOnDeactivate: false];
            // only the pills: the black background becomes clear
            let _: () = msg_send![win, setOpaque: false];
            let clear: *mut AnyObject = msg_send![class!(NSColor), clearColor];
            let _: () = msg_send![win, setBackgroundColor: clear];
            let view: *mut AnyObject = msg_send![win, contentView];
            if view.is_null() {
                return;
            }
            let _: () = msg_send![view, setLayerUsesCoreImageFilters: true];
            let layer: *mut AnyObject = msg_send![view, layer];
            if let (false, Some(filter)) = (layer.is_null(), black_to_clear()) {
                let filters: *mut AnyObject = msg_send![class!(NSArray), arrayWithObject: filter];
                let _: () = msg_send![layer, setFilters: filters];
            }
        }
    }

    /// A colour cube that keeps every colour but black, which turns clear
    /// (the renderer draws opaque pixels only)
    fn black_to_clear() -> Option<*mut AnyObject> {
        const N: usize = 32;
        let mut cube = Vec::with_capacity(N * N * N * 4);
        for b in 0..N {
            for g in 0..N {
                for r in 0..N {
                    let a = if r + g + b == 0 { 0.0 } else { 1.0 };
                    let step = |v: usize| v as f32 / (N - 1) as f32 * a;
                    cube.extend_from_slice(&[step(r), step(g), step(b), a]);
                }
            }
        }
        unsafe {
            let filter: *mut AnyObject =
                msg_send![class!(CIFilter), filterWithName: key(c"CIColorCube")];
            if filter.is_null() {
                return None;
            }
            let size: *mut AnyObject = msg_send![class!(NSNumber), numberWithUnsignedLong: N];
            let _: () = msg_send![filter, setValue: size, forKey: key(c"inputCubeDimension")];
            let data: *mut AnyObject = msg_send![
                class!(NSData),
                dataWithBytes: cube.as_ptr() as *const std::ffi::c_void,
                length: cube.len() * 4
            ];
            let _: () = msg_send![filter, setValue: data, forKey: key(c"inputCubeData")];
            Some(filter)
        }
    }

    pub fn show(w: &winit::window::Window, on: bool) {
        let Some(win) = ns_window(w) else { return };
        unsafe {
            if on {
                // in front without taking the keyboard or activating the app
                let _: () = msg_send![win, orderFrontRegardless];
            } else {
                let _: () = msg_send![win, orderOut: std::ptr::null::<AnyObject>()];
            }
        }
    }

    pub(super) fn front() -> Front {
        unsafe {
            let workspace: *mut AnyObject = msg_send![class!(NSWorkspace), sharedWorkspace];
            let app: *mut AnyObject = msg_send![workspace, frontmostApplication];
            if app.is_null() {
                return Front::default();
            }
            let pid: i32 = msg_send![app, processIdentifier];
            if pid as u32 == std::process::id() {
                return Front { ours: true, ..Default::default() };
            }
            // a full-screen game or app: its front window covers a whole
            // screen (native full screen, or a borderless full-screen window)
            Front { full_screen: covers_a_screen(pid), ours: false, area: None }
        }
    }

    /// macOS shows only panels that do not activate their app over another
    /// app's full-screen desktop (a game). winit makes plain windows, so its
    /// window class answers "non-activating panel" for the overlay alone,
    /// before the overlay window is made and first shown.
    pub fn allow_over_full_screen() {
        use std::sync::atomic::{AtomicBool, Ordering};
        static DONE: AtomicBool = AtomicBool::new(false);
        if DONE.load(Ordering::Relaxed) {
            return;
        }
        unsafe {
            // made by winit with the app's first window
            let Some(class) = AnyClass::get("WinitWindow") else {
                log::warn!("overlay: no WinitWindow class yet");
                return;
            };
            DONE.store(true, Ordering::Relaxed);
            #[cfg(target_arch = "aarch64")]
            let types = c"B@:";
            #[cfg(not(target_arch = "aarch64"))]
            let types = c"c@:";
            let added = class_addMethod(
                class,
                sel!(_isNonactivatingPanel),
                is_overlay as *const std::ffi::c_void,
                types.as_ptr(),
            );
            if added.is_false() {
                log::warn!("overlay: could not mark the overlay as a panel");
            }
        }
    }

    extern "C" fn is_overlay(this: *mut AnyObject, _cmd: Sel) -> Bool {
        unsafe {
            let title: *mut AnyObject = msg_send![this, title];
            if title.is_null() {
                return Bool::NO;
            }
            let text: *const std::ffi::c_char = msg_send![title, UTF8String];
            let yes = !text.is_null() && std::ffi::CStr::from_ptr(text).to_bytes() == super::TITLE.as_bytes();
            Bool::new(yes)
        }
    }

    extern "C" {
        fn class_addMethod(
            class: &AnyClass,
            name: Sel,
            imp: *const std::ffi::c_void,
            types: *const std::ffi::c_char,
        ) -> Bool;
    }

    // CIFilter for black_to_clear
    #[link(name = "CoreImage", kind = "framework")]
    extern "C" {}

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGWindowListCopyWindowInfo(option: u32, relative_to: u32) -> *mut AnyObject;
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFRelease(cf: *mut AnyObject);
    }

    unsafe fn key(name: &std::ffi::CStr) -> *mut AnyObject {
        msg_send![class!(NSString), stringWithUTF8String: name.as_ptr()]
    }

    unsafe fn number(dict: *mut AnyObject, name: &std::ffi::CStr) -> Option<f64> {
        let value: *mut AnyObject = msg_send![dict, objectForKey: key(name)];
        (!value.is_null()).then(|| msg_send![value, doubleValue])
    }

    /// Whether a window of `pid` fills one of the screens.
    fn covers_a_screen(pid: i32) -> bool {
        unsafe {
            let screens: *mut AnyObject = msg_send![class!(NSScreen), screens];
            let n: usize = msg_send![screens, count];
            let frames: Vec<objc2_frame::Rect> = (0..n)
                .map(|i| {
                    let s: *mut AnyObject = msg_send![screens, objectAtIndex: i];
                    msg_send![s, frame]
                })
                .collect();
            // on screen only, without the desktop
            let list = CGWindowListCopyWindowInfo((1 << 0) | (1 << 4), 0);
            if list.is_null() {
                return false;
            }
            let count: usize = msg_send![list, count];
            let mut covers = false;
            for i in 0..count {
                let w: *mut AnyObject = msg_send![list, objectAtIndex: i];
                if number(w, c"kCGWindowOwnerPID") != Some(pid as f64)
                    || number(w, c"kCGWindowLayer") != Some(0.0)
                {
                    continue;
                }
                let b: *mut AnyObject = msg_send![w, objectForKey: key(c"kCGWindowBounds")];
                if b.is_null() {
                    continue;
                }
                let (x, width, height) = (
                    number(b, c"X").unwrap_or(-1.0),
                    number(b, c"Width").unwrap_or(0.0),
                    number(b, c"Height").unwrap_or(0.0),
                );
                if frames.iter().any(|f| {
                    (f.x - x).abs() < 1.0 && (f.w - width).abs() < 1.0 && (f.h - height).abs() < 1.0
                }) {
                    covers = true;
                    break;
                }
            }
            CFRelease(list);
            covers
        }
    }

    mod objc2_frame {
        use objc2::encode::{Encode, Encoding};
        #[repr(C)]
        #[derive(Clone, Copy)]
        pub struct Rect {
            pub x: f64,
            pub y: f64,
            pub w: f64,
            pub h: f64,
        }
        unsafe impl Encode for Rect {
            const ENCODING: Encoding = Encoding::Struct(
                "CGRect",
                &[
                    Encoding::Struct("CGPoint", &[f64::ENCODING, f64::ENCODING]),
                    Encoding::Struct("CGSize", &[f64::ENCODING, f64::ENCODING]),
                ],
            );
        }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod native {
    use super::{winit, Front};

    pub fn setup(w: &winit::window::Window, _opacity: f32) {
        let _ = w.set_cursor_hittest(false);
    }

    pub fn show(w: &winit::window::Window, on: bool) {
        w.set_visible(on);
    }

    /// Not known here: only "outside games too" shows it on Linux
    pub(super) fn front() -> Front {
        Front::default()
    }
}
