//! The Zrzur app on this computer: whether it is there, and asking it to
//! sign this app in ("Continue with Zrzur"). Without it, the website asks
//! instead; either way the person presses Allow where they are signed in.

const SCHEME: &str = "zrzur";

/// The page that allows a sign-in request, in the Zrzur app
pub fn app_link(code: &str) -> String {
    format!("{SCHEME}://voice-sign-in?code={code}")
}

/// The same page on the website
pub fn web_link(code: &str) -> String {
    format!("https://app.zrzur.com/voice-sign-in?code={code}")
}

/// Whether the Zrzur app is installed (it opens zrzur:// links)
#[cfg(target_os = "macos")]
pub fn installed() -> bool {
    use objc2_app_kit::NSWorkspace;
    use objc2_foundation::{NSString, NSURL};
    let link = NSString::from_str("zrzur://voice-sign-in");
    unsafe {
        let Some(url) = NSURL::URLWithString(&link) else { return false };
        NSWorkspace::sharedWorkspace().URLForApplicationToOpenURL(&url).is_some()
    }
}

#[cfg(target_os = "windows")]
pub fn installed() -> bool {
    use std::os::windows::process::CommandExt;
    // the Zrzur app registers itself for zrzur:// links
    std::process::Command::new("reg")
        .args(["query", r"HKCU\Software\Classes\zrzur\shell\open\command"])
        .creation_flags(0x0800_0000)
        .output()
        .is_ok_and(|o| o.status.success())
        || std::process::Command::new("reg")
            .args(["query", r"HKLM\Software\Classes\zrzur\shell\open\command"])
            .creation_flags(0x0800_0000)
            .output()
            .is_ok_and(|o| o.status.success())
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub fn installed() -> bool {
    std::process::Command::new("xdg-mime")
        .args(["query", "default", "x-scheme-handler/zrzur"])
        .output()
        .is_ok_and(|o| o.status.success() && !String::from_utf8_lossy(&o.stdout).trim().is_empty())
}

/// Open a zrzur:// or https://app.zrzur.com link with the system
pub fn open(url: &str) {
    if !(url.starts_with("zrzur://") || url.starts_with("https://app.zrzur.com/")) {
        return;
    }
    // a request without its code (the sample screen) leads nowhere
    if url.ends_with("code=") {
        return;
    }
    #[cfg(target_os = "macos")]
    let r = std::process::Command::new("open").arg(url).spawn();
    #[cfg(target_os = "windows")]
    let r = {
        use std::os::windows::process::CommandExt;
        std::process::Command::new("rundll32")
            .args(["url.dll,FileProtocolHandler", url])
            .creation_flags(0x0800_0000)
            .spawn()
    };
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let r = std::process::Command::new("xdg-open").arg(url).spawn();
    if let Err(e) = r {
        log::warn!("open {url}: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_carry_only_the_code() {
        assert_eq!(app_link("AbC_-1"), "zrzur://voice-sign-in?code=AbC_-1");
        assert_eq!(web_link("AbC_-1"), "https://app.zrzur.com/voice-sign-in?code=AbC_-1");
    }
}
