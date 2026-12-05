//! The signed-in session (never the password, which is never stored).
//!
//! macOS: a file only you can read (mode 600) in this app's folder. The
//! Keychain asked for the Mac's password whenever the app changed (each
//! update has a new code signature), so it is not used; the Zrzur app keeps
//! its own session in its own folder the same way.
//! Windows and Linux: the OS credential store (Credential Manager, Secret
//! Service), which never asks.

use crate::api::Session;

#[cfg(target_os = "macos")]
mod store {
    use std::path::PathBuf;

    fn path() -> Option<PathBuf> {
        Some(dirs::config_dir()?.join("Zrzur Voice").join("session.json"))
    }

    pub fn read() -> Option<String> {
        std::fs::read_to_string(path()?).ok()
    }

    pub fn write(secret: &str) {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let Some(p) = path() else { return };
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let tmp = p.with_extension("json.tmp");
        let _ = std::fs::remove_file(&tmp);
        let written = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)
            .and_then(|mut f| f.write_all(secret.as_bytes()));
        match written {
            Ok(()) => {
                let _ = std::fs::rename(&tmp, &p);
            }
            Err(err) => log::warn!("session save: {err}"),
        }
    }

    pub fn delete() {
        if let Some(p) = path() {
            let _ = std::fs::remove_file(p);
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod store {
    const SERVICE: &str = "com.zrzur.voice";
    const ACCOUNT: &str = "session";

    fn entry() -> Option<keyring::Entry> {
        keyring::Entry::new(SERVICE, ACCOUNT).map_err(|e| log::warn!("keychain: {e}")).ok()
    }

    pub fn read() -> Option<String> {
        entry()?.get_password().ok()
    }

    pub fn write(secret: &str) {
        if let Some(e) = entry() {
            if let Err(err) = e.set_password(secret) {
                log::warn!("keychain save: {err}");
            }
        }
    }

    pub fn delete() {
        if let Some(e) = entry() {
            let _ = e.delete_credential();
        }
    }
}

pub fn load() -> Option<Session> {
    serde_json::from_str(&store::read()?).ok()
}

pub fn save(session: &Session) {
    if let Ok(json) = serde_json::to_string(session) {
        store::write(&json);
    }
}

pub fn clear() {
    store::delete();
}
