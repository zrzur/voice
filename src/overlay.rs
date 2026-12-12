//! The overlay over games, as game overlays are: widgets over the game
//! (who is in the call, new messages, the room's chat) that never get in the
//! game's way while it is closed, and a key (Shift+` unless another overlay
//! key is chosen) that opens it.
//!
//! Closed:
//! - only the pinned widgets are drawn: who is in the call with a speaking
//!   ring, mute and deafen signs and LIVE badges; new messages for a few
//!   seconds; the chat if it is pinned;
//! - clicks go through it to the game, and it never takes the keyboard;
//! - it is not in the taskbar or Alt-Tab, and stays above the game;
//! - it is drawn only when something changes (who talks, who joins), and
//!   its window is only as big as the widgets shown.
//!
//! Open: the window covers the game's screen, which dims; the call's bar
//! (mute, deafen, share, leave) comes in at the top; each widget gets its
//! label strip (drag it, its settings, its pin), the people their volume,
//! the chat a line to write in. Esc, the key again, the button in the corner
//! or a click on the dimmed screen gives the game its keyboard back.
//!
//! It is its own window, not drawn inside the game: nothing is injected, so
//! anti-cheat has nothing to object to. Games in "borderless" or "windowed
//! full screen" show it; "exclusive full screen" covers it. The window
//! exists only once a call needs it, and the key is held only while a game
//! (or the open overlay) is in front, so ` and ~ type as usual elsewhere.
//!
//! See-through: on Windows the overlay is a layered window fed with real
//! see-through pixels (Slint draws it into a buffer with alpha, Windows
//! blends it over the game): soft edges, see-through cards, nothing around
//! them. macOS: a filter makes the black background clear, and the panel is
//! faded as a whole (closed only: the key is Windows' for now).

use crate::chat_page::ChatView;
use crate::settings::Settings;
use crate::{overlay_words, Cmd, OverlayLine, OverlayToast, OverlayWindow, Person};
use slint::winit_030::{winit, EventResult, WinitWindowAccessor};
use slint::{ComponentHandle, Model as _, ModelRc, SharedString, VecModel};
use std::collections::HashSet;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// The window title the window hook recognises the overlay by
pub const TITLE: &str = "Zrzur Voice overlay";

/// How the overlay key is shown when none is chosen (the key left of 1)
pub const DEFAULT_KEY_LABEL: &str = "Shift+`";

/// A screen area in physical pixels
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Area {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

/// What is in front right now
#[derive(Default)]
struct Front {
    /// A window of another app covers its whole screen (a game)
    full_screen: bool,
    /// Zrzur Voice itself is in front: its own window shows the call
    ours: bool,
    /// The screen of the window in front, when known
    area: Option<Area>,
}

/// What the controller tells the overlay after each change
pub struct Feed<'a> {
    pub people: &'a [Person],
    pub settings: &'a Settings,
    pub in_call: bool,
    pub muted: bool,
    pub deafened: bool,
    pub sharing: bool,
    pub call_name: &'a str,
    pub chat: &'a ChatView,
    /// The overlay key chosen in Settings, as people read it ("" for none)
    pub key_label: &'a str,
}

/// The most people listed; the rest are "+N more"
const MAX_SHOWN: usize = 8;
/// The most new messages shown at once, and for how long
const MAX_TOASTS: usize = 3;
const TOAST_FOR: Duration = Duration::from_secs(6);
/// The chat's last messages in the overlay
const MAX_LINES: usize = 40;
/// Drawn again this long after the mouse or a key did something (open):
/// at most 30 pictures a second, and none while nothing happens
const INPUT_PAINT: Duration = Duration::from_millis(33);
/// Drawn at least this often while open (the text cursor's blink, the clock)
const OPEN_TICK: Duration = Duration::from_millis(500);

/// The widgets, as app.slint and the settings name them
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Widget {
    Voice,
    Notes,
    Chat,
}

impl Widget {
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "voice" => Some(Self::Voice),
            "notes" => Some(Self::Notes),
            "chat" => Some(Self::Chat),
            _ => None,
        }
    }
}

/// A widget's place and size in logical pixels on its screen (the label
/// strip on top included)
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// The label strip over each widget (app.slint `head`)
const HEAD: f32 = 30.0;
const MARGIN: f32 = 16.0;

/// The widgets' sizes (app.slint: voice-w, notes-w, chat-w, chat-h), the
/// voice list as tall as eight people
pub fn size_of(widget: Widget, scale: f32) -> (f32, f32) {
    match widget {
        Widget::Voice => (280.0 * scale, HEAD + (8.0 * 36.0 + 30.0) * scale),
        Widget::Notes => (300.0, HEAD + 3.0 * 66.0),
        Widget::Chat => (340.0, HEAD + 380.0),
    }
}

/// Where each widget is on a screen of `w` x `h` logical pixels: where it
/// was dragged to, or its usual place (the voice list in the corner chosen
/// in Settings, new messages beside it toward the middle, the chat next to
/// it). Always wholly on the screen.
pub fn places(settings: &Settings, scale: f32, w: f32, h: f32) -> [Rect; 3] {
    let at = |widget: Widget, usual: (f32, f32)| {
        let (ww, wh) = size_of(widget, scale);
        let saved = match widget {
            Widget::Voice => settings.overlay_voice_at,
            Widget::Notes => settings.overlay_notes_at,
            Widget::Chat => settings.overlay_chat_at,
        };
        let (x, y) = saved.map(|(fx, fy)| (fx * w, fy * h)).unwrap_or(usual);
        Rect { x: x.clamp(0.0, (w - ww).max(0.0)), y: y.clamp(0.0, (h - wh).max(0.0)), w: ww, h: wh }
    };
    let (vw, vh) = size_of(Widget::Voice, scale);
    let right = settings.overlay_corner == 1 || settings.overlay_corner == 3;
    let bottom = settings.overlay_corner >= 2;
    // below the top edge, where games put little; above the taskbar
    let vx = if right { w - vw - MARGIN } else { MARGIN };
    // top right: under the open overlay's clock and way back to the game
    let vy = match (bottom, right) {
        (true, _) => h - vh - MARGIN * 4.0,
        (false, true) => 96.0 - HEAD,
        (false, false) => MARGIN * 2.0 - HEAD,
    };
    let voice = at(Widget::Voice, (vx, vy));
    // new messages beside the list, toward the middle, on the same line
    let (nw, nh) = size_of(Widget::Notes, scale);
    let nx = if right { vx - nw - MARGIN } else { vx + vw + MARGIN };
    let ny = if bottom { h - nh - MARGIN * 4.0 } else { vy };
    let notes = at(Widget::Notes, (nx, ny));
    // the chat past them, halfway down
    let (cw, ch) = size_of(Widget::Chat, scale);
    let cx = if right { nx - cw - MARGIN } else { nx + nw + MARGIN };
    let cy = (h - ch) / 2.0;
    let chat = at(Widget::Chat, (cx, cy));
    [voice, notes, chat]
}

/// The smallest box round the widgets shown (none: nothing to show)
pub fn bounds(rects: impl IntoIterator<Item = Rect>) -> Option<Rect> {
    rects.into_iter().reduce(|a, b| {
        let (x, y) = (a.x.min(b.x), a.y.min(b.y));
        Rect { x, y, w: (a.x + a.w).max(b.x + b.w) - x, h: (a.y + a.h).max(b.y + b.h) - y }
    })
}

/// A widget's option from its settings or label strip, into the settings.
/// False when the name is not one.
pub fn apply_option(s: &mut Settings, name: &str, on: bool) -> bool {
    match name {
        "pin-voice" => s.overlay_pin_voice = on,
        "pin-notes" => s.overlay_pin_notes = on,
        "pin-chat" => s.overlay_pin_chat = on,
        "speaking-only" => s.overlay_speaking_only = on,
        "bigger" => s.overlay_size = if on { 2 } else { 1 },
        "toasts" => s.overlay_toasts = on,
        "reset-voice" => s.overlay_voice_at = None,
        "reset-notes" => s.overlay_notes_at = None,
        "reset-chat" => s.overlay_chat_at = None,
        _ => return false,
    }
    true
}

/// A widget dropped at (x, y) on a screen of w x h logical pixels: kept as
/// parts of the screen, so it stays in place on another resolution
pub fn apply_place(s: &mut Settings, widget: Widget, x: f32, y: f32, w: f32, h: f32) {
    if !(w > 0.0 && h > 0.0 && x.is_finite() && y.is_finite()) {
        return;
    }
    let at = Some(((x / w).clamp(0.0, 1.0), (y / h).clamp(0.0, 1.0)));
    match widget {
        Widget::Voice => s.overlay_voice_at = at,
        Widget::Notes => s.overlay_notes_at = at,
        Widget::Chat => s.overlay_chat_at = at,
    }
}

