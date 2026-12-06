//! The side button (Settings → Side button): for people who play and talk
//! at the same time. Closing the window tucks it into a screen edge (right,
//! left or top); a small handle stays there, above games too. Clicking the
//! handle (or the chat key) slides the window out on the chat, ready to
//! type; clicking back into the game, Esc on an empty message, or the arrow
//! slides it away again.
//!
//! Cheap by design: the handle is a tiny window drawn only when its badge
//! changes; while tucked, the main window is hidden and its drawing memory
//! is given back (see memory.rs). Nothing is injected into games: like the
//! overlay, the handle is its own window ("exclusive full screen" games
//! cover it, "borderless" ones show it).

use crate::{AppWindow, DockHandle};
use slint::winit_030::{winit, WinitWindowAccessor};
use slint::{ComponentHandle, PhysicalPosition};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

/// The handle's window title (the window hook recognises it by this)
pub const TITLE: &str = "Zrzur Voice side button";
/// How long sliding takes
const SLIDE: Duration = Duration::from_millis(170);

/// What the controller tells the dock after each change
#[derive(Clone, Copy, PartialEq, Default)]
pub struct DockState {
    pub on: bool,
    /// 0 right, 1 left, 2 top
    pub side: u8,
    /// Along the edge, 0..=1
    pub place: f32,
    pub unread: i32,
    pub in_call: bool,
    /// Someone in the call is talking (the handle's light)
    pub talking: bool,
}

pub struct Dock {
    handle: DockHandle,
    main: slint::Weak<AppWindow>,
    state: DockState,
    created: bool,
    /// The main window is out at the edge (slid out from the handle)
    out: bool,
    /// The window had the focus since it slid out: losing it tucks it
    had_focus: bool,
    sliding: Rc<slint::Timer>,
    watch: slint::Timer,
    /// Where the press on the handle started (to tell a drag from a click)
    drag_from: Option<(f32, f32)>,
    dragged: bool,
}

thread_local! {
    pub static DOCK: RefCell<Option<Dock>> = const { RefCell::new(None) };
    static MAKING: Cell<bool> = const { Cell::new(false) };
    /// Called with the new place along the edge after a drag (saved)
    static ON_PLACE: RefCell<Option<Box<dyn Fn(f32)>>> = const { RefCell::new(None) };
    /// Called when the window slides out (to show the chat)
    static ON_OUT: RefCell<Option<Box<dyn Fn()>>> = const { RefCell::new(None) };
}

/// The handle window is being made (for the window hook)
pub fn making() -> bool {
    MAKING.with(|m| m.get())
}

/// The handle: no taskbar entry, never takes the focus by itself
pub fn attributes(attrs: winit::window::WindowAttributes) -> winit::window::WindowAttributes {
    if !making() {
        return attrs;
    }
    let attrs = attrs
        .with_title(TITLE)
        .with_active(false)
        .with_resizable(false)
        .with_window_level(winit::window::WindowLevel::AlwaysOnTop);
    #[cfg(windows)]
    let attrs = {
        use winit::platform::windows::WindowAttributesExtWindows;
        attrs.with_skip_taskbar(true)
    };
    attrs
}

/// A screen's area, physical pixels
#[derive(Clone, Copy)]
struct Screen {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

fn screen_of(w: &winit::window::Window) -> Option<Screen> {
    let m = w.current_monitor().or_else(|| w.primary_monitor())?;
    Some(Screen { x: m.position().x, y: m.position().y, w: m.size().width as i32, h: m.size().height as i32 })
}

fn primary(w: &winit::window::Window) -> Option<Screen> {
    let m = w.primary_monitor().or_else(|| w.current_monitor())?;
    Some(Screen { x: m.position().x, y: m.position().y, w: m.size().width as i32, h: m.size().height as i32 })
}

/// Where a window of `size` sits at the edge: (out, tucked away)
fn spots(side: u8, place: f32, s: Screen, size: (i32, i32), around: i32) -> (PhysicalPosition, PhysicalPosition) {
    let (w, h) = size;
    match side {
        // top: centred on the handle, across
        2 => {
            let x = (around - w / 2).clamp(s.x, s.x + s.w - w);
            (PhysicalPosition::new(x, s.y), PhysicalPosition::new(x, s.y - h - 8))
        }
        // left
        1 => {
            let y = (around - h / 2).clamp(s.y, s.y + s.h - h);
            (PhysicalPosition::new(s.x, y), PhysicalPosition::new(s.x - w - 8, y))
        }
        // right
        _ => {
            let _ = place;
            let y = (around - h / 2).clamp(s.y, s.y + s.h - h);
            (PhysicalPosition::new(s.x + s.w - w, y), PhysicalPosition::new(s.x + s.w + 8, y))
        }
    }
}

impl Dock {
    pub fn new(main: &AppWindow, on_place: impl Fn(f32) + 'static, on_out: impl Fn() + 'static) -> Option<Self> {
        MAKING.with(|m| m.set(true));
        let handle = DockHandle::new().map_err(|e| log::warn!("side button: {e}"));
        MAKING.with(|m| m.set(false));
        let handle = handle.ok()?;
        ON_PLACE.with(|p| *p.borrow_mut() = Some(Box::new(on_place)));
        ON_OUT.with(|p| *p.borrow_mut() = Some(Box::new(on_out)));
        handle.on_pressed(|x, y| with(|d| d.press(x, y)));
        handle.on_moved(|x, y| with(|d| d.drag(x, y)));
        handle.on_released(|| with(|d| d.release()));
        Some(Self {
            handle,
            main: main.as_weak(),
            state: DockState::default(),
            created: false,
            out: false,
            had_focus: false,
            sliding: Rc::new(slint::Timer::default()),
            watch: slint::Timer::default(),
            drag_from: None,
            dragged: false,
        })
    }

