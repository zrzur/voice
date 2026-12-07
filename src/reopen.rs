//! Clicking Zrzur Voice in the Dock, picking it in the app switcher or
//! opening it again brings its window back after it was closed to the tray.

#[cfg(target_os = "macos")]
pub fn on_activate(show: impl Fn() + 'static) {
    use block2::RcBlock;
    use objc2_app_kit::NSApplicationDidBecomeActiveNotification;
    use objc2_foundation::{NSNotification, NSNotificationCenter};
    use std::ptr::NonNull;

    let block = RcBlock::new(move |_: NonNull<NSNotification>| show());
    unsafe {
        let center = NSNotificationCenter::defaultCenter();
        // no queue: runs on the main thread, where it is posted
        let observer =
            center.addObserverForName_object_queue_usingBlock(Some(NSApplicationDidBecomeActiveNotification), None, None, &block);
        // kept for the life of the app
        std::mem::forget(observer);
    }
}

/// The system keeps one copy of a Mac app; elsewhere every start is new.
#[cfg(target_os = "macos")]
pub fn first_copy() -> bool {
    true
}

/// Windows: one copy only. The first copy owns a named event; a second
/// start sets it (the first copy brings its window forward) and quits, so
/// there are never two keyboard hooks or two calls kicking each other out.
#[cfg(windows)]
mod single {
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS, HANDLE};
    use windows_sys::Win32::System::Threading::{CreateEventW, SetEvent, WaitForSingleObject, INFINITE};

    /// The event, per signed-in Windows user (`Local\`)
    fn name() -> Vec<u16> {
        r"Local\com.zrzur.voice.show".encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub struct Event(pub HANDLE);
    // a kernel handle: usable from any thread
    unsafe impl Send for Event {}
    unsafe impl Sync for Event {}

    pub static EVENT: std::sync::OnceLock<Event> = std::sync::OnceLock::new();

    pub fn first_copy() -> bool {
        let name = name();
        // auto-reset, not set
        let handle = unsafe { CreateEventW(std::ptr::null(), 0, 0, name.as_ptr()) };
        if handle.is_null() {
            // cannot tell: better two copies than none
            log::warn!("single copy: no event");
            return true;
        }
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            // the person just started this copy, so it may bring a window to
            // the front; hand that right on, or the first copy only flashes
            // in the taskbar
            unsafe {
                windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(
                    windows_sys::Win32::UI::WindowsAndMessaging::ASFW_ANY,
                );
                SetEvent(handle);
            }
            return false;
        }
        let _ = EVENT.set(Event(handle));
        true
    }

    /// Blocks until a second start asks for the window
    pub fn wait() -> bool {
        let Some(event) = EVENT.get() else { return false };
        unsafe { WaitForSingleObject(event.0, INFINITE) == 0 }
    }
}

#[cfg(windows)]
pub fn first_copy() -> bool {
    single::first_copy()
}

#[cfg(windows)]
thread_local! {
    static SHOW: std::cell::RefCell<Option<Box<dyn Fn()>>> = const { std::cell::RefCell::new(None) };
}

/// Windows: a second start brings this copy's window forward.
#[cfg(windows)]
pub fn on_activate(show: impl Fn() + 'static) {
    SHOW.with(|s| *s.borrow_mut() = Some(Box::new(show)));
    let spawned = std::thread::Builder::new().name("second-start".into()).spawn(|| {
        while single::wait() {
            let _ = slint::invoke_from_event_loop(|| SHOW.with(|s| {
                if let Some(show) = s.borrow().as_ref() {
                    show();
                }
            }));
        }
    });
    if let Err(e) = spawned {
        log::warn!("single copy: {e}");
    }
}

/// Linux: not handled yet (a second copy starts).
#[cfg(not(any(target_os = "macos", windows)))]
pub fn first_copy() -> bool {
    true
}

#[cfg(not(any(target_os = "macos", windows)))]
pub fn on_activate(_show: impl Fn() + 'static) {}
