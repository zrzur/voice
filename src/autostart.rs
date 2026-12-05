//! "Open when the computer starts": a login item of the user's own (macOS:
//! a LaunchAgent; Windows: the Run key of the current user). Nothing needs
//! admin rights, and turning it off removes it again.

#[cfg(target_os = "macos")]
fn plist() -> Option<std::path::PathBuf> {
    Some(dirs::home_dir()?.join("Library/LaunchAgents/com.zrzur.voice.plist"))
}

#[cfg(target_os = "macos")]
pub fn set(on: bool) -> anyhow::Result<()> {
    let path = plist().ok_or_else(|| anyhow::anyhow!("no home folder"))?;
    if !on {
        let _ = std::fs::remove_file(&path);
        return Ok(());
    }
    let exe = std::env::current_exe()?;
    let exe = exe.to_string_lossy().replace('&', "&amp;").replace('<', "&lt;");
    let body = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>Label</key><string>com.zrzur.voice</string>
  <key>ProgramArguments</key><array><string>{exe}</string></array>
  <key>RunAtLoad</key><true/>
  <key>ProcessType</key><string>Interactive</string>
</dict></plist>
"#
    );
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&path, body)?;
    Ok(())
}

#[cfg(windows)]
pub fn set(on: bool) -> anyhow::Result<()> {
    use std::os::windows::process::CommandExt;
    const NO_WINDOW: u32 = 0x0800_0000;
    let key = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
    let mut cmd = std::process::Command::new("reg");
    if on {
        let exe = std::env::current_exe()?;
        cmd.args(["add", key, "/v", "Zrzur Voice", "/t", "REG_SZ", "/f", "/d"]).arg(format!("\"{}\"", exe.display()));
    } else {
        cmd.args(["delete", key, "/v", "Zrzur Voice", "/f"]);
    }
    let out = cmd.creation_flags(NO_WINDOW).output()?;
    if on && !out.status.success() {
        anyhow::bail!("could not add the login item");
    }
    Ok(())
}

#[cfg(not(any(target_os = "macos", windows)))]
pub fn set(_on: bool) -> anyhow::Result<()> {
    Ok(())
}