/// The chat's last messages for the overlay, as plain words
pub fn chat_lines(chat: &ChatView) -> Vec<OverlayLine> {
    let messages: Vec<_> = chat.recent.iter().filter(|l| l.kind == 0).collect();
    let from = messages.len().saturating_sub(MAX_LINES);
    let mut out: Vec<OverlayLine> = Vec::with_capacity(messages.len() - from);
    for (i, l) in messages[from..].iter().enumerate() {
        let text = if l.plain.trim().is_empty() { "…".to_string() } else { cut(&l.plain, 600) };
        // the first one shown starts a group, whatever came before it
        let head = i == 0 || l.head || out.last().map(|p| p.author.as_str()) != Some(l.author.as_str());
        out.push(OverlayLine {
            id: l.id.clone().into(),
            head,
            author: l.author.clone().into(),
            text: text.into(),
            initial: l.initial.clone().into(),
            color: l.tint,
            name_color: l.name_color,
            pic: l.pic,
            clock: l.clock.clone().into(),
            rtl: l.rtl,
            mine: l.mine,
            sending: l.sending,
        });
    }
    out
}

/// A fast 64-bit fingerprint of a picture (as fast as reading it once):
/// equal pictures, equal prints; a change gives another print but by a
/// one-in-2^64 chance
#[cfg_attr(not(windows), allow(dead_code))]
fn fingerprint(bytes: &[u8], w: u32, h: u32) -> u64 {
    const K: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut a = (u64::from(w) << 32 | u64::from(h)) ^ K;
    let mut b = bytes.len() as u64;
    let mut chunks = bytes.chunks_exact(16);
    for c in &mut chunks {
        let x = u64::from_le_bytes(c[..8].try_into().unwrap_or_default());
        let y = u64::from_le_bytes(c[8..].try_into().unwrap_or_default());
        a = (a ^ x).wrapping_mul(K).rotate_left(29);
        b = (b ^ y).wrapping_mul(K).rotate_left(31);
    }
    for (i, v) in chunks.remainder().iter().enumerate() {
        a ^= u64::from(*v) << ((i % 8) * 8);
    }
    let h = a ^ b.rotate_left(17);
    (h ^ (h >> 33)).wrapping_mul(K) | 1
}