    /// The settings and badges, after each change
    pub fn update(&mut self, state: DockState) {
        let was = self.state;
        self.state = state;
        if self.handle.get_side() != state.side as i32 {
            self.handle.set_side(state.side as i32);
        }
        if self.handle.get_unread() != state.unread {
            self.handle.set_unread(state.unread);
        }
        if self.handle.get_in_call() != state.in_call {
            self.handle.set_in_call(state.in_call);
        }
        if self.handle.get_talking() != state.talking {
            self.handle.set_talking(state.talking);
        }
        if !state.on {
            if self.out {
                // turned off while out: the window stays, as a normal one
                self.out = false;
                self.watch.stop();
                if let Some(ui) = self.main.upgrade() {
                    ui.set_docked(false);
                    ui.window().with_winit_window(|w| w.set_window_level(winit::window::WindowLevel::Normal));
                }
            }
            self.show_handle(false);
            return;
        }
        if was.side != state.side || (was.place - state.place).abs() > 0.001 || !was.on {
            self.place_handle();
        }
        // the handle shows while the window is away
        let main_visible = self.main.upgrade().is_some_and(|ui| ui.window().is_visible());
        self.show_handle(!main_visible);
    }

    fn show_handle(&mut self, on: bool) {
        if on {
            if !self.created {
                if let Err(e) = self.handle.show() {
                    return log::warn!("side button: {e}");
                }
                self.created = true;
                self.handle.window().with_winit_window(native::setup);
                self.place_handle();
            } else if !self.handle.window().is_visible() {
                let _ = self.handle.show();
                self.handle.window().with_winit_window(native::setup);
                self.place_handle();
            }
        } else if self.created && self.handle.window().is_visible() {
            let _ = self.handle.hide();
        }
    }

    /// The handle on its edge, at its place along it (a little past the
    /// edge, so only its inner corners are round)
    fn place_handle(&self) {
        if !self.created {
            return;
        }
        let win = self.handle.window();
        let Some(s) = win.with_winit_window(primary).flatten() else { return };
        let size = win.size();
        let (w, h) = (size.width as i32, size.height as i32);
        let past = (6.0 * win.scale_factor()) as i32;
        let p = self.state.place.clamp(0.0, 1.0);
        let pos = match self.state.side {
            2 => PhysicalPosition::new(s.x + ((s.w - w) as f32 * p) as i32, s.y - past),
            1 => PhysicalPosition::new(s.x - past, s.y + ((s.h - h) as f32 * p) as i32),
            _ => PhysicalPosition::new(s.x + s.w - w + past, s.y + ((s.h - h) as f32 * p) as i32),
        };
        if win.position() != pos {
            win.set_position(pos);
        }
    }

    /// The middle of the handle along its edge (where the window comes out)
    fn handle_middle(&self, s: Screen) -> i32 {
        let p = self.state.place.clamp(0.0, 1.0);
        let size = self.handle.window().size();
        match self.state.side {
            2 => s.x + ((s.w - size.width as i32) as f32 * p) as i32 + size.width as i32 / 2,
            _ => s.y + ((s.h - size.height as i32) as f32 * p) as i32 + size.height as i32 / 2,
        }
    }

    fn press(&mut self, x: f32, y: f32) {
        self.drag_from = Some((x, y));
        self.dragged = false;
    }

