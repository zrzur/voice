fn main() {
    let config = slint_build::CompilerConfiguration::new().with_style("fluent-dark".into());
    slint_build::compile_with_config("ui/app.slint", config).expect("Slint UI");
    // libwebrtc's Objective-C categories are dropped without -ObjC, and
    // joining a call then aborts with "unrecognized selector" (LiveKit's
    // macOS note). Only the final link needs it.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rustc-link-arg=-ObjC");
    }
}