/// At most n characters, with … when cut
fn cut(s: &str, n: usize) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() <= n {
        return s;
    }
    let mut out: String = s.chars().take(n.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Messages that came since the chat was last seen: (the ids seen now, the
/// new ones worth a toast). A chat seen for the first time, or one whose
/// history just came, raises none.
pub fn new_messages(seen: &HashSet<String>, lines: &[OverlayLine]) -> (HashSet<String>, Vec<OverlayLine>) {
    let now: HashSet<String> = lines.iter().map(|l| l.id.to_string()).collect();
    if seen.is_empty() {
        return (now, Vec::new());
    }
    let fresh = lines.iter().filter(|l| !l.mine && !l.sending && !seen.contains(l.id.as_str())).cloned().collect();
    (now, fresh)
}

pub struct Overlay {
    ui: OverlayWindow,
    people: Rc<VecModel<Person>>,
    /// Everyone in the call (the list shows fewer while closed)
    all_people: Vec<Person>,
    lang: &'static str,
    toasts: Rc<VecModel<OverlayToast>>,
    lines: Rc<VecModel<OverlayLine>>,
    /// Each toast and when it goes
    shown_toasts: Vec<(Instant, OverlayToast)>,
    /// The messages already seen, for the chat with this title
    seen: HashSet<String>,
    chat_key: String,
    /// Shown once through Slint, so the native window exists
    created: bool,
    shown: bool,
    /// In a call with the overlay on: it may show, its key works
    active: bool,
    /// Someone to list while closed
    has_people: bool,
    open: bool,
    always: bool,
    opacity: f32,
    scale: f32,
    settings: Settings,
    /// The game's window, given its keyboard back when the overlay closes
    game: Option<isize>,
    /// The screen the overlay is on (physical pixels)
    area: Option<Area>,
    timer: slint::Timer,
    /// Draws again a moment after a change (a new size, a picture that came)
    again: slint::Timer,
    /// Draws while open, as the mouse moves and keys are pressed
    input: Rc<slint::Timer>,
    tick: slint::Timer,
    toast_timer: slint::Timer,
    /// The overlay key, held while a game or the open overlay is in front
    #[cfg(windows)]
    key: Option<native::HotKey>,
    key_label: String,
    /// A fingerprint of the picture last handed to Windows (0: none), to
    /// skip one that did not change without keeping a copy of it
    painted: u64,
    /// Left out of screen captures as `privacy::HIDE` says (when last set)
    private: Option<bool>,
}

impl Overlay {
    pub fn new(pictures: ModelRc<slint::Image>, tx: crate::Tx) -> Option<Self> {
        // the window hook runs inside new(), before the title is set
        MAKING.with(|m| m.set(true));
        let ui = OverlayWindow::new().map_err(|e| log::warn!("overlay: {e}"));
        MAKING.with(|m| m.set(false));
        let ui = ui.ok()?;
        ui.global::<crate::Pictures>().set_list(pictures);
        ui.set_clear(cfg!(windows));
        ui.set_keyed(cfg!(target_os = "macos"));
        let lang = overlay_words::language();
        let mut words = overlay_words::words(lang);
        words.hint = overlay_words::word(lang, "hint").replace("{name}", DEFAULT_KEY_LABEL).into();
        ui.set_words(words);
        ui.set_rtl(overlay_words::is_rtl(lang));
        let people = Rc::new(VecModel::<Person>::default());
        let toasts = Rc::new(VecModel::<OverlayToast>::default());
        let lines = Rc::new(VecModel::<OverlayLine>::default());
        ui.set_people(ModelRc::from(people.clone()));
        ui.set_toasts(ModelRc::from(toasts.clone()));
        ui.set_lines(ModelRc::from(lines.clone()));
        ui.set_key_label(DEFAULT_KEY_LABEL.into());
        Self::wire(&ui, &tx);
        Some(Self {
            ui,
            people,
            all_people: Vec::new(),
            lang,
            toasts,
            lines,
            shown_toasts: Vec::new(),
            seen: HashSet::new(),
            chat_key: String::new(),
            created: false,
            shown: false,
            active: false,
            has_people: false,
            open: false,
            always: false,
            opacity: 0.85,
            scale: 1.0,
            settings: Settings::default(),
            game: None,
            area: None,
            timer: slint::Timer::default(),
            again: slint::Timer::default(),
            input: Rc::new(slint::Timer::default()),
            tick: slint::Timer::default(),
            toast_timer: slint::Timer::default(),
            #[cfg(windows)]
            key: None,
            key_label: DEFAULT_KEY_LABEL.into(),
            painted: 0,
            private: None,
        })
    }

    /// What the widgets do
    fn wire(ui: &OverlayWindow, tx: &crate::Tx) {
        let t = tx.clone();
        ui.on_act(move |what| {
            let cmd = match what.as_str() {
                "mute" => Some(Cmd::ToggleMute),
                "deafen" => Some(Cmd::ToggleDeafen),
                "share" => Some(Cmd::ToggleShare),
                "leave" => Some(Cmd::Leave),
                _ => None,
            };
            if what == "close" || what == "leave" {
                later(|o| o.set_open(false));
            }
            if let Some(cmd) = cmd {
                let _ = t.send(cmd);
            }
        });
        let t = tx.clone();
        ui.on_volume(move |id, v| drop(t.send(Cmd::Volume(id.into(), v))));
        let t = tx.clone();
        ui.on_silence(move |id, on| drop(t.send(Cmd::Silence(id.into(), on))));
        let t = tx.clone();
        ui.on_send(move |text| {
            log::debug!("overlay: send ({} chars)", text.chars().count());
            drop(t.send(Cmd::Chat(crate::chat_page::ChatCmd::Send(text.into()))));
        });
        let t = tx.clone();
        ui.on_option(move |name, on| drop(t.send(Cmd::OverlayOption(name.into(), on))));
        let t = tx.clone();
        let weak = ui.as_weak();
        ui.on_placed(move |name, x, y| {
            let Some(ui) = weak.upgrade() else { return };
            let _ = t.send(Cmd::OverlayPlace(name.into(), x, y, ui.get_win_w(), ui.get_win_h()));
        });
    }

    /// The call, the chat and the settings, after each change
    pub fn update(&mut self, f: &Feed) {
        let settings = f.settings;
        let mut touched = false;

        // ---- who is in the call ----
        if self.all_people.as_slice() != f.people || self.settings.overlay_speaking_only != settings.overlay_speaking_only {
            self.all_people = f.people.to_vec();
            self.settings.overlay_speaking_only = settings.overlay_speaking_only;
            touched |= self.sync_people();
        }

        // ---- the call's bar ----
        touched |= set(&self.ui, OverlayWindow::get_in_call, OverlayWindow::set_in_call, f.in_call);
        touched |= set(&self.ui, OverlayWindow::get_muted, OverlayWindow::set_muted, f.muted);
        touched |= set(&self.ui, OverlayWindow::get_deafened, OverlayWindow::set_deafened, f.deafened);
        touched |= set(&self.ui, OverlayWindow::get_sharing, OverlayWindow::set_sharing, f.sharing);
        if self.ui.get_call_name().as_str() != f.call_name {
            self.ui.set_call_name(f.call_name.into());
            touched = true;
        }

        // ---- the chat, and new messages ----
        touched |= self.update_chat(f.chat, settings);

        // ---- the settings ----
        let scale = match settings.overlay_size {
            0 => 0.85,
            2 => 1.25,
            _ => 1.0,
        };
        let opacity = settings.overlay_opacity.clamp(0.3, 1.0);
        let changed = self.always != settings.overlay_always || (self.opacity - opacity).abs() > 0.005;
        let laid_out = self.scale != scale
            || self.settings.overlay_corner != settings.overlay_corner
            || self.settings.overlay_voice_at != settings.overlay_voice_at
            || self.settings.overlay_notes_at != settings.overlay_notes_at
            || self.settings.overlay_chat_at != settings.overlay_chat_at
            || self.settings.overlay_pin_voice != settings.overlay_pin_voice
            || self.settings.overlay_pin_notes != settings.overlay_pin_notes
            || self.settings.overlay_pin_chat != settings.overlay_pin_chat
            || self.settings.overlay_key != settings.overlay_key;
        self.always = settings.overlay_always;
        self.opacity = opacity;
        self.scale = scale;
        self.settings = settings.clone();
        self.ui.set_scale(scale);
        self.ui.set_pin_voice(settings.overlay_pin_voice);
        self.ui.set_pin_notes(settings.overlay_pin_notes);
        self.ui.set_pin_chat(settings.overlay_pin_chat);
        self.ui.set_speaking_only(settings.overlay_speaking_only);
        self.ui.set_bigger(settings.overlay_size == 2);
        self.ui.set_toasts_on(settings.overlay_toasts);
        let label = if f.key_label.is_empty() { DEFAULT_KEY_LABEL.to_string() } else { f.key_label.to_string() };
        if label != self.key_label {
            self.ui.set_key_label(label.as_str().into());
            let mut words = self.ui.get_words();
            words.hint = overlay_words::word(self.lang, "hint").replace("{name}", &label).into();
            self.ui.set_words(words);
            self.key_label = label;
        }

        let active = settings.overlay && f.in_call;
        if active != self.active || changed {
            touched = true;
            self.active = active;
            if active {
                // look again each second: games come and go
                self.timer.start(slint::TimerMode::Repeated, Duration::from_secs(1), || later(|o| o.refresh()));
            } else {
                self.timer.stop();
                self.set_open(false);
            }
            if changed && self.created {
                self.setup();
            }
        }
        if active || self.shown {
            if laid_out || touched {
                self.layout();
            }
            self.refresh();
        }
        if touched {
            self.paint_soon();
        }
        // Settings changed while it is on screen: in or out of captures now
        if self.shown {
            self.keep_private();
        }
    }

    /// The list as shown: everyone while open; while closed only who is
    /// speaking if Settings says so, at most eight
    fn sync_people(&mut self) -> bool {
        let speaking_only = !self.open && self.settings.overlay_speaking_only;
        let mut list: Vec<Person> = self.all_people.iter().filter(|p| !speaking_only || p.speaking).cloned().collect();
        let more = list.len().saturating_sub(MAX_SHOWN);
        list.truncate(MAX_SHOWN);
        let more_text: SharedString = if more > 0 {
            overlay_words::word(self.lang, "more").replace("{name}", &more.to_string()).into()
        } else {
            SharedString::default()
        };
        let mut touched = false;
        if self.ui.get_more_text() != more_text {
            self.ui.set_more_text(more_text);
            touched = true;
        }
        // only touch the model when something changed: no redraw otherwise
        let same = self.people.row_count() == list.len()
            && list.iter().enumerate().all(|(i, p)| self.people.row_data(i).as_ref() == Some(p));
        if !same {
            self.people.set_vec(list);
            touched = true;
        }
        // only while someone else is in the call with you (alone, there is
        // nobody to show), and only when there is someone to list
        let others = self.all_people.iter().any(|p| !p.me);
        self.has_people = others && self.people.row_count() > 0;
        touched
    }

    /// The chat's lines, and toasts for the messages that came
    fn update_chat(&mut self, chat: &ChatView, settings: &Settings) -> bool {
        let mut touched = false;
        let has = !chat.title.is_empty();
        touched |= set(&self.ui, OverlayWindow::get_has_chat, OverlayWindow::set_has_chat, has);
        touched |= set(&self.ui, OverlayWindow::get_can_send, OverlayWindow::set_can_send, chat.can_send);
        if self.ui.get_chat_title().as_str() != chat.title {
            self.ui.set_chat_title(chat.title.as_str().into());
            let message = overlay_words::word(self.lang, "message").replace("{name}", &chat.title);
            let mut words = self.ui.get_words();
            words.message = message.into();
            self.ui.set_words(words);
            touched = true;
        }
        let lines = chat_lines(chat);
        let key = format!("{}:{}", chat.kind, chat.title);
        if key != self.chat_key {
            self.chat_key = key;
            self.seen.clear();
        }
        let (seen, fresh) = new_messages(&self.seen, &lines);
        self.seen = seen;
        // messages over the game only while it is shown there
        if settings.overlay_toasts && (self.shown || self.open) {
            let until = Instant::now() + TOAST_FOR;
            for l in fresh {
                self.shown_toasts.push((
                    until,
                    OverlayToast {
                        id: l.id,
                        author: l.author,
                        text: cut(&l.text, 140).into(),
                        initial: l.initial,
                        color: l.color,
                        pic: l.pic,
                        rtl: l.rtl,
                    },
                ));
            }
        }
        touched |= self.sync_toasts();
        let same = self.lines.row_count() == lines.len()
            && lines.iter().enumerate().all(|(i, l)| self.lines.row_data(i).as_ref() == Some(l));
        if !same {
            self.lines.set_vec(lines);
            // after the lines are laid out
            later(|o| {
                o.ui.invoke_scroll_chat_end(false);
                o.paint_soon();
            });
            touched = true;
        }
        touched
    }

    /// Toasts gone by now are taken away; the next one to go is waited for
    fn sync_toasts(&mut self) -> bool {
        let now = Instant::now();
        self.shown_toasts.retain(|(until, _)| *until > now);
        let over = self.shown_toasts.len().saturating_sub(MAX_TOASTS);
        self.shown_toasts.drain(..over);
        let list: Vec<OverlayToast> = self.shown_toasts.iter().rev().map(|(_, t)| t.clone()).collect();
        if let Some(next) = self.shown_toasts.iter().map(|(u, _)| *u).min() {
            self.toast_timer.start(slint::TimerMode::SingleShot, next.saturating_duration_since(now), || {
                later(|o| {
                    if o.sync_toasts() {
                        o.layout();
                        o.refresh();
                        o.paint_soon();
                    }
                })
            });
        }
        let same = self.toasts.row_count() == list.len()
            && list.iter().enumerate().all(|(i, t)| self.toasts.row_data(i).as_ref() == Some(t));
        if !same {
            self.toasts.set_vec(list);
        }
        !same
    }

    /// The widgets on screen while closed (pinned, with something to show)
    fn closed_widgets(&self) -> [bool; 3] {
        let s = &self.settings;
        [
            s.overlay_pin_voice && self.has_people,
            s.overlay_pin_notes && self.toasts.row_count() > 0,
            s.overlay_pin_chat && self.ui.get_has_chat(),
        ]
    }

    /// The screen's size in logical pixels, and its scale
    fn screen(&self) -> Option<(Area, f32, f32, f32)> {
        let area = self.area.or_else(|| native::front().area).or_else(|| {
            self.ui
                .window()
                .with_winit_window(|w| w.current_monitor().or_else(|| w.primary_monitor()))
                .flatten()
                .map(|m| Area { x: m.position().x, y: m.position().y, w: m.size().width, h: m.size().height })
        })?;
        let s = self.ui.window().scale_factor().max(0.5);
        Some((area, s, area.w as f32 / s, area.h as f32 / s))
    }

    /// Sizes and places the window: the whole screen while open, only round
    /// the widgets shown while closed (the less to draw, the cheaper)
    fn layout(&mut self) {
        let Some((area, s, w, h)) = self.screen() else { return };
        let rects = places(&self.settings, self.scale, w, h);
        let show = if self.open { [true; 3] } else { self.closed_widgets() };
        let frame = if self.open {
            Some(Rect { x: 0.0, y: 0.0, w, h })
        } else {
            bounds(rects.iter().zip(show).filter(|(_, on)| *on).map(|(r, _)| *r))
        };
        let Some(frame) = frame else {
            // nothing to show while closed
            self.ui.set_show_voice(false);
            self.ui.set_show_notes(false);
            self.ui.set_show_chat(false);
            return;
        };
        let ui = &self.ui;
        ui.set_show_voice(show[0]);
        ui.set_show_notes(show[1]);
        ui.set_show_chat(show[2]);
        let [v, n, c] = rects;
        ui.set_voice_x(v.x - frame.x);
        ui.set_voice_y(v.y - frame.y);
        ui.set_notes_x(n.x - frame.x);
        ui.set_notes_y(n.y - frame.y);
        ui.set_chat_x(c.x - frame.x);
        ui.set_chat_y(c.y - frame.y);
        ui.set_voice_up(v.y + v.h / 2.0 > h / 2.0);
        ui.set_voice_right(v.x + v.w / 2.0 > w / 2.0);
        ui.set_win_w(frame.w.ceil());
        ui.set_win_h(frame.h.ceil());
        let size = slint::PhysicalSize::new((frame.w * s).ceil() as u32, (frame.h * s).ceil() as u32);
        if !self.created {
            ui.window().set_size(size);
            return;
        }
        let pos = slint::PhysicalPosition::new(area.x + (frame.x * s).round() as i32, area.y + (frame.y * s).round() as i32);
        let window = ui.window();
        if window.position() != pos {
            window.set_position(pos);
        }
        log::trace!("overlay: layout open={} frame={frame:?} size {:?} -> {size:?} at {pos:?}", self.open, window.size());
        if window.size() != size {
            window.set_size(size);
            log::trace!(
                "overlay: resized to {size:?}: slint {:?}, winit {:?}",
                window.size(),
                window.with_winit_window(|w| (w.inner_size(), w.outer_position().ok()))
            );
        }
    }

    /// Draw now, and once more a moment later (a size change reaches the
    /// window after a moment; pictures arrive on their own)
    fn paint_soon(&mut self) {
        self.paint();
        self.again.start(slint::TimerMode::SingleShot, Duration::from_millis(150), || later(|o| o.paint()));
    }

    /// Windows: hand the overlay's pixels, with their see-through parts, to
    /// the layered window (only when something changed). Elsewhere the
    /// window draws itself.
    fn paint(&mut self) {
        #[cfg(windows)]
        {
            if !self.created || !self.shown {
                return;
            }
            let shot = match self.ui.window().take_snapshot() {
                Ok(shot) => shot,
                Err(e) => return log::debug!("overlay: {e}"),
            };
            // a new size not drawn yet: handing Windows the old picture would
            // size the window back to it (drawn again in a moment)
            let want = self.ui.window().with_winit_window(|w| w.inner_size());
            if want.is_some_and(|w| (w.width, w.height) != (shot.width(), shot.height())) {
                log::trace!("overlay: paint waits: winit {want:?}, picture {}x{}, slint {:?}", shot.width(), shot.height(), self.ui.window().size());
                if !self.again.running() {
                    self.again.start(slint::TimerMode::SingleShot, Duration::from_millis(30), || later(|o| o.paint()));
                }
                return;
            }
            let bytes = shot.as_bytes();
            let print = fingerprint(bytes, shot.width(), shot.height());
            if print == self.painted {
                return;
            }
            // open: the cards are see-through by themselves, the dimmed
            // screen too
            let opacity = if self.open { 1.0 } else { self.opacity };
            let done = self
                .ui
                .window()
                .with_winit_window(|w| native::paint(w, bytes, shot.width(), shot.height(), opacity))
                .unwrap_or(false);
            if done {
                self.painted = print;
            }
        }
    }

    /// Show or hide for what is in front now, in the right place; the key
    /// held only while a game is in front
    fn refresh(&mut self) {
        if self.open {
            return;
        }
        let front = native::front();
        let over_game = self.active && !front.ours && (front.full_screen || self.always);
        #[cfg(windows)]
        self.hold_key(over_game);
        if over_game && front.area.is_some() && front.area != self.area {
            self.area = front.area;
            self.layout();
        }
        let content = self.closed_widgets().iter().any(|on| *on);
        let show = over_game && content;
        if !show {
            self.set_shown(false);
            return;
        }
        if !self.created && !self.create() {
            return;
        }
        self.layout();
        self.set_shown(true);
        // a picture may have come since the last look
        self.paint();
    }

    /// The first show makes the native window (not focused, not in the
    /// taskbar: see the window hook in main.rs)
    fn create(&mut self) -> bool {
        #[cfg(target_os = "macos")]
        native::allow_over_full_screen();
        if let Err(e) = self.ui.show() {
            log::warn!("overlay: {e}");
            return false;
        }
        self.created = true;
        self.shown = true;
        self.setup();
        // while open: drawn as the mouse moves and keys are pressed; another
        // app taking the front closes it
        let input = self.input.clone();
        self.ui.window().on_winit_window_event(move |_, event| {
            use winit::event::WindowEvent;
            match event {
                WindowEvent::Focused(false) => later(|o| {
                    if o.open && !native::is_ours_in_front() {
                        o.set_open(false);
                    }
                }),
                WindowEvent::RedrawRequested => {}
                _ => {
                    if !input.running() {
                        input.start(slint::TimerMode::SingleShot, INPUT_PAINT, || later(|o| o.paint()));
                    }
                }
            }
            EventResult::Propagate
        });
        true
    }

    /// Clicks through, never focused, on top, see-through
    fn setup(&mut self) {
        let opacity = self.opacity;
        self.ui.window().with_winit_window(|w| native::setup(w, opacity));
        // the new opacity (and, the first time, the first picture)
        self.painted = 0;
        self.paint();
    }

    fn set_shown(&mut self, on: bool) {
        if !self.created || self.shown == on {
            return;
        }
        self.shown = on;
        self.ui.window().with_winit_window(|w| native::show(w, on));
        if on {
            self.keep_private();
            self.paint();
        }
    }

    /// The overlay key: open it over the game, or close it again
    pub fn toggle(&mut self) {
        let open = !self.open;
        self.set_open(open);
    }

    /// Open: the whole screen, the keyboard and the mouse. Closed: the game
    /// gets them back.
    pub fn set_open(&mut self, on: bool) {
        if on == self.open || (on && !self.active) {
            log::debug!("overlay: open {on} refused (open {}, active {})", self.open, self.active);
            return;
        }
        log::info!("overlay: {}", if on { "open" } else { "closed" });
        if on {
            // the game in front, and its screen
            self.game = native::foreground_other();
            if let Some(area) = self.game.and_then(native::area_of).or_else(|| native::front().area) {
                self.area = Some(area);
            }
            if !self.created && !self.create() {
                return;
            }
            self.open = true;
            self.sync_people();
            self.ui.set_menu(SharedString::default());
            self.ui.set_open(true);
            // everyone listed while open, whatever "speaking only" says
            self.ui.set_scale(1.0);
            self.scale = 1.0;
            self.layout();
            self.ui.window().with_winit_window(|w| {
                native::interactive(w, true);
                native::show(w, true);
            });
            self.shown = true;
            self.keep_private();
            self.ui.window().with_winit_window(native::take_focus);
            self.ui.invoke_focus_input();
            // the newest line, once the smaller list is laid out
            later(|o| {
                o.ui.invoke_scroll_chat_end(true);
                o.paint_soon();
            });
            self.set_clock();
            self.tick.start(slint::TimerMode::Repeated, OPEN_TICK, || {
                later(|o| {
                    o.set_clock();
                    o.paint();
                })
            });
        } else {
            self.open = false;
            self.sync_people();
            self.tick.stop();
            self.ui.set_open(false);
            self.ui.set_menu(SharedString::default());
            self.scale = match self.settings.overlay_size {
                0 => 0.85,
                2 => 1.25,
                _ => 1.0,
            };
            self.ui.set_scale(self.scale);
            if self.created {
                self.ui.window().with_winit_window(|w| native::interactive(w, false));
            }
            if let Some(game) = self.game.take() {
                native::give_back(game);
            }
            self.layout();
            // hidden at once if nothing is pinned; shown again by refresh
            self.set_shown(false);
            self.refresh();
            // the full-screen pictures are gone: give their memory back
            std::thread::spawn(|| {
                std::thread::sleep(Duration::from_secs(2));
                crate::memory::trim();
            });
        }
        self.painted = 0;
        self.paint_soon();
    }

    /// The time in the open overlay's corner (changed once a minute)
    fn set_clock(&self) {
        let now: SharedString = chrono::Local::now().format("%H:%M").to_string().into();
        if self.ui.get_clock() != now {
            self.ui.set_clock(now);
        }
    }

    /// The default key (Shift+`) while a game is in front and no other
    /// overlay key is chosen; let go otherwise, so ` types as usual
    #[cfg(windows)]
    fn hold_key(&mut self, over_game: bool) {
        let want = over_game && self.settings.overlay_key.is_empty();
        if want == self.key.is_some() {
            return;
        }
        self.key = if want {
            native::HotKey::start(|| {
                let _ = slint::invoke_from_event_loop(|| later(|o| o.toggle()));
            })
        } else {
            None
        };
    }

    /// Out of streams, recordings and screenshots (or back in), as Settings says
    fn keep_private(&mut self) {
        let hide = crate::privacy::HIDE.load(std::sync::atomic::Ordering::Relaxed);
        if self.created && self.private != Some(hide) {
            self.ui.window().with_winit_window(crate::privacy::apply);
            self.private = Some(hide);
        }
    }
}

/// Set a property when it differs; true when it changed
fn set<T: PartialEq>(ui: &OverlayWindow, get: fn(&OverlayWindow) -> T, put: fn(&OverlayWindow, T), value: T) -> bool {
    if get(ui) == value {
        return false;
    }
    put(ui, value);
    true
}

/// Do something with the overlay from a timer or an event (never while it
/// is already being worked on)
fn later(f: impl FnOnce(&mut Overlay) + 'static) {
    slint::Timer::single_shot(Duration::ZERO, move || {
        OVERLAY.with(|o| {
            if let Ok(mut o) = o.try_borrow_mut() {
                if let Some(o) = o.as_mut() {
                    f(o);
                }
            }
        })
    });
}

/// The overlay key from the hook (a key chosen in Settings): open or close
pub fn toggle() {
    later(|o| o.toggle());
}

thread_local! {
    pub static OVERLAY: std::cell::RefCell<Option<Overlay>> = const { std::cell::RefCell::new(None) };
    /// What making the overlay needs, kept from the start: it is made only
    /// for a call with the overlay on, and let go when the call ends
    static MAKER: std::cell::RefCell<Option<(ModelRc<slint::Image>, crate::Tx)>> = const { std::cell::RefCell::new(None) };
}

/// Ready to make the overlay when a call needs it (nothing made yet)
pub fn prepare(pictures: ModelRc<slint::Image>, tx: crate::Tx) {
    MAKER.with(|m| *m.borrow_mut() = Some((pictures, tx)));
}

/// The app's state to the overlay: made when a call with the overlay on
/// starts, given the state, and let go (its window and pictures freed)
/// when there is no such call any more
pub fn feed(f: &Feed) {
    let want = f.settings.overlay && f.in_call;
    let gone = OVERLAY.with(|o| {
        let Ok(mut o) = o.try_borrow_mut() else { return false };
        if want && o.is_none() {
            *o = MAKER.with(|m| m.borrow().as_ref().and_then(|(pictures, tx)| Overlay::new(pictures.clone(), tx.clone())));
            log::debug!("overlay: made");
        }
        let Some(over) = o.as_mut() else { return false };
        // hidden first (the key let go), then dropped
        over.update(f);
        if want {
            return false;
        }
        if over.open {
            over.set_open(false);
        }
        *o = None;
        log::debug!("overlay: let go");
        true
    });
    if gone {
        std::thread::spawn(|| {
            std::thread::sleep(Duration::from_secs(2));
            crate::memory::trim();
        });
    }
}

thread_local! {
    /// The overlay window is being made: for the window hook
    static MAKING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Is the overlay window being made right now (for the window hook)?
pub fn making() -> bool {
    MAKING.with(|m| m.get())
}

/// Only for the overlay window: made without focus and kept out of the
/// taskbar from the start (the window hook in main.rs)
pub fn attributes(attrs: winit::window::WindowAttributes) -> winit::window::WindowAttributes {
    if !MAKING.with(|m| m.get()) {
        return attrs;
    }
    let attrs = attrs.with_title(TITLE).with_active(false).with_resizable(false);
    #[cfg(windows)]
    let attrs = {
        use winit::platform::windows::WindowAttributesExtWindows;
        attrs.with_skip_taskbar(true)
    };
    attrs
}

#[cfg(windows)]
mod native {
    use super::{winit, Area, Front};
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::Foundation::{HWND, POINT, RECT, SIZE};
    use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
    use windows_sys::Win32::Graphics::Gdi::{
        CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetMonitorInfoW, MonitorFromWindow, SelectObject,
        AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, MONITORINFO,
        MONITOR_DEFAULTTONEAREST,
    };
    use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentProcessId, GetCurrentThreadId};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        MapVirtualKeyW, RegisterHotKey, SetFocus, UnregisterHotKey, MAPVK_VSC_TO_VK_EX, MOD_NOREPEAT, MOD_SHIFT,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        AllowSetForegroundWindow, BringWindowToTop, GetClassNameW, GetDesktopWindow, GetForegroundWindow, GetMessageW,
        GetShellWindow, GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, IsWindow, IsZoomed,
        PostThreadMessageW, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, ShowWindow, UpdateLayeredWindow,
        ASFW_ANY, GWL_EXSTYLE, GWL_STYLE, HWND_TOPMOST, MSG, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SW_HIDE,
        SW_SHOWNOACTIVATE, ULW_ALPHA, WM_HOTKEY, WM_QUIT, WS_CAPTION, WS_EX_LAYERED, WS_EX_NOACTIVATE,
        WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT,
    };

    fn hwnd(w: &winit::window::Window) -> Option<HWND> {
        match w.window_handle().ok()?.as_raw() {
            RawWindowHandle::Win32(h) => Some(h.hwnd.get() as HWND),
            _ => None,
        }
    }

    /// Opacity comes with each picture (paint)
    pub fn setup(w: &winit::window::Window, _opacity: f32) {
        let _ = w.set_cursor_hittest(false);
        let Some(hwnd) = hwnd(w) else { return };
        unsafe {
            // Windows 11 draws a 1 px border, round corners and a shadow
            // around top-level windows: none of them here, only the people
            const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
            const DWMWA_BORDER_COLOR: u32 = 34;
            const DWMWCP_DONOTROUND: u32 = 1;
            const DWMWA_COLOR_NONE: u32 = 0xFFFF_FFFE;
            for (attr, value) in [(DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND), (DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE)] {
                DwmSetWindowAttribute(hwnd, attr, &value as *const u32 as *const core::ffi::c_void, 4);
            }
            // layered: from now on Windows shows only what paint hands it
            // (the window's own drawing is not shown)
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            let want = (WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW) as isize;
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex | want);
            SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
    }

    /// Show gba (straight alpha, width x height, the window's size)
    /// as the window, each pixel as see-through as it is, the whole faded to
    /// opacity. False if Windows refused.
    pub fn paint(w: &winit::window::Window, rgba: &[u8], width: u32, height: u32, opacity: f32) -> bool {
        let Some(hwnd) = hwnd(w) else { return false };
        if width == 0 || height == 0 || rgba.len() != (width * height * 4) as usize {
            return false;
        }
        unsafe {
            let mut info: BITMAPINFO = std::mem::zeroed();
            info.bmiHeader = BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                // top-down rows, as the picture
                biHeight: -(height as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..std::mem::zeroed()
            };
            let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
            let bitmap = CreateDIBSection(std::ptr::null_mut(), &info, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
            if bitmap.is_null() || bits.is_null() {
                return false;
            }
            // Windows wants blue, green, red, alpha, with the colour already
            // multiplied by the alpha
            let out = std::slice::from_raw_parts_mut(bits as *mut u8, rgba.len());
            for (o, px) in out.as_chunks_mut::<4>().0.iter_mut().zip(rgba.as_chunks::<4>().0) {
                let a = px[3] as u32;
                let mul = |c: u8| ((c as u32 * a + 127) / 255) as u8;
                o[0] = mul(px[2]);
                o[1] = mul(px[1]);
                o[2] = mul(px[0]);
                o[3] = a as u8;
            }
            let dc = CreateCompatibleDC(std::ptr::null_mut());
            let old = SelectObject(dc, bitmap);
            let size = SIZE { cx: width as i32, cy: height as i32 };
            let from = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: (opacity.clamp(0.0, 1.0) * 255.0).round() as u8,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let ok = UpdateLayeredWindow(hwnd, std::ptr::null_mut(), std::ptr::null(), &size, dc, &from, 0, &blend, ULW_ALPHA);
            SelectObject(dc, old);
            DeleteDC(dc);
            DeleteObject(bitmap);
            if ok == 0 {
                log::debug!("overlay: UpdateLayeredWindow: {}", std::io::Error::last_os_error());
            }
            ok != 0
        }
    }

    pub fn show(w: &winit::window::Window, on: bool) {
        let Some(hwnd) = hwnd(w) else { return };
        unsafe {
            if on {
                // winit's own show would take the focus from the game
                ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            } else {
                ShowWindow(hwnd, SW_HIDE);
            }
        }
    }

    /// Open: the window takes clicks and keys. Closed: clicks go through
    /// and it is never focused. (Never in the taskbar or Alt-Tab.)
    pub fn interactive(w: &winit::window::Window, on: bool) {
        let _ = w.set_cursor_hittest(on);
        let Some(hwnd) = hwnd(w) else { return };
        unsafe {
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            let through = (WS_EX_NOACTIVATE | WS_EX_TRANSPARENT) as isize;
            let want = if on { (ex & !through) | WS_EX_TOOLWINDOW as isize } else { ex | through | WS_EX_TOOLWINDOW as isize };
            if want != ex {
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, want | WS_EX_LAYERED as isize);
            }
            SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
    }

    /// Open: the keyboard comes here. The key's thread let us come forward;
    /// a key from the hook (or a refusal) is helped by joining the input
    /// of the window in front for a moment.
    pub fn take_focus(w: &winit::window::Window) {
        let Some(hwnd) = hwnd(w) else { return };
        unsafe {
            if GetForegroundWindow() == hwnd {
                return;
            }
            if SetForegroundWindow(hwnd) == 0 {
                let fg = GetForegroundWindow();
                let theirs = GetWindowThreadProcessId(fg, std::ptr::null_mut());
                let ours = GetCurrentThreadId();
                let joined = theirs != 0 && theirs != ours && AttachThreadInput(ours, theirs, 1) != 0;
                BringWindowToTop(hwnd);
                SetForegroundWindow(hwnd);
                SetFocus(hwnd);
                if joined {
                    AttachThreadInput(ours, theirs, 0);
                }
            }
            log::debug!("overlay: keyboard here: {}", GetForegroundWindow() == hwnd);
        }
        w.focus_window();
    }

    /// Closed again: the game gets its keyboard back
    pub fn give_back(game: isize) {
        let hwnd = game as HWND;
        unsafe {
            if IsWindow(hwnd) != 0 {
                SetForegroundWindow(hwnd);
            }
        }
    }

    /// The window in front, unless it is Zrzur Voice's own
    pub fn foreground_other() -> Option<isize> {
        unsafe {
            let fg = GetForegroundWindow();
            if fg.is_null() {
                return None;
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(fg, &mut pid);
            (pid != GetCurrentProcessId()).then_some(fg as isize)
        }
    }

    /// One of Zrzur Voice's windows is in front
    pub fn is_ours_in_front() -> bool {
        unsafe {
            let fg = GetForegroundWindow();
            let mut pid = 0u32;
            !fg.is_null() && GetWindowThreadProcessId(fg, &mut pid) != 0 && pid == GetCurrentProcessId()
        }
    }

    fn monitor_area(hwnd: HWND) -> Option<Area> {
        unsafe {
            let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            let mut info: MONITORINFO = std::mem::zeroed();
            info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(monitor, &mut info) == 0 {
                return None;
            }
            let m = info.rcMonitor;
            Some(Area { x: m.left, y: m.top, w: (m.right - m.left) as u32, h: (m.bottom - m.top) as u32 })
        }
    }

    /// The screen a window is on
    pub fn area_of(hwnd: isize) -> Option<Area> {
        let hwnd = hwnd as HWND;
        if unsafe { IsWindow(hwnd) } == 0 {
            return None;
        }
        monitor_area(hwnd)
    }

    /// The overlay key, held for the whole system while a game is in front:
    /// Shift and the key left of 1 (` on most keyboards, whatever the
    /// layout calls it). Windows hands it over even while a game is in
    /// front, and lets the thread that got it bring a window forward: the
    /// overlay then takes the keyboard without the game's say.
    pub struct HotKey {
        thread: u32,
    }

    impl HotKey {
        pub fn start(on_press: impl Fn() + Send + 'static) -> Option<HotKey> {
            // the key's place on the keyboard (scan code 0x29), not its letter
            let vk = unsafe { MapVirtualKeyW(0x29, MAPVK_VSC_TO_VK_EX) };
            if vk == 0 {
                return None;
            }
            let (tx, rx) = std::sync::mpsc::channel::<Option<u32>>();
            std::thread::Builder::new()
                .name("overlay-key".into())
                .spawn(move || unsafe {
                    // the key belongs to this thread's message queue
                    if RegisterHotKey(std::ptr::null_mut(), 1, MOD_SHIFT | MOD_NOREPEAT, vk) == 0 {
                        log::info!("overlay: Shift+` is taken by another app: {}", std::io::Error::last_os_error());
                        let _ = tx.send(None);
                        return;
                    }
                    log::info!("overlay: key held (Shift + vk {vk:#x})");
                    let _ = tx.send(Some(GetCurrentThreadId()));
                    let mut msg: MSG = std::mem::zeroed();
                    while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                        if msg.message == WM_HOTKEY {
                            log::info!("overlay: key pressed");
                            // this thread got the key: it may let the
                            // overlay come forward over the game
                            AllowSetForegroundWindow(ASFW_ANY);
                            on_press();
                        }
                    }
                    UnregisterHotKey(std::ptr::null_mut(), 1);
                })
                .ok()?;
            let thread = rx.recv().ok().flatten()?;
            Some(HotKey { thread })
        }
    }

    impl Drop for HotKey {
        fn drop(&mut self) {
            unsafe {
                PostThreadMessageW(self.thread, WM_QUIT, 0, 0);
            }
        }
    }

    pub(super) fn front() -> Front {
        unsafe {
            let fg = GetForegroundWindow();
            if fg.is_null() || fg == GetShellWindow() || fg == GetDesktopWindow() {
                return Front::default();
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(fg, &mut pid);
            if pid == GetCurrentProcessId() {
                return Front { ours: true, ..Default::default() };
            }
            // the desktop behind the icons
            let mut class = [0u16; 32];
            let n = GetClassNameW(fg, class.as_mut_ptr(), class.len() as i32);
            let class = String::from_utf16_lossy(&class[..n.max(0) as usize]);
            if class == "WorkerW" || class == "Progman" || class == "Shell_TrayWnd" {
                return Front::default();
            }
            let monitor = MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST);
            let mut info: MONITORINFO = std::mem::zeroed();
            info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(monitor, &mut info) == 0 {
                return Front::default();
            }
            let m = info.rcMonitor;
            let area = Area { x: m.left, y: m.top, w: (m.right - m.left) as u32, h: (m.bottom - m.top) as u32 };
            let mut r: RECT = std::mem::zeroed();
            // a maximised app with a title bar (a browser, this chat app)
            // also covers the screen when the taskbar hides itself: it is
            // not a game
            let style = GetWindowLongPtrW(fg, GWL_STYLE) as u32;
            let app_window = IsZoomed(fg) != 0 && style & WS_CAPTION == WS_CAPTION;
            let full_screen = !app_window
                && GetWindowRect(fg, &mut r) != 0
                && r.left <= m.left
                && r.top <= m.top
                && r.right >= m.right
                && r.bottom >= m.bottom;
            Front { full_screen, ours: false, area: Some(area) }
        }
    }
}

#[cfg(target_os = "macos")]
mod native {
    use super::{winit, Front};

    /// The open overlay is Windows' for now: nothing to switch here
    pub fn interactive(_w: &winit::window::Window, _on: bool) {}
    pub fn take_focus(w: &winit::window::Window) {
        w.focus_window();
    }
    pub fn give_back(_game: isize) {}
    pub fn foreground_other() -> Option<isize> {
        None
    }
    pub fn is_ours_in_front() -> bool {
        false
    }
    pub fn area_of(_hwnd: isize) -> Option<super::Area> {
        None
    }
    use objc2::runtime::{AnyClass, AnyObject, Bool, Sel};
    use objc2::{class, msg_send, sel};
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

    fn ns_window(w: &winit::window::Window) -> Option<*mut AnyObject> {
        match w.window_handle().ok()?.as_raw() {
            RawWindowHandle::AppKit(h) => {
                let view = h.ns_view.as_ptr() as *mut AnyObject;
                let window: *mut AnyObject = unsafe { msg_send![view, window] };
                (!window.is_null()).then_some(window)
            }
            _ => None,
        }
    }

    pub fn setup(w: &winit::window::Window, opacity: f32) {
        let _ = w.set_cursor_hittest(false);
        let Some(win) = ns_window(w) else { return };
        unsafe {
            // NSStatusWindowLevel: above full-screen apps' windows
            let _: () = msg_send![win, setLevel: 25isize];
            // every desktop, beside full-screen apps, not in Cmd-` cycling
            let behaviour: usize = (1 << 0) | (1 << 4) | (1 << 6) | (1 << 8);
            let _: () = msg_send![win, setCollectionBehavior: behaviour];
            let _: () = msg_send![win, setAlphaValue: opacity as f64];
            let _: () = msg_send![win, setHasShadow: false];
            let _: () = msg_send![win, setHidesOnDeactivate: false];
            // only the pills: the black background becomes clear
            let _: () = msg_send![win, setOpaque: false];
            let clear: *mut AnyObject = msg_send![class!(NSColor), clearColor];
            let _: () = msg_send![win, setBackgroundColor: clear];
            let view: *mut AnyObject = msg_send![win, contentView];
            if view.is_null() {
                return;
            }
            let _: () = msg_send![view, setLayerUsesCoreImageFilters: true];
            let layer: *mut AnyObject = msg_send![view, layer];
            if let (false, Some(filter)) = (layer.is_null(), black_to_clear()) {
                let filters: *mut AnyObject = msg_send![class!(NSArray), arrayWithObject: filter];
                let _: () = msg_send![layer, setFilters: filters];
            }
        }
    }

    /// A colour cube that keeps every colour but black, which turns clear
    /// (the renderer draws opaque pixels only)
    fn black_to_clear() -> Option<*mut AnyObject> {
        const N: usize = 32;
        let mut cube = Vec::with_capacity(N * N * N * 4);
        for b in 0..N {
            for g in 0..N {
                for r in 0..N {
                    let a = if r + g + b == 0 { 0.0 } else { 1.0 };
                    let step = |v: usize| v as f32 / (N - 1) as f32 * a;
                    cube.extend_from_slice(&[step(r), step(g), step(b), a]);
                }
            }
        }
        unsafe {
            let filter: *mut AnyObject =
                msg_send![class!(CIFilter), filterWithName: key(c"CIColorCube")];
            if filter.is_null() {
                return None;
            }
            let size: *mut AnyObject = msg_send![class!(NSNumber), numberWithUnsignedLong: N];
            let _: () = msg_send![filter, setValue: size, forKey: key(c"inputCubeDimension")];
            let data: *mut AnyObject = msg_send![
                class!(NSData),
                dataWithBytes: cube.as_ptr() as *const std::ffi::c_void,
                length: cube.len() * 4
            ];
            let _: () = msg_send![filter, setValue: data, forKey: key(c"inputCubeData")];
            Some(filter)
        }
    }

    pub fn show(w: &winit::window::Window, on: bool) {
        let Some(win) = ns_window(w) else { return };
        unsafe {
            if on {
                // in front without taking the keyboard or activating the app
                let _: () = msg_send![win, orderFrontRegardless];
            } else {
                let _: () = msg_send![win, orderOut: std::ptr::null::<AnyObject>()];
            }
        }
    }

    pub(super) fn front() -> Front {
        unsafe {
            let workspace: *mut AnyObject = msg_send![class!(NSWorkspace), sharedWorkspace];
            let app: *mut AnyObject = msg_send![workspace, frontmostApplication];
            if app.is_null() {
                return Front::default();
            }
            let pid: i32 = msg_send![app, processIdentifier];
            if pid as u32 == std::process::id() {
                return Front { ours: true, ..Default::default() };
            }
            // a full-screen game or app: its front window covers a whole
            // screen (native full screen, or a borderless full-screen window)
            Front { full_screen: covers_a_screen(pid), ours: false, area: None }
        }
    }

    /// macOS shows only panels that do not activate their app over another
    /// app's full-screen desktop (a game). winit makes plain windows, so its
    /// window class answers "non-activating panel" for the overlay alone,
    /// before the overlay window is made and first shown.
    pub fn allow_over_full_screen() {
        use std::sync::atomic::{AtomicBool, Ordering};
        static DONE: AtomicBool = AtomicBool::new(false);
        if DONE.load(Ordering::Relaxed) {
            return;
        }
        unsafe {
            // made by winit with the app's first window
            let Some(class) = AnyClass::get("WinitWindow") else {
                log::warn!("overlay: no WinitWindow class yet");
                return;
            };
            DONE.store(true, Ordering::Relaxed);
            #[cfg(target_arch = "aarch64")]
            let types = c"B@:";
            #[cfg(not(target_arch = "aarch64"))]
            let types = c"c@:";
            let added = class_addMethod(
                class,
                sel!(_isNonactivatingPanel),
                is_overlay as *const std::ffi::c_void,
                types.as_ptr(),
            );
            if added.is_false() {
                log::warn!("overlay: could not mark the overlay as a panel");
            }
        }
    }

    extern "C" fn is_overlay(this: *mut AnyObject, _cmd: Sel) -> Bool {
        unsafe {
            let title: *mut AnyObject = msg_send![this, title];
            if title.is_null() {
                return Bool::NO;
            }
            let text: *const std::ffi::c_char = msg_send![title, UTF8String];
            let yes = !text.is_null() && std::ffi::CStr::from_ptr(text).to_bytes() == super::TITLE.as_bytes();
            Bool::new(yes)
        }
    }

    extern "C" {
        fn class_addMethod(
            class: &AnyClass,
            name: Sel,
            imp: *const std::ffi::c_void,
            types: *const std::ffi::c_char,
        ) -> Bool;
    }

    // CIFilter for black_to_clear
    #[link(name = "CoreImage", kind = "framework")]
    extern "C" {}

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGWindowListCopyWindowInfo(option: u32, relative_to: u32) -> *mut AnyObject;
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFRelease(cf: *mut AnyObject);
    }

    unsafe fn key(name: &std::ffi::CStr) -> *mut AnyObject {
        msg_send![class!(NSString), stringWithUTF8String: name.as_ptr()]
    }

    unsafe fn number(dict: *mut AnyObject, name: &std::ffi::CStr) -> Option<f64> {
        let value: *mut AnyObject = msg_send![dict, objectForKey: key(name)];
        (!value.is_null()).then(|| msg_send![value, doubleValue])
    }

    /// Whether a window of `pid` fills one of the screens.
    fn covers_a_screen(pid: i32) -> bool {
        unsafe {
            let screens: *mut AnyObject = msg_send![class!(NSScreen), screens];
            let n: usize = msg_send![screens, count];
            let frames: Vec<objc2_frame::Rect> = (0..n)
                .map(|i| {
                    let s: *mut AnyObject = msg_send![screens, objectAtIndex: i];
                    msg_send![s, frame]
                })
                .collect();
            // on screen only, without the desktop
            let list = CGWindowListCopyWindowInfo((1 << 0) | (1 << 4), 0);
            if list.is_null() {
                return false;
            }
            let count: usize = msg_send![list, count];
            let mut covers = false;
            for i in 0..count {
                let w: *mut AnyObject = msg_send![list, objectAtIndex: i];
                if number(w, c"kCGWindowOwnerPID") != Some(pid as f64)
                    || number(w, c"kCGWindowLayer") != Some(0.0)
                {
                    continue;
                }
                let b: *mut AnyObject = msg_send![w, objectForKey: key(c"kCGWindowBounds")];
                if b.is_null() {
                    continue;
                }
                let (x, width, height) = (
                    number(b, c"X").unwrap_or(-1.0),
                    number(b, c"Width").unwrap_or(0.0),
                    number(b, c"Height").unwrap_or(0.0),
                );
                if frames.iter().any(|f| {
                    (f.x - x).abs() < 1.0 && (f.w - width).abs() < 1.0 && (f.h - height).abs() < 1.0
                }) {
                    covers = true;
                    break;
                }
            }
            CFRelease(list);
            covers
        }
    }

    mod objc2_frame {
        use objc2::encode::{Encode, Encoding};
        #[repr(C)]
        #[derive(Clone, Copy)]
        pub struct Rect {
            pub x: f64,
            pub y: f64,
            pub w: f64,
            pub h: f64,
        }
        unsafe impl Encode for Rect {
            const ENCODING: Encoding = Encoding::Struct(
                "CGRect",
                &[
                    Encoding::Struct("CGPoint", &[f64::ENCODING, f64::ENCODING]),
                    Encoding::Struct("CGSize", &[f64::ENCODING, f64::ENCODING]),
                ],
            );
        }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod native {
    use super::{winit, Front};

    /// The open overlay is Windows' for now: nothing to switch here
    pub fn interactive(_w: &winit::window::Window, _on: bool) {}
    pub fn take_focus(w: &winit::window::Window) {
        w.focus_window();
    }
    pub fn give_back(_game: isize) {}
    pub fn foreground_other() -> Option<isize> {
        None
    }
    pub fn is_ours_in_front() -> bool {
        false
    }
    pub fn area_of(_hwnd: isize) -> Option<super::Area> {
        None
    }

    pub fn setup(w: &winit::window::Window, _opacity: f32) {
        let _ = w.set_cursor_hittest(false);
    }

    pub fn show(w: &winit::window::Window, on: bool) {
        w.set_visible(on);
    }

    /// Not known here: only "outside games too" shows it on Linux
    pub(super) fn front() -> Front {
        Front::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat_page::LineData;

    const W: f32 = 1920.0;
    const H: f32 = 1080.0;

    fn inside(r: Rect) -> bool {
        r.x >= 0.0 && r.y >= 0.0 && r.x + r.w <= W + 0.01 && r.y + r.h <= H + 0.01
    }

    #[test]
    fn widgets_start_in_the_corner_chosen_and_stay_on_screen() {
        for corner in 0..4u8 {
            let s = Settings { overlay_corner: corner, ..Default::default() };
            let [voice, notes, chat] = places(&s, 1.0, W, H);
            assert!(inside(voice) && inside(notes) && inside(chat), "corner {corner}");
            let right = corner == 1 || corner == 3;
            assert_eq!(voice.x + voice.w / 2.0 > W / 2.0, right, "corner {corner}");
            assert_eq!(voice.y + voice.h / 2.0 > H / 2.0, corner >= 2, "corner {corner}");
            // none over another
            let apart = |a: Rect, b: Rect| a.x + a.w <= b.x + 0.01 || b.x + b.w <= a.x + 0.01 || a.y + a.h <= b.y + 0.01 || b.y + b.h <= a.y + 0.01;
            assert!(apart(voice, notes) && apart(voice, chat) && apart(notes, chat), "corner {corner}");
        }
    }

    #[test]
    fn dragged_widgets_keep_their_place_on_any_screen() {
        let mut s = Settings::default();
        apply_place(&mut s, Widget::Chat, 960.0, 270.0, W, H);
        assert_eq!(s.overlay_chat_at, Some((0.5, 0.25)));
        // the same place on a 4K screen
        let [_, _, chat] = places(&s, 1.0, 3840.0, 2160.0);
        assert_eq!((chat.x, chat.y), (1920.0, 540.0));
        // dropped past the edge: kept wholly on the screen
        apply_place(&mut s, Widget::Voice, 5000.0, 5000.0, W, H);
        let [voice, _, _] = places(&s, 1.25, W, H);
        assert!(inside(voice));
        // nonsense is ignored
        let before = s.overlay_notes_at;
        apply_place(&mut s, Widget::Notes, f32::NAN, 1.0, W, H);
        apply_place(&mut s, Widget::Notes, 1.0, 1.0, 0.0, H);
        assert_eq!(s.overlay_notes_at, before);
    }

    #[test]
    fn the_closed_window_is_only_round_the_widgets_shown() {
        let a = Rect { x: 10.0, y: 20.0, w: 100.0, h: 50.0 };
        let b = Rect { x: 200.0, y: 5.0, w: 30.0, h: 30.0 };
        assert_eq!(bounds([a, b]), Some(Rect { x: 10.0, y: 5.0, w: 220.0, h: 65.0 }));
        assert_eq!(bounds([a]), Some(a));
        assert_eq!(bounds(std::iter::empty()), None);
    }

    #[test]
    fn options_change_the_settings_they_name() {
        let mut s = Settings::default();
        assert!(apply_option(&mut s, "pin-chat", true) && s.overlay_pin_chat);
        assert!(apply_option(&mut s, "pin-voice", false) && !s.overlay_pin_voice);
        assert!(apply_option(&mut s, "bigger", true) && s.overlay_size == 2);
        assert!(apply_option(&mut s, "bigger", false) && s.overlay_size == 1);
        assert!(apply_option(&mut s, "toasts", false) && !s.overlay_toasts);
        assert!(apply_option(&mut s, "speaking-only", false) && !s.overlay_speaking_only);
        s.overlay_voice_at = Some((0.3, 0.3));
        assert!(apply_option(&mut s, "reset-voice", true) && s.overlay_voice_at.is_none());
        assert!(!apply_option(&mut s, "overlay", false));
        assert_eq!(Widget::parse("notes"), Some(Widget::Notes));
        assert_eq!(Widget::parse("x"), None);
    }

    fn line(id: &str, author: &str, text: &str, mine: bool) -> LineData {
        LineData { kind: 0, id: id.into(), author: author.into(), plain: text.into(), mine, ..Default::default() }
    }

    #[test]
    fn the_chat_shows_its_last_messages_as_plain_words() {
        let mut chat = ChatView { title: "Lobby".into(), ..Default::default() };
        chat.recent.push(LineData { kind: 1, id: "day".into(), ..Default::default() });
        for i in 0..50 {
            chat.recent.push(line(&format!("m{i}"), if i % 2 == 0 { "Sara" } else { "Omar" }, "  hi\n there ", false));
        }
        chat.recent.push(line("file", "Sara", "", false));
        let lines = chat_lines(&chat);
        assert_eq!(lines.len(), MAX_LINES);
        assert_eq!(lines.last().unwrap().text.as_str(), "…");
        assert_eq!(lines[0].text.as_str(), "hi there");
        // the first shown starts a group; a new author starts one
        assert!(lines[0].head && lines[1].head);
        assert_eq!(cut("abcdef", 4), "abc…");
    }

    #[test]
    fn fingerprints_tell_pictures_apart() {
        let a = vec![7u8; 4 * 64 * 64];
        let mut b = a.clone();
        assert_eq!(fingerprint(&a, 64, 64), fingerprint(&b, 64, 64));
        b[4 * 64 * 32 + 9] ^= 1;
        assert_ne!(fingerprint(&a, 64, 64), fingerprint(&b, 64, 64));
        // the same bytes at another size
        assert_ne!(fingerprint(&a, 64, 64), fingerprint(&a, 32, 128));
        assert_ne!(fingerprint(&a, 64, 64), 0);
    }

    #[test]
    fn only_messages_that_came_since_raise_a_toast() {
        let chat = ChatView {
            recent: vec![line("a", "Sara", "one", false), line("b", "Sara", "two", false)],
            ..Default::default()
        };
        let first = chat_lines(&chat);
        // seen for the first time (or its history just came): none
        let (seen, fresh) = new_messages(&HashSet::new(), &first);
        assert!(fresh.is_empty() && seen.len() == 2);
        let chat = ChatView {
            recent: vec![
                line("a", "Sara", "one", false),
                line("b", "Sara", "two", false),
                line("c", "Omar", "three", false),
                line("d", "Me", "mine", true),
            ],
            ..Default::default()
        };
        let (seen, fresh) = new_messages(&seen, &chat_lines(&chat));
        assert_eq!(fresh.iter().map(|l| l.id.as_str()).collect::<Vec<_>>(), ["c"]);
        assert_eq!(seen.len(), 4);
    }
}
