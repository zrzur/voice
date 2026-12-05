fn main() {
    let config = slint_build::CompilerConfiguration::new().with_style("fluent-dark".into());
    slint_build::compile_with_config("ui/app.slint", config).expect("Slint UI");
    // libwebrtc's Objective-C categories are dropped without -ObjC, and
    // joining a call then aborts with "unrecognized selector" (LiveKit's
    // macOS note). Only the final link needs it.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rustc-link-arg=-ObjC");
    }
    // Windows: the icon and name inside the program, for the taskbar,
    // Explorer, the Start menu and the installer's shortcuts
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon_with_id("assets/icon.ico", "1")
            .set("ProductName", "Zrzur Voice")
            .set("FileDescription", "Zrzur Voice")
            .set("CompanyName", "Zrzur")
            .set("LegalCopyright", "© 2026 Zrzur contributors. AGPL-3.0-only");
        res.compile().expect("Windows resources");
    }
}
