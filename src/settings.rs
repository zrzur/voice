//! Settings kept on this computer (never the session token: that lives in
//! its own place, see `session.rs`).

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Microphone and speakers by name; empty = system default
    pub input: String,
    pub output: String,
    pub echo_cancellation: bool,
    /// Noise isolation, as the Zrzur app's: 0 off, 1 standard (RNNoise,
    /// the app's model), 2 strong (that, quieter still where RNNoise hears no
    /// speech), 3 AI (DeepFilterNet 3 in its place). The app's input gate
    /// keeps the microphone silent between words at every level.
    pub isolation: u8,
    pub auto_gain: bool,
    /// Music mode: 128 kbps, no voice processing, no DTX
    pub high_quality: bool,
    pub push_to_talk: bool,
    /// `key:49` or `mouse:3`
    pub ptt_key: String,
    /// Keys that work anywhere, inside games too (empty: none):
    /// mute, deafen, show or hide the overlay
    pub mute_key: String,
    pub deafen_key: String,
    pub overlay_key: String,
    pub start_minimised: bool,
    /// Open with the computer (a login item)
    pub open_at_login: bool,
    /// Your microphone's loudness and everyone's, 0.0..=2.0 (1.0 = as is)
    pub mic_volume: f32,
    pub speaker_volume: f32,
    /// Volume per person, 0.0..=2.0 (1.0 = normal)
    pub volumes: HashMap<String, f32>,
    /// People you muted for yourself: you don't hear them, they don't know
    pub silenced: HashSet<String>,
    /// Servers folded in the list
    pub collapsed: Vec<String>,
    /// The overlay: over full-screen games while in a call
    pub overlay: bool,
    /// Over other windows too, not only full-screen ones
    pub overlay_always: bool,
    pub overlay_speaking_only: bool,
    /// 0 top left, 1 top right, 2 bottom left, 3 bottom right
    pub overlay_corner: u8,
    /// 0 small, 1 medium, 2 large
    pub overlay_size: u8,
    /// 0.3..=1.0
    pub overlay_opacity: f32,
    /// Where the overlay's widgets were dragged to, as parts of the screen
    /// (0..1 from its top-left corner); none: their usual place
    pub overlay_voice_at: Option<(f32, f32)>,
    pub overlay_notes_at: Option<(f32, f32)>,
    pub overlay_chat_at: Option<(f32, f32)>,
    /// Shown over the game while the overlay is closed (pinned), not only
    /// while it is open
    pub overlay_pin_voice: bool,
    pub overlay_pin_notes: bool,
    pub overlay_pin_chat: bool,
    /// New messages for a few seconds over the game
    pub overlay_toasts: bool,
    /// Which sound defaults this file has seen (0: from before 0.1.2)
    #[serde(default)]
    pub sound_defaults: u8,
    /// The window's size as the person left it, in logical pixels
    /// (0: never resized, the app's own size)
    pub window_width: f32,
    pub window_height: f32,
    /// The side button: closing the window tucks it into a screen edge,
    /// leaving a small handle there (over games too) that slides it out
    pub dock: bool,
    /// 0 right, 1 left, 2 top
    pub dock_side: u8,
    /// Where the handle sits along its edge, 0.0..=1.0
    pub dock_place: f32,
    /// The key that slides the window out on the chat (and back)
    pub chat_key: String,
    /// Show only this server in the list (empty: all of them)
    pub only_server: String,
    /// Out from the side button, the window slides away by itself once you
    /// click back into the game (off: it stays until you close it)
    pub dock_autotuck: bool,
    /// Screen share: 0 the best your account allows, 1 smooth (720p), 2 light (720p30)
    pub share_quality: u8,
    /// Screen share: the screen picked last (its capturer id; 0 none yet),
    /// which the share key shares without asking
    #[serde(default)]
    pub share_screen: u64,
    /// What `share_screen` is: 0 a whole screen, 1 one app's window
    #[serde(default)]
    pub share_kind: u8,
    /// The share window asks for the quality each time (off: `share_quality`
    /// for every share, and the window shares after the screen or app)
    #[serde(default = "yes")]
    pub share_ask: bool,
    /// The key that starts and stops sharing your screen
    pub share_key: String,
    /// A message in your room's chat while Zrzur Voice is in the background:
    /// the taskbar button flashes and the tray icon gets a dot with the count
    #[serde(default = "yes")]
    pub notify_messages: bool,
    /// Zrzur Voice's windows are left out of screen captures: a stream or
    /// a recording (OBS, Discord, the Game Bar) never shows your chats.
    /// Off unless the person turns it on: it also blocks screenshots.
    pub hide_from_capture: bool,
    /// Which capture default this file has seen (0: from 0.2.0 or before,
    /// when hiding was on for everyone)
    #[serde(default)]
    pub capture_defaults: u8,
}

