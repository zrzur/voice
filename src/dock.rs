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
/// The tab, in logical pixels: (across the edge, along it); it matches
/// DockHandle in app.slint
const TAB: (f64, f64) = (28.0, 56.0);
/// The rounding of its outer corners (the side on the edge stays straight)
const TAB_CORNER: f64 = 9.0;

/// The tab's size in pixels on its side (0 right, 1 left, 2 top)
fn tab_size(side: u8, scale: f64) -> (i32, i32) {
    let (across, along) = ((TAB.0 * scale).round() as i32, (TAB.1 * scale).round() as i32);
    if side == 2 {
        (along, across)
    } else {
        (across, along)
    }
}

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
    /// Slide away by itself once you click back into the game
    pub autotuck: bool,
}

pub struct Dock {
    handle: DockHandle,
    main: slint::Weak<AppWindow>,
    state: DockState,
    created: bool,
    /// Left out of screen captures as `privacy::HIDE` says (when last set)
    private: Option<bool>,
    /// The main window is out at the edge (slid out from the handle)
    out: bool,
    /// The window had the focus since it slid out: losing it tucks it
    had_focus: bool,
    /// Counts slides out and tucks: a step planned for one (the reveal two
    /// frames after showing) is dropped when another came since
    round: u32,
    /// When the window last slid out (a refused focus is asked for again)
    out_since: Option<Instant>,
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
            private: None,
            out: false,
            had_focus: false,
            round: 0,
            out_since: None,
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
            // another edge: another shape (straight on the edge's side)
            if self.created {
                let side = state.side;
                self.handle.window().with_winit_window(|w| native::setup(w, side));
            }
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
        // the handle shows as soon as the side button is on, except while
        // the window is out at the edge in front of it
        self.show_handle(!self.out);
    }

    fn show_handle(&mut self, on: bool) {
        if on {
            if !self.created {
                if let Err(e) = self.handle.show() {
                    return log::warn!("side button: {e}");
                }
                self.created = true;
                let side = self.state.side;
                self.handle.window().with_winit_window(|w| native::setup(w, side));
                self.place_handle();
            } else if !self.handle.window().is_visible() {
                let _ = self.handle.show();
                let side = self.state.side;
                self.handle.window().with_winit_window(|w| native::setup(w, side));
                self.place_handle();
            }
            // out of streams and recordings (or back in), as Settings says
            let hide = crate::privacy::HIDE.load(std::sync::atomic::Ordering::Relaxed);
            if self.created && self.private != Some(hide) {
                self.handle.window().with_winit_window(crate::privacy::apply);
                self.private = Some(hide);
            }
        } else if self.created && self.handle.window().is_visible() {
            let _ = self.handle.hide();
        }
    }

    /// The handle on its edge, at its place along it, touching the edge
    fn place_handle(&self) {
        if !self.created {
            return;
        }
        let win = self.handle.window();
        let Some(s) = win.with_winit_window(primary).flatten() else { return };
        // from the side, not the window (it may not have resized yet)
        let (w, h) = tab_size(self.state.side, win.scale_factor() as f64);
        let past = 0;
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
        let (w, h) = tab_size(self.state.side, self.handle.window().scale_factor() as f64);
        match self.state.side {
            2 => s.x + ((s.w - w) as f32 * p) as i32 + w / 2,
            _ => s.y + ((s.h - h) as f32 * p) as i32 + h / 2,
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
        // a small slip of the hand is still a click
        if !self.dragged && along.abs() < 7.0 {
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
        let size = ui.window().size();
        let (to, from) = spots(self.state.side, self.state.place, s, (size.width as i32, size.height as i32), self.handle_middle(s));
        // in place before it shows, with no taskbar button (it would blink
        // under the game each time), and unseen until its first picture is
        // drawn: no white frame
        ui.window().set_position(from);
        ui.window().with_winit_window(|w| native::before_out(w));
        let _ = ui.show();
        ui.window().with_winit_window(|w| w.set_window_level(winit::window::WindowLevel::AlwaysOnTop));
        ui.window().request_redraw();
        self.out = true;
        self.had_focus = false;
        self.out_since = Some(Instant::now());
        self.round = self.round.wrapping_add(1);
        let round = self.round;
        self.show_handle(false);
        // two frames later it is drawn: seen, and on its way (unless it was
        // tucked again in between: then it stays away)
        let main = self.main.clone();
        slint::Timer::single_shot(Duration::from_millis(32), move || {
            let Some(ui) = main.upgrade() else { return };
            let mut still = false;
            with(|d| still = d.out && d.round == round);
            if !still {
                return;
            }
            ui.window().with_winit_window(|w| native::reveal(w));
            with(|d| d.slide(from, to, false));
            native::take_focus(&ui);
        });
        // back into the game: the window tucks itself away
        self.watch.start(slint::TimerMode::Repeated, Duration::from_millis(250), || {
            with(|d| d.check_focus());
        });
    }

    /// Back into the edge; the handle shows again
    pub fn tuck(&mut self) {
        let Some(ui) = self.main.upgrade() else { return };
        self.watch.stop();
        self.round = self.round.wrapping_add(1);
        self.out_since = None;
        if !ui.window().is_visible() || !self.out {
            // a normal window (from the tray): away at once, no slide
            // across the screen
            let _ = ui.hide();
            ui.window().with_winit_window(|w| native::after_in(w));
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
            self.out_since = None;
        } else if self.had_focus && self.out && self.state.autotuck {
            self.tuck();
        } else if self.out && self.out_since.is_some_and(|t| t.elapsed() > Duration::from_millis(900)) {
            // Windows refused to hand the focus over (a game holding it):
            // ask once more, so the window can tuck itself when left
            self.out_since = None;
            native::take_focus(&ui);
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
                        ui.window().with_winit_window(|w| {
                            w.set_window_level(winit::window::WindowLevel::Normal);
                            native::after_in(w);
                        });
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
    use windows_sys::Win32::Graphics::Gdi::{CreateRoundRectRgn, SetWindowRgn};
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

    /// The handle: a tab on the screen's edge, straight where it touches
    /// the edge and rounded outside (no frame, corners or shadow from
    /// Windows), never activated by a click (the game keeps the keyboard
    /// until the window itself comes out), on top
    pub fn setup(w: &winit::window::Window, side: u8) {
        let Some(hwnd) = hwnd(w) else { return };
        let (width, height) = super::tab_size(side, w.scale_factor());
        unsafe {
            const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
            const DWMWCP_DONOTROUND: u32 = 1;
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                &DWMWCP_DONOTROUND as *const u32 as *const core::ffi::c_void,
                4,
            );
            // the window's outer corners are cut round (as drawn in
            // DockHandle): what is outside them is not there (clicks go
            // through to the game). The rounded box reaches past the edge
            // side, so the corners there stay square against the screen.
            if width > 4 && height > 4 {
                let r = (super::TAB_CORNER * w.scale_factor()).round() as i32;
                let (l, t, rr, b) = match side {
                    1 => (-r, 0, width + 1, height + 1),
                    2 => (0, -r, width + 1, height + 1),
                    _ => (0, 0, width + r, height + 1),
                };
                let rgn = CreateRoundRectRgn(l, t, rr, b, 2 * r, 2 * r);
                if !rgn.is_null() {
                    // the system owns the region from here
                    SetWindowRgn(hwnd, rgn, 1);
                }
            }
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex | (WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW) as isize);
            SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
    }

    /// Before the main window comes out of the edge: no taskbar button
    /// while it is out (shown and hidden each time, it blinks there), the
    /// background dark (never a white frame) and unseen until drawn
    pub fn before_out(w: &winit::window::Window) {
        let Some(hwnd) = hwnd(w) else { return };
        unsafe {
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            if ex & WS_EX_TOOLWINDOW as isize == 0 {
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex | WS_EX_TOOLWINDOW as isize);
            }
            dark_class(hwnd);
            cloak(hwnd, true);
        }
    }

    /// Drawn: seen
    pub fn reveal(w: &winit::window::Window) {
        let Some(hwnd) = hwnd(w) else { return };
        unsafe { cloak(hwnd, false) };
    }

    /// Back in the edge (hidden): a normal window again for the next time it
    /// opens from the tray
    pub fn after_in(w: &winit::window::Window) {
        let Some(hwnd) = hwnd(w) else { return };
        unsafe {
            cloak(hwnd, false);
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            if ex & WS_EX_TOOLWINDOW as isize != 0 {
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex & !(WS_EX_TOOLWINDOW as isize));
            }
        }
    }

    unsafe fn cloak(hwnd: HWND, on: bool) {
        const DWMWA_CLOAK: u32 = 13;
        let v: i32 = on as i32;
        DwmSetWindowAttribute(hwnd, DWMWA_CLOAK, &v as *const i32 as *const core::ffi::c_void, 4);
    }

    /// The window class paints the app's background, not white, before the
    /// first picture (once per process)
    unsafe fn dark_class(hwnd: HWND) {
        use std::sync::atomic::{AtomicBool, Ordering};
        use windows_sys::Win32::Graphics::Gdi::CreateSolidBrush;
        use windows_sys::Win32::UI::WindowsAndMessaging::{SetClassLongPtrW, GCLP_HBRBACKGROUND};
        static DONE: AtomicBool = AtomicBool::new(false);
        if DONE.swap(true, Ordering::Relaxed) {
            return;
        }
        // #0D0E16 as 0x00BBGGRR
        let brush = CreateSolidBrush(0x0016_0E0D);
        if !brush.is_null() {
            SetClassLongPtrW(hwnd, GCLP_HBRBACKGROUND, brush as isize);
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

    pub fn setup(_w: &winit::window::Window, _side: u8) {}
    pub fn before_out(_w: &winit::window::Window) {}
    pub fn reveal(_w: &winit::window::Window) {}
    pub fn after_in(_w: &winit::window::Window) {}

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