    /// Dragging the handle moves it along its edge
    fn drag(&mut self, x: f32, y: f32) {
        let Some((fx, fy)) = self.drag_from else { return };
        let along = if self.state.side == 2 { x - fx } else { y - fy };
        if !self.dragged && along.abs() < 4.0 {
            return;
        }
        self.dragged = true;
        let win = self.handle.window();
        let Some(s) = win.with_winit_window(primary).flatten() else { return };
        let scale = win.scale_factor();
        let size = win.size();
        let pos = win.position();
        let delta = (along * scale) as i32;
        let place = if self.state.side == 2 {
            let room = (s.w - size.width as i32).max(1);
            ((pos.x + delta - s.x) as f32 / room as f32).clamp(0.0, 1.0)
        } else {
            let room = (s.h - size.height as i32).max(1);
            ((pos.y + delta - s.y) as f32 / room as f32).clamp(0.0, 1.0)
        };
        self.state.place = place;
        self.place_handle();
    }

    fn release(&mut self) {
        self.drag_from = None;
        if self.dragged {
            self.dragged = false;
            let place = self.state.place;
            ON_PLACE.with(|p| {
                if let Some(f) = p.borrow().as_ref() {
                    f(place)
                }
            });
            return;
        }
        self.slide_out();
    }

    /// Out of the edge, on top of the game, ready to type
    pub fn slide_out(&mut self) {
        let Some(ui) = self.main.upgrade() else { return };
        if self.out && ui.window().is_visible() {
            native::take_focus(&ui);
            return;
        }
        ON_OUT.with(|p| {
            if let Some(f) = p.borrow().as_ref() {
                f()
            }
        });
        ui.set_docked(true);
        ui.set_chat_focus_tick(ui.get_chat_focus_tick() + 1);
        // where: the handle's screen, the window's own size
        let Some(s) = self.handle.window().with_winit_window(primary).flatten().or_else(|| ui.window().with_winit_window(screen_of).flatten())
        else {
            return;
        };
        let _ = ui.show();
        ui.window().with_winit_window(|w| w.set_window_level(winit::window::WindowLevel::AlwaysOnTop));
        let size = ui.window().size();
        let (to, from) = spots(self.state.side, self.state.place, s, (size.width as i32, size.height as i32), self.handle_middle(s));
        ui.window().set_position(from);
        self.out = true;
        self.had_focus = false;
        self.show_handle(false);
        self.slide(from, to, false);
        native::take_focus(&ui);
        // back into the game: the window tucks itself away
        self.watch.start(slint::TimerMode::Repeated, Duration::from_millis(250), || {
            with(|d| d.check_focus());
        });
    }

    /// Back into the edge; the handle shows again
    pub fn tuck(&mut self) {
        let Some(ui) = self.main.upgrade() else { return };
        self.watch.stop();
        if !ui.window().is_visible() || !self.out {
            // a normal window (from the tray): away at once, no slide
            // across the screen
            let _ = ui.hide();
            ui.set_docked(false);
            self.out = false;
            self.show_handle(self.state.on);
            std::thread::spawn(|| {
                std::thread::sleep(Duration::from_secs(2));
                crate::memory::trim();
            });
            return;
        }
        let Some(s) = ui.window().with_winit_window(screen_of).flatten() else { return };
        let size = ui.window().size();
        let (_, away) = spots(self.state.side, self.state.place, s, (size.width as i32, size.height as i32), self.handle_middle(s));
        let from = ui.window().position();
        self.slide(from, away, true);
    }

    /// Whether the window is out at the edge now
    pub fn is_out(&self) -> bool {
        self.out
    }

    fn check_focus(&mut self) {
        let Some(ui) = self.main.upgrade() else { return };
        let focused = ui.window().with_winit_window(|w| w.has_focus()).unwrap_or(true);
        if focused {
            self.had_focus = true;
        } else if self.had_focus && self.out {
            self.tuck();
        }
    }

