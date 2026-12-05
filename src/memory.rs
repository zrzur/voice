//! Give memory the app no longer uses back to the system. The allocator
//! keeps freed blocks for reuse; after sign-in (the big first download is
//! parsed and dropped), after a call and when the window goes to the tray,
//! nothing will reuse them soon, so the game gets that memory instead.

#[cfg(target_os = "macos")]
pub fn trim() {
    extern "C" {
        fn malloc_zone_pressure_relief(zone: *mut std::ffi::c_void, goal: usize) -> usize;
    }
    // zone null = every zone, goal 0 = as much as possible
    let freed = unsafe { malloc_zone_pressure_relief(std::ptr::null_mut(), 0) };
    log::debug!("memory: gave back {} KB", freed / 1024);
}

#[cfg(target_os = "windows")]
pub fn trim() {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> *mut std::ffi::c_void;
        fn K32EmptyWorkingSet(process: *mut std::ffi::c_void) -> i32;
        fn GetProcessHeap() -> *mut std::ffi::c_void;
        fn HeapCompact(heap: *mut std::ffi::c_void, flags: u32) -> usize;
    }
    unsafe {
        HeapCompact(GetProcessHeap(), 0);
        // pages come back from the page file only when used again
        K32EmptyWorkingSet(GetCurrentProcess());
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub fn trim() {
    extern "C" {
        fn malloc_trim(pad: usize) -> i32;
    }
    unsafe {
        malloc_trim(0);
    }
}
