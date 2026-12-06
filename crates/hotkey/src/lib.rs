//! Listen to keys and mouse buttons anywhere on the system, for push to
//! talk while a game has focus. Listen only: the game still gets the key.
//!
//! - macOS: a listen-only Quartz event tap (needs "Input Monitoring").
//! - Windows: low-level keyboard and mouse hooks.
//!
//! Left and right mouse buttons are never reported (they would make a
//! useless push-to-talk key); the middle and side buttons are.

use std::sync::{Mutex, OnceLock};

/// A key (platform key code) or a mouse button (2 = middle, 3/4 = side).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Input {
    Key(u32),
    Mouse(u32),
}

impl Input {
    /// `key:49` / `mouse:3`, for settings files.
    pub fn to_code(self) -> String {
        match self {
            Input::Key(k) => format!("key:{k}"),
            Input::Mouse(b) => format!("mouse:{b}"),
        }
    }

    pub fn from_code(s: &str) -> Option<Self> {
        let (kind, n) = s.split_once(':')?;
        let n = n.parse().ok()?;
        match kind {
            "key" => Some(Input::Key(n)),
            "mouse" => Some(Input::Mouse(n)),
            _ => None,
        }
    }

    /// A short label for the key, e.g. "Mouse 4", "V", "Caps Lock".
    pub fn label(self) -> String {
        match self {
            Input::Mouse(2) => "Middle mouse".into(),
            Input::Mouse(b) => format!("Mouse {}", b + 1),
            Input::Key(k) => key_name(k).map(str::to_string).unwrap_or_else(|| format!("Key {k}")),
        }
    }
}

type Handler = Box<dyn Fn(Input, bool) + Send + Sync>;

static HANDLER: Mutex<Option<Handler>> = Mutex::new(None);
static STARTED: OnceLock<Result<(), String>> = OnceLock::new();

#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
fn emit(input: Input, down: bool) {
    if let Ok(h) = HANDLER.lock() {
        if let Some(h) = h.as_ref() {
            h(input, down);
        }
    }
}

/// Set what happens on each press (`true`) and release (`false`), and start
/// listening if not yet started. The first start may fail on macOS until
/// the app is allowed under Input Monitoring; call again after that.
pub fn listen(handler: impl Fn(Input, bool) + Send + Sync + 'static) -> Result<(), String> {
    *HANDLER.lock().map_err(|_| "hotkey lock")? = Some(Box::new(handler));
    if let Some(Ok(())) = STARTED.get() {
        return Ok(());
    }
    let result = platform::start();
    if result.is_ok() {
        let _ = STARTED.set(Ok(()));
    }
    result
}

/// A key or button the app's own window received. Windows does not run a
/// process's low-level hooks while that process's window is in front, so
/// without this, choosing a key in the settings (or a shortcut while the
/// window is open) did nothing. Shares the hook's record of what is held:
/// a press reaching both ways counts once. Elsewhere the listener already
/// sees everything, and this does nothing.
pub fn feed(input: Input, down: bool) {
    platform::feed(input, down)
}

/// The key for a keyboard scancode as the window reports it (extended keys
/// with 0xE0 in the high byte), in the same codes the listener uses.
/// Windows only; elsewhere `None`.
pub fn key_from_scancode(scancode: u32) -> Option<Input> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{MapVirtualKeyW, MAPVK_VSC_TO_VK_EX};
        // left and right Shift, Ctrl, Alt stay apart, as the hook reports them
        let vk = unsafe { MapVirtualKeyW(scancode, MAPVK_VSC_TO_VK_EX) };
        (vk != 0).then_some(Input::Key(vk))
    }
    #[cfg(not(windows))]
    {
        let _ = scancode;
        None
    }
}

/// Stop reporting (the listener thread stays, idle).
pub fn stop() {
    if let Ok(mut h) = HANDLER.lock() {
        *h = None;
    }
}

/// Whether the system lets this app listen (always true off macOS).
pub fn allowed() -> bool {
    platform::allowed()
}

/// Ask the system for permission (macOS shows its prompt once).
pub fn request() {
    platform::request()
}