    fn slide(&mut self, from: PhysicalPosition, to: PhysicalPosition, hide_after: bool) {
        let main = self.main.clone();
        let start = Instant::now();
        let timer = self.sliding.clone();
        let weak = Rc::downgrade(&timer);
        timer.start(slint::TimerMode::Repeated, Duration::from_millis(12), move || {
            let t = (start.elapsed().as_secs_f32() / SLIDE.as_secs_f32()).min(1.0);
            // ease out: fast, then settles
            let e = 1.0 - (1.0 - t).powi(3);
            let x = from.x + ((to.x - from.x) as f32 * e).round() as i32;
            let y = from.y + ((to.y - from.y) as f32 * e).round() as i32;
            if let Some(ui) = main.upgrade() {
                ui.window().set_position(PhysicalPosition::new(x, y));
                if t >= 1.0 {
                    if hide_after {
                        let _ = ui.hide();
                        ui.set_docked(false);
                        ui.window().with_winit_window(|w| w.set_window_level(winit::window::WindowLevel::Normal));
                        with(|d| {
                            d.out = false;
                            d.show_handle(d.state.on);
                        });
                        // what drawing the window used goes back to the system
                        std::thread::spawn(|| {
                            std::thread::sleep(Duration::from_secs(2));
                            crate::memory::trim();
                        });
                    }
                    if let Some(t) = weak.upgrade() {
                        t.stop();
                    }
                }
            }
        });
    }
}

/// The side button is turned on
pub fn enabled() -> bool {
    let mut on = false;
    with(|d| on = d.state.on);
    on
}

/// Bring the main window to the front with the keyboard (see native)
pub fn take_focus(ui: &AppWindow) {
    native::take_focus(ui);
}

/// Run `f` on the dock, if there is one (UI thread)
pub fn with(f: impl FnOnce(&mut Dock)) {
    DOCK.with(|d| {
        if let Ok(mut d) = d.try_borrow_mut() {
            if let Some(d) = d.as_mut() {
                f(d);
            }
        }
    });
}

#[cfg(windows)]
mod native {
    use super::winit;
    use slint::winit_030::WinitWindowAccessor;
    use slint::ComponentHandle;
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
    use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, GetForegroundWindow, GetWindowLongPtrW, GetWindowThreadProcessId, SetForegroundWindow,
        SetWindowLongPtrW, SetWindowPos, GWL_EXSTYLE, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
        WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    };

    fn hwnd(w: &winit::window::Window) -> Option<HWND> {
        match w.window_handle().ok()?.as_raw() {
            RawWindowHandle::Win32(h) => Some(h.hwnd.get() as HWND),
            _ => None,
        }
    }

    /// The handle: small round corners, never activated by a click (the
    /// game keeps the keyboard until the window itself comes out), on top
    pub fn setup(w: &winit::window::Window) {
        let Some(hwnd) = hwnd(w) else { return };
        unsafe {
            const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
            const DWMWCP_ROUNDSMALL: u32 = 3;
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                &DWMWCP_ROUNDSMALL as *const u32 as *const core::ffi::c_void,
                4,
            );
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex | (WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW) as isize);
            SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
    }

    /// Bring the window to the front with the keyboard. Windows only lets
    /// the app in front hand the focus over: for a moment we share the
    /// game's input queue, which counts as that.
    pub fn take_focus(ui: &crate::AppWindow) {
        ui.window().with_winit_window(|w| {
            let Some(hwnd) = hwnd(w) else { return };
            unsafe {
                let fg = GetForegroundWindow();
                if fg == hwnd {
                    return;
                }
                let theirs = GetWindowThreadProcessId(fg, std::ptr::null_mut());
                let ours = GetCurrentThreadId();
                let attached = theirs != 0 && theirs != ours && AttachThreadInput(ours, theirs, 1) != 0;
                BringWindowToTop(hwnd);
                SetForegroundWindow(hwnd);
                if attached {
                    AttachThreadInput(ours, theirs, 0);
                }
            }
            w.focus_window();
        });
    }
}

#[cfg(not(windows))]
mod native {
    use super::winit;
    use slint::winit_030::WinitWindowAccessor;
    use slint::ComponentHandle;

    pub fn setup(_w: &winit::window::Window) {}

    pub fn take_focus(ui: &crate::AppWindow) {
        ui.window().with_winit_window(|w| w.focus_window());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_comes_out_of_its_edge() {
        let s = Screen { x: 0, y: 0, w: 1920, h: 1080 };
        // right: flush with the edge, centred on the handle, kept on screen
        let (out, away) = spots(0, 0.5, s, (400, 600), 540);
        assert_eq!((out.x, out.y), (1520, 240));
        assert!(away.x >= 1920);
        let (out, _) = spots(0, 0.0, s, (400, 600), 20);
        assert_eq!(out.y, 0);
        // left
        let (out, away) = spots(1, 0.5, s, (400, 600), 1070);
        assert_eq!((out.x, out.y), (0, 480));
        assert!(away.x + 400 <= 0);
        // top
        let (out, away) = spots(2, 0.5, s, (400, 600), 960);
        assert_eq!((out.x, out.y), (760, 0));
        assert!(away.y + 600 <= 0);
    }
}