/// What the window may be: the same limits as app.slint's AppWindow
pub const WINDOW_MIN: (f32, f32) = (260.0, 380.0);
pub const WINDOW_MAX: (f32, f32) = (900.0, 1400.0);

/// 1: noise isolation starts at Standard, like the Zrzur app (it was Strong)
const SOUND_DEFAULTS: u8 = 1;

/// 1: hiding from captures is off until the person turns it on (it was on,
/// and screenshots of the app came out without it; owner, 2026-12-07)
const CAPTURE_DEFAULTS: u8 = 1;

impl Default for Settings {
    fn default() -> Self {
        Self {
            input: String::new(),
            output: String::new(),
            echo_cancellation: true,
            // Standard: the same processing as the Zrzur app
            isolation: 1,
            auto_gain: true,
            high_quality: false,
            push_to_talk: false,
            ptt_key: String::new(),
            mute_key: String::new(),
            deafen_key: String::new(),
            overlay_key: String::new(),
            start_minimised: false,
            open_at_login: false,
            mic_volume: 1.0,
            speaker_volume: 1.0,
            volumes: HashMap::new(),
            silenced: HashSet::new(),
            collapsed: Vec::new(),
            // off until the person turns it on, then only who is speaking
            // (owner, 2026-12-06)
            overlay: false,
            overlay_always: false,
            overlay_speaking_only: true,
            overlay_corner: 0,
            overlay_size: 1,
            overlay_opacity: 0.85,
            overlay_voice_at: None,
            overlay_notes_at: None,
            overlay_chat_at: None,
            overlay_pin_voice: true,
            overlay_pin_notes: true,
            overlay_pin_chat: false,
            overlay_toasts: true,
            sound_defaults: SOUND_DEFAULTS,
            window_width: 0.0,
            window_height: 0.0,
            dock: false,
            dock_side: 0,
            dock_place: 0.35,
            chat_key: String::new(),
            only_server: String::new(),
            dock_autotuck: true,
            share_quality: 0,
            share_screen: 0,
            share_kind: 0,
            share_ask: true,
            share_key: String::new(),
            notify_messages: true,
            hide_from_capture: false,
            capture_defaults: CAPTURE_DEFAULTS,
        }
    }
}

fn yes() -> bool {
    true
}

fn path() -> Option<PathBuf> {
    Some(dirs::config_dir()?.join("Zrzur Voice").join("settings.json"))
}

impl Settings {
    pub fn load() -> Self {
        let mut s = path().and_then(|p| std::fs::read(p).ok()).map(|b| Self::parse(&b)).unwrap_or_default();
        let before = (s.sound_defaults, s.capture_defaults);
        s.upgrade();
        s.sanitize();
        // an upgrade is written down at once, so it happens only once
        if before != (s.sound_defaults, s.capture_defaults) {
            s.save();
        }
        s
    }

    /// The file's settings; a byte-order mark in front (Notepad and
    /// PowerShell add one) is not a reason to lose them all
    fn parse(bytes: &[u8]) -> Self {
        let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
        serde_json::from_slice(bytes).unwrap_or_default()
    }