#[cfg(target_os = "macos")]
fn key_name(k: u32) -> Option<&'static str> {
    const LETTERS: [(u32, &str); 26] = [
        (0, "A"), (11, "B"), (8, "C"), (2, "D"), (14, "E"), (3, "F"), (5, "G"), (4, "H"), (34, "I"),
        (38, "J"), (40, "K"), (37, "L"), (46, "M"), (45, "N"), (31, "O"), (35, "P"), (12, "Q"),
        (15, "R"), (1, "S"), (17, "T"), (32, "U"), (9, "V"), (13, "W"), (7, "X"), (16, "Y"), (6, "Z"),
    ];
    const OTHER: [(u32, &str); 38] = [
        (18, "1"), (19, "2"), (20, "3"), (21, "4"), (23, "5"), (22, "6"), (26, "7"), (28, "8"),
        (25, "9"), (29, "0"), (49, "Space"), (48, "Tab"), (36, "Return"), (51, "Backspace"),
        (50, "`"), (57, "Caps Lock"), (56, "Shift"), (60, "Right Shift"), (59, "Control"),
        (62, "Right Control"), (58, "Option"), (61, "Right Option"), (55, "Command"),
        (54, "Right Command"), (63, "Fn"), (122, "F1"), (120, "F2"), (99, "F3"), (118, "F4"),
        (96, "F5"), (97, "F6"), (98, "F7"), (100, "F8"), (101, "F9"), (109, "F10"), (103, "F11"),
        (111, "F12"), (53, "Escape"),
    ];
    LETTERS.iter().chain(OTHER.iter()).find(|(c, _)| *c == k).map(|(_, n)| *n)
}

