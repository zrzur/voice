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

/// Windows: opening it again starts a second copy, which is handled at start.
#[cfg(not(target_os = "macos"))]
pub fn on_activate(_show: impl Fn() + 'static) {}