    /// Values from a file edited by hand (or by an older or newer version)
    /// brought into their ranges, so nothing downstream sees nonsense.
    fn sanitize(&mut self) {
        let level = |v: f32| if v.is_finite() { v.clamp(0.0, 2.0) } else { 1.0 };
        self.isolation = self.isolation.min(3);
        self.overlay_corner = self.overlay_corner.min(3);
        self.overlay_size = self.overlay_size.min(2);
        self.dock_side = self.dock_side.min(2);
        self.share_quality = self.share_quality.min(2);
        self.dock_place = if self.dock_place.is_finite() { self.dock_place.clamp(0.0, 1.0) } else { 0.35 };
        self.overlay_opacity = if self.overlay_opacity.is_finite() { self.overlay_opacity.clamp(0.3, 1.0) } else { 0.85 };
        let place = |at: Option<(f32, f32)>| at.filter(|(x, y)| x.is_finite() && y.is_finite()).map(|(x, y)| (x.clamp(0.0, 1.0), y.clamp(0.0, 1.0)));
        self.overlay_voice_at = place(self.overlay_voice_at);
        self.overlay_notes_at = place(self.overlay_notes_at);
        self.overlay_chat_at = place(self.overlay_chat_at);
        self.mic_volume = level(self.mic_volume);
        self.speaker_volume = level(self.speaker_volume);
        for v in self.volumes.values_mut() {
            *v = level(*v);
        }
        // a size from a bigger screen or a hand-edited file: kept within what
        // the window allows; nonsense means "never resized"
        let side = |v: f32, (lo, hi): (f32, f32)| if v.is_finite() && v > 0.0 { v.clamp(lo, hi) } else { 0.0 };
        self.window_width = side(self.window_width, (WINDOW_MIN.0, WINDOW_MAX.0));
        self.window_height = side(self.window_height, (WINDOW_MIN.1, WINDOW_MAX.1));
    }

    /// Once: whoever still has the old default (Strong) gets Standard, the
    /// Zrzur app's sound. Strong's gate cut the start of words before 0.1.2.
    fn upgrade(&mut self) {
        if self.sound_defaults < 1 && self.isolation == 2 {
            self.isolation = 1;
        }
        self.sound_defaults = SOUND_DEFAULTS;
        // Once: 0.2.0 and before hid the app for everyone, so "on" there was
        // the default, not a choice. Whoever streams turns it on again.
        if self.capture_defaults < 1 {
            self.hide_from_capture = false;
        }
        self.capture_defaults = CAPTURE_DEFAULTS;
    }

    pub fn save(&self) {
        let Some(p) = path() else { return };
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let tmp = p.with_extension("json.tmp");
        if let Ok(bytes) = serde_json::to_vec_pretty(self) {
            if std::fs::write(&tmp, bytes).is_ok() {
                let _ = std::fs::rename(&tmp, &p);
            }
        }
    }

    /// The key saved for an action: "ptt", "mute", "deafen" or "overlay"
    pub fn key_for(&mut self, action: &str) -> Option<&mut String> {
        Some(match action {
            "ptt" => &mut self.ptt_key,
            "mute" => &mut self.mute_key,
            "deafen" => &mut self.deafen_key,
            "overlay" => &mut self.overlay_key,
            "chat" => &mut self.chat_key,
            "share" => &mut self.share_key,
            _ => return None,
        })
    }

    pub fn volume(&self, user: &str) -> f32 {
        self.volumes.get(user).copied().unwrap_or(1.0)
    }

    /// How loud a person plays: nothing while you muted them for yourself
    pub fn gain(&self, user: &str) -> f32 {
        if self.silenced.contains(user) { 0.0 } else { self.volume(user) }
    }