#[cfg(not(target_os = "macos"))]
fn key_name(k: u32) -> Option<&'static str> {
    // Windows virtual-key codes
    const NAMES: [(u32, &str); 30] = [
        (0x08, "Backspace"), (0x09, "Tab"), (0x0D, "Enter"), (0x10, "Shift"), (0x11, "Ctrl"),
        (0x12, "Alt"), (0x14, "Caps Lock"), (0x1B, "Escape"), (0x20, "Space"), (0xA0, "Left Shift"),
        (0xA1, "Right Shift"), (0xA2, "Left Ctrl"), (0xA3, "Right Ctrl"), (0xA4, "Left Alt"),
        (0xA5, "Right Alt"), (0xC0, "`"), (0x70, "F1"), (0x71, "F2"), (0x72, "F3"), (0x73, "F4"),
        (0x74, "F5"), (0x75, "F6"), (0x76, "F7"), (0x77, "F8"), (0x78, "F9"), (0x79, "F10"),
        (0x7A, "F11"), (0x7B, "F12"), (0x2D, "Insert"), (0x2E, "Delete"),
    ];
    const DIGITS: [&str; 10] = ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9"];
    const LETTERS: [&str; 26] = [
        "A", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K", "L", "M", "N", "O", "P", "Q", "R",
        "S", "T", "U", "V", "W", "X", "Y", "Z",
    ];
    match k {
        0x30..=0x39 => Some(DIGITS[(k - 0x30) as usize]),
        0x41..=0x5A => Some(LETTERS[(k - 0x41) as usize]),
        _ => NAMES.iter().find(|(c, _)| *c == k).map(|(_, n)| *n),
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use super::{emit, Input};
    use std::ffi::c_void;

    type CFMachPortRef = *mut c_void;
    type CFRunLoopSourceRef = *mut c_void;
    type CFRunLoopRef = *mut c_void;
    type CGEventRef = *mut c_void;
    type CGEventTapProxy = *mut c_void;
    type TapCallback = extern "C" fn(CGEventTapProxy, u32, CGEventRef, *mut c_void) -> CGEventRef;

    const KCG_SESSION_EVENT_TAP: u32 = 1;
    const KCG_HEAD_INSERT_EVENT_TAP: u32 = 0;
    const KCG_EVENT_TAP_OPTION_LISTEN_ONLY: u32 = 1;
    const KEY_DOWN: u32 = 10;
    const KEY_UP: u32 = 11;
    const FLAGS_CHANGED: u32 = 12;
    const OTHER_MOUSE_DOWN: u32 = 25;
    const OTHER_MOUSE_UP: u32 = 26;
    const TAP_DISABLED_BY_TIMEOUT: u32 = 0xFFFF_FFFE;
    const TAP_DISABLED_BY_USER_INPUT: u32 = 0xFFFF_FFFF;
    const FIELD_KEYCODE: u32 = 9;
    const FIELD_AUTOREPEAT: u32 = 8;
    const FIELD_MOUSE_BUTTON: u32 = 3;

    #[link(name = "ApplicationServices", kind = "framework")]
    extern "C" {
        fn CGEventTapCreate(
            tap: u32,
            place: u32,
            options: u32,
            events_of_interest: u64,
            callback: TapCallback,
            user_info: *mut c_void,
        ) -> CFMachPortRef;
        fn CGEventTapEnable(tap: CFMachPortRef, enable: bool);
        fn CGEventGetIntegerValueField(event: CGEventRef, field: u32) -> i64;
        fn CGEventGetFlags(event: CGEventRef) -> u64;
        fn CGPreflightListenEventAccess() -> bool;
        fn CGRequestListenEventAccess() -> bool;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFMachPortCreateRunLoopSource(alloc: *const c_void, port: CFMachPortRef, order: isize) -> CFRunLoopSourceRef;
        fn CFRunLoopGetCurrent() -> CFRunLoopRef;
        fn CFRunLoopAddSource(rl: CFRunLoopRef, source: CFRunLoopSourceRef, mode: *const c_void);
        fn CFRunLoopRun();
        static kCFRunLoopCommonModes: *const c_void;
    }

    static mut TAP: CFMachPortRef = std::ptr::null_mut();

    /// The flag bit that says whether a modifier key is down.
    fn modifier_flag(code: u32) -> Option<u64> {
        match code {
            56 | 60 => Some(0x0002_0000), // shift
            59 | 62 => Some(0x0004_0000), // control
            58 | 61 => Some(0x0008_0000), // option
            55 | 54 => Some(0x0010_0000), // command
            57 => Some(0x0001_0000),      // caps lock
            63 => Some(0x0080_0000),      // fn
            _ => None,
        }
    }

    extern "C" fn callback(_: CGEventTapProxy, kind: u32, event: CGEventRef, _: *mut c_void) -> CGEventRef {
        unsafe {
            match kind {
                TAP_DISABLED_BY_TIMEOUT | TAP_DISABLED_BY_USER_INPUT => {
                    if !TAP.is_null() {
                        CGEventTapEnable(TAP, true);
                    }
                }
                KEY_DOWN | KEY_UP => {
                    if CGEventGetIntegerValueField(event, FIELD_AUTOREPEAT) == 0 {
                        let code = CGEventGetIntegerValueField(event, FIELD_KEYCODE) as u32;
                        emit(Input::Key(code), kind == KEY_DOWN);
                    }
                }
                FLAGS_CHANGED => {
                    let code = CGEventGetIntegerValueField(event, FIELD_KEYCODE) as u32;
                    if let Some(flag) = modifier_flag(code) {
                        emit(Input::Key(code), CGEventGetFlags(event) & flag != 0);
                    }
                }
                OTHER_MOUSE_DOWN | OTHER_MOUSE_UP => {
                    let button = CGEventGetIntegerValueField(event, FIELD_MOUSE_BUTTON) as u32;
                    emit(Input::Mouse(button), kind == OTHER_MOUSE_DOWN);
                }
                _ => {}
            }
        }
        event
    }

    pub fn allowed() -> bool {
        unsafe { CGPreflightListenEventAccess() }
    }

    pub fn request() {
        unsafe {
            CGRequestListenEventAccess();
        }
    }

    /// The event tap sees the app's own window too: nothing to add
    pub fn feed(_input: super::Input, _down: bool) {}

    pub fn start() -> Result<(), String> {
        if !allowed() {
            request();
            return Err("not allowed".into());
        }
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("hotkey".into())
            .spawn(move || unsafe {
                let mask: u64 = (1 << KEY_DOWN)
                    | (1 << KEY_UP)
                    | (1 << FLAGS_CHANGED)
                    | (1 << OTHER_MOUSE_DOWN)
                    | (1 << OTHER_MOUSE_UP);
                let tap = CGEventTapCreate(
                    KCG_SESSION_EVENT_TAP,
                    KCG_HEAD_INSERT_EVENT_TAP,
                    KCG_EVENT_TAP_OPTION_LISTEN_ONLY,
                    mask,
                    callback,
                    std::ptr::null_mut(),
                );
                if tap.is_null() {
                    let _ = tx.send(Err("the event tap was refused".to_string()));
                    return;
                }
                TAP = tap;
                let source = CFMachPortCreateRunLoopSource(std::ptr::null(), tap, 0);
                CFRunLoopAddSource(CFRunLoopGetCurrent(), source, kCFRunLoopCommonModes);
                CGEventTapEnable(tap, true);
                let _ = tx.send(Ok(()));
                CFRunLoopRun();
            })
            .map_err(|e| e.to_string())?;
        rx.recv().map_err(|e| e.to_string())?
    }
}