    /// Everyone whose loudness isn't the normal one, for a new call
    pub fn gains(&self) -> HashMap<String, f32> {
        let mut all = self.volumes.clone();
        for id in &self.silenced {
            all.insert(id.clone(), 0.0);
        }
        all
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_default_strong_becomes_standard_once() {
        // a file from before: no sound_defaults, isolation at the old default
        let mut old: Settings = serde_json::from_str(r#"{"isolation": 2}"#).unwrap();
        assert_eq!(old.sound_defaults, 0);
        old.upgrade();
        assert_eq!(old.isolation, 1);
        // chosen again afterwards: kept
        old.isolation = 2;
        old.upgrade();
        assert_eq!(old.isolation, 2);
        // other choices are never touched
        let mut ai: Settings = serde_json::from_str(r#"{"isolation": 3}"#).unwrap();
        ai.upgrade();
        assert_eq!(ai.isolation, 3);
        assert_eq!(Settings::default().isolation, 1);
    }

    #[test]
    fn hiding_from_captures_starts_off_and_old_files_lose_the_old_default_once() {
        assert!(!Settings::default().hide_from_capture);
        // a 0.2.0 file: hiding on (its default), no capture_defaults
        let mut old: Settings = serde_json::from_str(r#"{"hide_from_capture": true}"#).unwrap();
        assert_eq!(old.capture_defaults, 0);
        old.upgrade();
        assert!(!old.hide_from_capture);
        // turned on afterwards by the person: kept
        old.hide_from_capture = true;
        old.upgrade();
        assert!(old.hide_from_capture);
        let saved = serde_json::to_string(&old).unwrap();
        let mut again: Settings = serde_json::from_str(&saved).unwrap();
        again.upgrade();
        assert!(again.hide_from_capture);
    }

    #[test]
    fn a_byte_order_mark_does_not_lose_the_settings() {
        let s = Settings::parse(b"\xEF\xBB\xBF{\"dock\": true, \"isolation\": 3}");
        assert!(s.dock);
        assert_eq!(s.isolation, 3);
        assert_eq!(Settings::parse(b"not json").isolation, Settings::default().isolation);
    }

    #[test]
    fn the_side_button_starts_off_and_stays_in_range() {
        let s = Settings::default();
        assert!(!s.dock && s.only_server.is_empty() && s.chat_key.is_empty());
        let mut odd: Settings = serde_json::from_str(r#"{"dock": true, "dock_side": 9, "dock_place": 4.0}"#).unwrap();
        odd.sanitize();
        assert_eq!((odd.dock_side, odd.dock_place), (2, 1.0));
        let mut chat = Settings::default();
        *chat.key_for("chat").unwrap() = "key:13".into();
        assert_eq!(chat.chat_key, "key:13");
    }

    #[test]
    fn values_out_of_range_are_brought_back() {
        let mut s: Settings = serde_json::from_str(
            r#"{"isolation": 9, "overlay_corner": 7, "overlay_size": 5, "overlay_opacity": 4.0,
                "mic_volume": -1.0, "speaker_volume": 9.0, "volumes": {"a": 3.5, "b": 0.5}}"#,
        )
        .unwrap();
        s.sanitize();
        assert_eq!((s.isolation, s.overlay_corner, s.overlay_size), (3, 3, 2));
        assert_eq!((s.overlay_opacity, s.mic_volume, s.speaker_volume), (1.0, 0.0, 2.0));
        assert_eq!((s.volumes["a"], s.volumes["b"]), (2.0, 0.5));
        let mut nan = Settings { mic_volume: f32::NAN, overlay_opacity: f32::INFINITY, ..Default::default() };
        nan.sanitize();
        assert_eq!((nan.mic_volume, nan.overlay_opacity), (1.0, 0.85));
    }

    #[test]
    fn overlay_places_stay_on_the_screen() {
        let mut s: Settings =
            serde_json::from_str(r#"{"overlay_voice_at": [1.5, -2.0], "overlay_chat_at": [0.25, 0.5]}"#).unwrap();
        s.sanitize();
        assert_eq!(s.overlay_voice_at, Some((1.0, 0.0)));
        assert_eq!(s.overlay_chat_at, Some((0.25, 0.5)));
        assert_eq!(s.overlay_notes_at, None);
        // the widgets an older file never named: voice and messages over the
        // game, the chat only while open
        assert!(s.overlay_pin_voice && s.overlay_pin_notes && !s.overlay_pin_chat && s.overlay_toasts);
    }

    #[test]
    fn window_size_stays_within_the_window_limits() {
        let mut s: Settings = serde_json::from_str(r#"{"window_width": 100.0, "window_height": 5000.0}"#).unwrap();
        s.sanitize();
        assert_eq!((s.window_width, s.window_height), (WINDOW_MIN.0, WINDOW_MAX.1));
        let mut ok: Settings = serde_json::from_str(r#"{"window_width": 320.0, "window_height": 500.0}"#).unwrap();
        ok.sanitize();
        assert_eq!((ok.window_width, ok.window_height), (320.0, 500.0));
        // never resized, or nonsense: the app's own size
        let mut none = Settings { window_width: f32::NAN, window_height: -3.0, ..Default::default() };
        none.sanitize();
        assert_eq!((none.window_width, none.window_height), (0.0, 0.0));
        assert_eq!((Settings::default().window_width, Settings::default().window_height), (0.0, 0.0));
    }
}