#[cfg(windows)]
mod platform {
    use super::{emit, Input};
    use windows_sys::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, GetMessageW, SetTimer, SetWindowsHookExW, KBDLLHOOKSTRUCT, MSG, MSLLHOOKSTRUCT, WH_KEYBOARD_LL,
        WH_MOUSE_LL, WM_TIMER,
    };

    const WM_KEYDOWN: usize = 0x0100;
    const WM_KEYUP: usize = 0x0101;
    const WM_SYSKEYDOWN: usize = 0x0104;
    const WM_SYSKEYUP: usize = 0x0105;
    const WM_MBUTTONDOWN: usize = 0x0207;
    const WM_MBUTTONUP: usize = 0x0208;
    const WM_XBUTTONDOWN: usize = 0x020B;
    const WM_XBUTTONUP: usize = 0x020C;

    static DOWN: std::sync::Mutex<Option<std::collections::HashSet<u32>>> = std::sync::Mutex::new(None);
    /// Mouse buttons held (2 middle, 3/4 side), for the stuck-key check
    static MOUSE_DOWN: std::sync::Mutex<Option<std::collections::HashSet<u32>>> = std::sync::Mutex::new(None);

    /// Windows does not always deliver the release: the screen locked, a
    /// sign-in or admin prompt, a game running as administrator took the
    /// focus. Every 100 ms, what we think is held is checked against the
    /// real key state, and a missed release is reported (so push to talk
    /// never stays open on its own).
    unsafe fn release_missed() {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
        let held = |vk: u32| (GetAsyncKeyState(vk as i32) as u16 & 0x8000) != 0;
        let mut up = Vec::new();
        if let Ok(mut set) = DOWN.lock() {
            if let Some(set) = set.as_mut() {
                set.retain(|vk| {
                    let still = held(*vk);
                    if !still {
                        up.push(Input::Key(*vk));
                    }
                    still
                });
            }
        }
        if let Ok(mut set) = MOUSE_DOWN.lock() {
            if let Some(set) = set.as_mut() {
                // VK_MBUTTON 4, VK_XBUTTON1 5, VK_XBUTTON2 6
                set.retain(|b| {
                    let still = held(*b + 2);
                    if !still {
                        up.push(Input::Mouse(*b));
                    }
                    still
                });
            }
        }
        for input in up {
            emit(input, false);
        }
    }

    /// Records a press or release; true when it changes what is held
    /// (a repeat, or the same press seen by the hook and by the window, is
    /// not news)
    fn record(set: &std::sync::Mutex<Option<std::collections::HashSet<u32>>>, code: u32, down: bool) -> bool {
        match set.lock() {
            Ok(mut set) => {
                let set = set.get_or_insert_with(Default::default);
                if down {
                    set.insert(code)
                } else {
                    set.remove(&code)
                }
            }
            Err(_) => false,
        }
    }

    fn mouse_state(button: u32, down: bool) {
        if record(&MOUSE_DOWN, button, down) {
            emit(Input::Mouse(button), down);
        }
    }

    pub fn feed(input: Input, down: bool) {
        let news = match input {
            Input::Key(vk) => record(&DOWN, vk, down),
            Input::Mouse(b) => record(&MOUSE_DOWN, b, down),
        };
        if news {
            emit(input, down);
        }
    }

    unsafe extern "system" fn keyboard(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if code >= 0 {
            let info = &*(lparam as *const KBDLLHOOKSTRUCT);
            let vk = info.vkCode;
            let down = matches!(wparam, WM_KEYDOWN | WM_SYSKEYDOWN);
            let up = matches!(wparam, WM_KEYUP | WM_SYSKEYUP);
            // Windows repeats key-down while held: report the first only
            // (and a press the window already fed in, once)
            if (down || up) && record(&DOWN, vk, down) {
                emit(Input::Key(vk), down);
            }
        }
        CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam)
    }

    unsafe extern "system" fn mouse(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if code >= 0 {
            let info = &*(lparam as *const MSLLHOOKSTRUCT);
            match wparam {
                WM_MBUTTONDOWN => mouse_state(2, true),
                WM_MBUTTONUP => mouse_state(2, false),
                WM_XBUTTONDOWN | WM_XBUTTONUP => {
                    // XBUTTON1 = 1 -> Mouse 4 (button 3), XBUTTON2 = 2 -> Mouse 5
                    let x = (info.mouseData >> 16) & 0xFFFF;
                    mouse_state(2 + x, wparam == WM_XBUTTONDOWN);
                }
                _ => {}
            }
        }
        CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam)
    }

    pub fn allowed() -> bool {
        true
    }

    pub fn request() {}

    pub fn start() -> Result<(), String> {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("hotkey".into())
            .spawn(move || unsafe {
                let module = GetModuleHandleW(std::ptr::null());
                let k = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard), module, 0);
                let m = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse), module, 0);
                if k.is_null() || m.is_null() {
                    let _ = tx.send(Err("the input hook was refused".to_string()));
                    return;
                }
                let _ = tx.send(Ok(()));
                // a thread timer: WM_TIMER arrives in this loop every 100 ms
                SetTimer(std::ptr::null_mut(), 0, 100, None);
                let mut msg: MSG = std::mem::zeroed();
                while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                    if msg.message == WM_TIMER {
                        release_missed();
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        rx.recv().map_err(|e| e.to_string())?
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
mod platform {
    pub fn allowed() -> bool {
        false
    }
    pub fn request() {}
    pub fn start() -> Result<(), String> {
        Err("push to talk is not supported here yet".into())
    }
    pub fn feed(_input: super::Input, _down: bool) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_round_trip() {
        for i in [Input::Key(49), Input::Mouse(3)] {
            assert_eq!(Input::from_code(&i.to_code()), Some(i));
        }
        assert_eq!(Input::from_code("nope"), None);
        assert_eq!(Input::Mouse(3).label(), "Mouse 4");
    }

    /// The window and the hook can both see one press: it counts once, and
    /// key repeats do not count at all.
    #[cfg(windows)]
    #[test]
    fn a_press_seen_twice_counts_once() {
        let seen = std::sync::Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        *HANDLER.lock().unwrap() = Some(Box::new(move |i, d| log.lock().unwrap().push((i, d))));
        // F13 and the second side button: nothing a test machine holds
        let (key, side) = (Input::Key(0x7C), Input::Mouse(4));
        for (input, down) in [(key, true), (key, true), (side, true), (key, false), (key, false), (side, false), (side, false)] {
            feed(input, down);
        }
        *HANDLER.lock().unwrap() = None;
        assert_eq!(*seen.lock().unwrap(), [(key, true), (side, true), (key, false), (side, false)]);
    }

    #[cfg(windows)]
    #[test]
    fn scancodes_give_the_hooks_key_codes() {
        // 0x43 F9, 0x1D left Ctrl, 0xE01D right Ctrl (extended)
        assert_eq!(key_from_scancode(0x43), Some(Input::Key(0x78)));
        assert_eq!(key_from_scancode(0x1D), Some(Input::Key(0xA2)));
        assert_eq!(key_from_scancode(0xE01D), Some(Input::Key(0xA3)));
    }
}
