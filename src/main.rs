//! Zrzur Voice: a small voice-only Zrzur app for people who are gaming.
//!
//! One task (the controller) owns all state. The window, the tray, the
//! push-to-talk key, the events socket and the call send it messages; after
//! each change it sends the window a fresh view.

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod api;
mod audio;
mod autostart;
mod chat;
mod chat_page;
mod commands;
mod components;
mod dock;
mod format;
mod gateway;
mod memory;
mod perms;
mod privacy;
mod reopen;
mod screen;
mod model;
mod overlay;
mod overlay_words;
mod pictures;
mod session;
mod settings;
mod tray;
mod voice;
mod zrzur_app;

use api::{Api, LoginResult, ServerConfig, Session};
use chat_page::ChatCmd;
use gateway::GatewayEvent;
use model::{Change, ChannelKind, Model};
use settings::Settings;
use slint::{Color, ComponentHandle, Model as _, ModelRc, SharedString, VecModel};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;
use voice::{Call, CallEvent, Devices};
use zrzur_hotkey::{Combo, Input};

slint::include_modules!();

enum Cmd {
    Login(String, String),
    Mfa(String, bool),
    LoginDone(anyhow::Result<LoginResult>),
    BackToLogin,
    /// "Continue with Zrzur": ask the Zrzur app (or website) to sign us in
    ZrzurSignIn,
    HandoffStarted(anyhow::Result<api::Handoff>),
    /// The request's number, and how it ended
    HandoffDone(u64, anyhow::Result<Session>),
    HandoffCancel,
    /// Open the request on the website instead of the Zrzur app
    HandoffInBrowser,
    /// Whether the Zrzur app is installed (looked up at start)
    ZrzurApp(bool),
    SignOut,
    Gateway(GatewayEvent),
    Config(ServerConfig),
    VoiceLevels(Vec<(u32, u64)>),
    User(serde_json::Value),
    Join(String),
    Rejoin(String),
    /// A join finished: (the join's number, channel, the call)
    Joined(u64, String, anyhow::Result<Call>),
    Leave,
    /// Something happened in the call with this join number
    CallEvent(u64, CallEvent),
    ToggleMute,
    ToggleDeafen,
    ToggleServer(String),
    Volume(String, f32),
    /// Mute or unmute a person for yourself only
    Silence(String, bool),
    /// "mic-volume" or "speaker-volume", 0..2
    Level(String, f32),
    OpenSettings,
    CloseSettings,
    PickInput(usize),
    /// The window was resized (logical pixels): kept for the next start
    WindowSize(f32, f32),
    PickOutput(usize),
    Option(String, bool),
    /// The overlay's corner or size
    OverlayPick(String, i32),
    OverlayOpacity(f32),
    /// Noise isolation 0 off, 1 standard, 2 strong, 3 AI
    Isolation(i32),
    /// Open a page of the Zrzur website in the browser
    OpenLink(String),
    /// Give unused memory back to the system (a moment after this)
    Trim,
    /// Settings: hear yourself, play a test sound
    HearMyself(bool),
    TestSound,
    /// Choose the key for "ptt", "mute", "deafen" or "overlay"
    Bind(String),
    Bound(Combo),
    /// The overlay key: open the overlay over the game in a call (or
    /// close it); outside a call, show or hide it
    ToggleOverlay,
    /// A widget's option in the overlay (pin, speaking only…): overlay.rs
    OverlayOption(String, bool),
    /// A widget dropped in the open overlay: (its name, x, y, the screen's
    /// width and height), in logical pixels
    OverlayPlace(String, f32, f32, f32, f32),
    /// The share key: your screen in the call (the one picked last, at the
    /// quality chosen), or out again
    ToggleShare,
    /// The share button: stop sharing, or ask which screen and how good
    ShareAsk,
    /// The screens to pick from and the account's limits came: (the call's
    /// join number, what the account allows, the screens)
    /// join number, what the account allows, the screens, the apps' windows)
    ShareChoices(u64, screen::Limit, Vec<screen::Screen>, Vec<screen::Screen>),
    /// Picked in the share window: (0 a screen, 1 an app; its place in its
    /// list; the quality's place)
    ShareGo(i32, i32, i32),
    /// The share window was closed without sharing
    ShareCancel,
    /// A share started (or could not): (the call's join number, the share)
    ShareStarted(u64, anyhow::Result<screen::Share>),
    PttHeld(bool),
    Tick,
    ClearError(u64),
    /// The chat of the call (see chat_page.rs)
    Chat(chat_page::ChatCmd),
    /// The chat key: the window out on the chat, or away again
    ChatKey,
    /// The side button's handle was dragged to here along its edge
    DockPlace(f32),
    /// The window slid out from the side button
    DockOut,
    /// Show only this server in the list (again: all of them)
    FocusServer(String),
    /// Write the settings file (a moment after the last change)
    SaveSettings,
    /// The window came to the front (true) or went to the background
    Focus(bool),
    Quit,
}

type Tx = mpsc::UnboundedSender<Cmd>;

/// What the window shows, built by the controller and applied on the UI thread.
struct View {
    page: &'static str,
    busy: bool,
    error: String,
    online: bool,
    me_name: String,
    me_color: Color,
    me_pic: i32,
    me_speaking: bool,
    mfa_hint: String,
    zrzur_app: bool,
    waiting_zrzur: bool,
    use_recovery: Option<bool>,
    in_call: bool,
    call_name: String,
    call_place: String,
    call_state: String,
    people: Vec<Person>,
    rows: Vec<Row>,
    /// Your screen in the call ("1080p 60"), or one starting
    sharing_me: bool,
    share_busy: bool,
    share_label: String,
    /// The window to pick a screen and a quality is open
    share_picker: bool,
    /// The server you are inside (its heading); an empty id on the list of servers
    server: Row,
    muted: bool,
    deafened: bool,
    ptt: bool,
    ptt_label: String,
    mute_label: String,
    deafen_label: String,
    overlay_label: String,
    chat_label: String,
    dock: dock::DockState,
    binding_for: String,
    ptt_held: bool,
    can_speak: bool,
    can_hear: bool,
    inputs: Vec<SharedString>,
    outputs: Vec<SharedString>,
    input_index: i32,
    output_index: i32,
    settings: Settings,
    binding: bool,
    ptt_allowed: bool,
    mic_level: f32,
    hearing_myself: bool,
    voice_passing: bool,
    chat: chat_page::ChatView,
}

/// Tries to go back into a call after the connection dropped
const MAX_REJOINS: u32 = 8;
/// The longest a join may take before it counts as failed
const JOIN_TIMEOUT: Duration = Duration::from_secs(30);
/// The longest closing a call may hold up quitting
const QUIT_LEAVE_TIMEOUT: Duration = Duration::from_secs(3);
/// A call closing in the background is given up after this
const LEAVE_TIMEOUT: Duration = Duration::from_secs(10);
/// Settings are written this long after the last change (a slider sends
/// many changes while it moves)
const SAVE_DELAY: Duration = Duration::from_millis(600);

/// The keys that work anywhere, inside games too
#[derive(Clone, Copy, Default, PartialEq)]
struct Keys {
    ptt: Option<Combo>,
    mute: Option<Combo>,
    deafen: Option<Combo>,
    overlay: Option<Combo>,
    chat: Option<Combo>,
    share: Option<Combo>,
}

impl Keys {
    fn from_settings(s: &Settings) -> Self {
        Self {
            ptt: Combo::from_code(&s.ptt_key),
            mute: Combo::from_code(&s.mute_key),
            deafen: Combo::from_code(&s.deafen_key),
            overlay: Combo::from_code(&s.overlay_key),
            chat: Combo::from_code(&s.chat_key),
            share: Combo::from_code(&s.share_key),
        }
    }

    fn any_shortcut(&self) -> bool {
        self.shortcuts().iter().any(|(c, _)| c.is_some())
    }

    /// A game controller button is in one of them: the controller is read
    fn uses_pad(&self) -> bool {
        self.ptt.into_iter().chain(self.shortcuts().into_iter().filter_map(|(c, _)| c)).any(|c| c.uses_pad())
    }

    /// A mouse button is in one of them: the mouse is hooked
    fn uses_mouse(&self) -> bool {
        self.ptt
            .into_iter()
            .chain(self.shortcuts().into_iter().filter_map(|(c, _)| c))
            .any(|c| c.inputs().any(|i| matches!(i, Input::Mouse(_))))
    }

    /// The keys that do something once when pressed, and what
    fn shortcuts(&self) -> [Shortcut; 5] {
        [
            (self.mute, || Cmd::ToggleMute),
            (self.deafen, || Cmd::ToggleDeafen),
            (self.overlay, || Cmd::ToggleOverlay),
            (self.chat, || Cmd::ChatKey),
            (self.share, || Cmd::ToggleShare),
        ]
    }
}

/// The key that cancels choosing a key (and clears the one chosen)
#[cfg(target_os = "macos")]
const CANCEL_KEY: Input = Input::Key(53);
#[cfg(not(target_os = "macos"))]
const CANCEL_KEY: Input = Input::Key(0x1B);

/// A shortcut and the command it sends
type Shortcut = (Option<Combo>, fn() -> Cmd);

const PALETTE: [(u8, u8, u8); 8] = [
    (0xE0, 0x19, 0x5F),
    (0x2F, 0x6F, 0xD6),
    (0x7B, 0x3F, 0xBF),
    (0x1F, 0x8F, 0x7A),
    (0xC2, 0x33, 0x7A),
    (0xD9, 0x82, 0x2B),
    (0x3B, 0x8E, 0xA5),
    (0x8E, 0x5B, 0xD8),
];

fn tint(id: &str) -> Color {
    let h = id.bytes().fold(0u32, |a, b| a.wrapping_mul(31).wrapping_add(b as u32));
    let (r, g, b) = PALETTE[(h % PALETTE.len() as u32) as usize];
    Color::from_rgb_u8(r, g, b)
}

fn initial(name: &str) -> SharedString {
    name.chars().next().map(|c| c.to_uppercase().collect::<String>()).unwrap_or_default().into()
}

struct Controller {
    tx: Tx,
    ui: slint::Weak<AppWindow>,
    api: Api,
    session: Option<Session>,
    config: Option<ServerConfig>,
    model: Model,
    settings: Settings,
    shared: Arc<audio::Shared>,
    gateway: Option<tokio::task::JoinHandle<()>>,
    /// Frames for the events socket (typing)
    gateway_send: Option<mpsc::UnboundedSender<serde_json::Value>>,
    online: bool,
    page: &'static str,
    busy: bool,
    error: String,
    error_id: u64,
    mfa_ticket: Option<String>,
    mfa_methods: Vec<String>,
    /// The call we are in, and the channel we are joining or in
    call: Option<Call>,
    /// Your screen in the call, and a share on its way
    share: Option<screen::Share>,
    share_busy: bool,
    /// The share window: what it offers (none while closed)
    share_pick: Option<SharePick>,
    demo_sharing: bool,
    call_channel: Option<String>,
    call_state: String,
    leaving_on_purpose: bool,
    /// Counts joins and leaves: a finished join or a call event that carries
    /// an older number belongs to a call already left, and is ignored (the
    /// "left" of the old room must not end the new one)
    call_number: u64,
    speakers: HashSet<String>,
    /// People heard in the call, and whether their voice is playing now:
    /// the speaking rings, without the voice server's delay
    voices: HashMap<String, bool>,
    /// People sharing a screen in our call (from the call itself)
    sharing: HashSet<String>,
    muted: bool,
    deafened: bool,
    ptt_held: bool,
    can_speak: bool,
    can_hear: bool,
    ptt_allowed: bool,
    binding: Arc<AtomicBool>,
    /// Which action the next key press is for, while `binding`
    binding_for: String,
    keys: Arc<parking_lot::Mutex<Keys>>,
    fetching: HashSet<String>,
    voice_levels: Vec<(u32, u64)>,
    /// Device names, read when Settings opens (not on every refresh)
    inputs: Vec<String>,
    outputs: Vec<String>,
    last_local_speaking: bool,
    tick_on: Arc<AtomicBool>,
    ticking: Arc<AtomicBool>,
    /// Picture key ("avatars/<file>") -> its place in the window's list
    pics: parking_lot::Mutex<std::collections::HashMap<String, i32>>,
    /// Times we went back into a dropped call since it last connected
    rejoins: u32,
    hearing_myself: bool,
    /// The microphone, open while Settings shows (and no call), for the meter
    mic_test: Option<audio::Engine>,
    /// The Zrzur app is installed: "Continue with Zrzur" asks it
    zrzur_app: bool,
    /// A sign-in request waiting for Allow in the Zrzur app or website
    handoff: Option<api::Handoff>,
    /// Bumped on every new or cancelled request, so an old one's answer is dropped
    handoff_number: Arc<std::sync::atomic::AtomicU64>,
    /// "Continue with Zrzur" already started by itself once
    handoff_tried: bool,
    /// A settings write is waiting (see SAVE_DELAY)
    save_pending: bool,
    /// The device problems already told (audio::MIC_DOWN, SPEAKERS_DOWN)
    device_trouble: u8,
    /// The chat of the call (see chat.rs) and its page (chat_page.rs)
    chat: Option<chat::Chat>,
    chat_page: chat_page::State,
    /// Keys of the message pictures asked for (let go with the page)
    chat_media: parking_lot::Mutex<HashSet<String>>,
    /// Sample data, no account (ZRZUR_DEMO): no requests to the server
    demo: bool,
    /// The window is in front (a new message there is read at once)
    focused: bool,
}

/// A call ends: its sound stops at once, the room is closed in the
/// background, so a slow or dead network never holds up the app.
fn close_call(mut call: Call) {
    call.stop_audio();
    tokio::spawn(async move {
        if tokio::time::timeout(LEAVE_TIMEOUT, call.leave()).await.is_err() {
            log::warn!("leaving the call took too long; dropped");
        }
    });
}

thread_local! {
    /// The pictures the window shows, by place (UI thread only)
    static PICTURES: std::rc::Rc<VecModel<slint::Image>> = std::rc::Rc::new(VecModel::default());
}

fn set_picture(slot: i32, buf: slint::SharedPixelBuffer<slint::Rgba8Pixel>) {
    set_image(slot, slint::Image::from_rgba8(buf));
}

fn set_image(slot: i32, image: slint::Image) {
    PICTURES.with(|list| {
        let slot = slot as usize;
        while list.row_count() <= slot {
            list.push(slint::Image::default());
        }
        list.set_row_data(slot, image);
    });
}

/// The first place in the window's picture list no picture holds (places
/// of pictures let go are used again: the list never grows past what is
/// shown, and two pictures never share one)
pub(crate) fn free_slot(pics: &std::collections::HashMap<String, i32>) -> i32 {
    let used: std::collections::HashSet<i32> = pics.values().copied().collect();
    (0..).find(|i| !used.contains(i)).unwrap_or(0)
}

impl Controller {
    /// The place of a picture in the window's list; the first ask starts
    /// the download. -1: no picture (the initial is shown).
    fn picture(&self, key: String, url: String, shape: pictures::Shape) -> i32 {
        let mut pics = self.pics.lock();
        if let Some(&slot) = pics.get(&key) {
            return slot;
        }
        let slot = crate::free_slot(&pics);
        pics.insert(key, slot);
        let api = self.api.clone();
        tokio::spawn(async move {
            let bytes = match api.picture(&url).await {
                Ok(b) => b,
                Err(e) => return log::debug!("picture {url}: {e:#}"),
            };
            match tokio::task::spawn_blocking(move || pictures::prepare(&bytes, shape)).await {
                Ok(Ok(buf)) => {
                    let _ = slint::invoke_from_event_loop(move || set_picture(slot, buf));
                }
                Ok(Err(e)) => log::debug!("picture {url}: {e:#}"),
                Err(_) => {}
            }
        });
        slot
    }

    fn user_pic(&self, id: &str) -> i32 {
        let Some(user) = self.model.users.get(id) else { return -1 };
        if user.avatar.is_none() && !user.official {
            // Zrzur's own face for this account, as in the web and phone
            // apps (the server's default picture is the old one)
            return self.default_pic(pictures::default_avatar_index(id));
        }
        let Some(cfg) = &self.config else { return -1 };
        let (key, url) = match &user.avatar {
            // the small preview (96 px): the window shows 40 at most
            Some(f) => (format!("avatars/{f}"), format!("{}/avatars/{f}?size=small", cfg.files)),
            // official accounts: the logo, from the server (as the web app)
            None => (format!("default/{id}"), format!("{}/users/{id}/default_avatar?v=2", api::API_URL)),
        };
        self.picture(key, url, pictures::Shape::Circle)
    }

    /// The place of the default picture `index` in the window's list (made
    /// once, shared by everyone who has it)
    fn default_pic(&self, index: usize) -> i32 {
        let mut pics = self.pics.lock();
        let key = format!("zrzur-default/{index}");
        if let Some(&slot) = pics.get(&key) {
            return slot;
        }
        let slot = crate::free_slot(&pics);
        pics.insert(key, slot);
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(image) = pictures::default_avatar(index) {
                set_image(slot, image);
            }
        });
        slot
    }

    fn server_pic(&self, server: &model::Server) -> i32 {
        let (Some(cfg), Some(f)) = (&self.config, &server.icon) else { return -1 };
        self.picture(format!("icons/{f}"), format!("{}/icons/{f}?size=small", cfg.files), pictures::Shape::Rounded)
    }

    fn view(&self) -> View {
        let m = &self.model;
        let in_call = self.call_channel.is_some();
        let local_speaking = self.call.is_some() && self.shared.speaking.load(Ordering::Relaxed);
        // others: their voice as it plays here; the voice server's list only
        // for someone not heard here (speakers down, not subscribed yet)
        let heard_here = self.device_trouble & audio::SPEAKERS_DOWN == 0;
        let speaking = |id: &str, ch: &str| {
            self.call_channel.as_deref() == Some(ch)
                && if id == m.me {
                    local_speaking
                } else {
                    match self.voices.get(id) {
                        Some(on) if heard_here => *on,
                        _ => self.speakers.contains(id),
                    }
                }
        };

        // sharing a screen: as the server says, or as seen in our call (sooner)
        let me_sharing = self.share.is_some() || self.demo_sharing;
        let live = |p: &model::Participant| {
            p.sharing || (self.call.is_some() && self.sharing.contains(&p.id)) || (p.id == m.me && me_sharing)
        };

        let mut people = Vec::new();
        let (mut call_name, mut call_place) = (String::new(), String::new());
        if let Some(ch) = &self.call_channel {
            if let Some(c) = m.channels.get(ch) {
                call_name = m.call_name(c);
                call_place = match &c.kind {
                    ChannelKind::Voice { .. } => m.server_of(ch).map(|s| s.name.clone()).unwrap_or_default(),
                    ChannelKind::DirectMessage { .. } => "Direct call".into(),
                    ChannelKind::Group { .. } => "Group call".into(),
                    ChannelKind::Text { .. } | ChannelKind::Other => String::new(),
                };
            }
            let mut list: Vec<_> = m.voice.get(ch).cloned().unwrap_or_default();
            if self.call.is_some() && !list.iter().any(|p| p.id == m.me) {
                list.push(model::Participant { id: m.me.clone(), joined_at: i64::MAX, publishing: true, receiving: true, sharing: false });
            }
            for p in list {
                let me = p.id == m.me;
                let name = m.user_name(&p.id);
                people.push(Person {
                    id: p.id.clone().into(),
                    initial: initial(&name),
                    name: name.into(),
                    color: tint(&p.id),
                    pic: self.user_pic(&p.id),
                    speaking: speaking(&p.id, ch),
                    muted: if me { self.muted || self.deafened } else { !p.publishing },
                    deafened: if me { self.deafened } else { !p.receiving },
                    me,
                    volume: self.settings.volume(&p.id),
                    silenced: !me && self.settings.silenced.contains(&p.id),
                    live: live(&p),
                });
            }
        }

        let person_rows = |ch: &str, out: &mut Vec<Row>| {
            for p in m.voice.get(ch).into_iter().flatten() {
                let name = m.user_name(&p.id);
                let me = p.id == m.me;
                out.push(Row {
                    kind: 2,
                    id: p.id.clone().into(),
                    initial: initial(&name),
                    name: name.into(),
                    color: tint(&p.id),
                    pic: self.user_pic(&p.id),
                    count: 0,
                    active: false,
                    collapsed: false,
                    speaking: speaking(&p.id, ch),
                    muted: if me && self.call.is_some() { self.muted || self.deafened } else { !p.publishing },
                    deafened: if me && self.call.is_some() { self.deafened } else { !p.receiving },
                    maker: false,
                    live: live(p),
                    ..Default::default()
                });
            }
        };
        let count = |ch: &str| m.voice.get(ch).map(|l| l.len()).unwrap_or(0) as i32;

        let mut rows = Vec::new();
        // calls in DMs and groups that are going on now
        let mut calls: Vec<_> = m
            .channels
            .values()
            .filter(|c| matches!(c.kind, ChannelKind::DirectMessage { .. } | ChannelKind::Group { .. }))
            .filter(|c| count(&c.id) > 0 || self.call_channel.as_deref() == Some(c.id.as_str()))
            .collect();
        calls.sort_by(|a, b| a.id.cmp(&b.id));
        if !calls.is_empty() {
            rows.push(Row { kind: 3, name: "PRIVATE CALLS".into(), pic: -1, ..Default::default() });
            for c in calls {
                let other = match &c.kind {
                    ChannelKind::DirectMessage { recipients } | ChannelKind::Group { recipients } => {
                        recipients.iter().find(|r| **r != m.me).cloned().unwrap_or_default()
                    }
                    _ => String::new(),
                };
                let name = m.call_name(c);
                rows.push(Row {
                    kind: 4,
                    id: c.id.clone().into(),
                    initial: initial(&name),
                    color: tint(&other),
                    pic: self.user_pic(&other),
                    name: name.into(),
                    count: count(&c.id),
                    active: self.call_channel.as_deref() == Some(c.id.as_str()),
                    ..Default::default()
                });
                // a DM row already shows the other person; groups list everyone
                if matches!(c.kind, ChannelKind::Group { .. }) {
                    person_rows(&c.id, &mut rows);
                }
            }
        }
        // inside one server (as in the Zrzur app): its channels under their
        // categories; otherwise the list of servers, each a door into it
        let inside = m.servers.iter().find(|s| s.id == self.settings.only_server);
        let mut server_head = Row::default();
        let room_rows = |c: &model::Channel, rows: &mut Vec<Row>| {
            let maker = matches!(c.kind, ChannelKind::Voice { maker: true, .. });
            let active = self.call_channel.as_deref() == Some(c.id.as_str());
            // the room you are in stays open to you whatever changes
            let access = if active { model::Access::Open } else { m.access(&c.id) };
            let limit = c.rules.max_users.map(|max| format!("{}/{}", count(&c.id), max)).unwrap_or_default();
            rows.push(Row {
                kind: 1,
                id: c.id.clone().into(),
                name: c.name.clone().into(),
                count: count(&c.id),
                active,
                maker,
                pic: -1,
                locked: matches!(access, model::Access::Closed(_)),
                full: access == model::Access::Full,
                listen: access == model::Access::ListenOnly || (active && !self.can_speak),
                limit: limit.into(),
                ..Default::default()
            });
            // the call card already lists the room you are in
            if !active {
                person_rows(&c.id, rows);
            }
        };
        if let Some(s) = inside {
            let voice_total: i32 = s.channels.iter().map(|c| count(c)).sum();
            server_head = Row {
                kind: 0,
                id: s.id.clone().into(),
                initial: initial(&s.name),
                name: s.name.clone().into(),
                color: tint(&s.id),
                pic: self.server_pic(s),
                count: voice_total,
                ..Default::default()
            };
            // its voice rooms only, in the server's order (rooms in no
            // category first); each room has its own chat inside
            let in_category: std::collections::HashSet<&str> =
                s.categories.iter().flat_map(|c| c.channels.iter().map(String::as_str)).collect();
            let order = s
                .channels
                .iter()
                .filter(|id| !in_category.contains(id.as_str()))
                .chain(s.categories.iter().flat_map(|c| c.channels.iter()));
            for id in order {
                if let Some(c) = m.channels.get(id).filter(|c| matches!(c.kind, ChannelKind::Voice { .. })) {
                    room_rows(c, &mut rows);
                }
            }
        } else {
            let mut first_server = true;
            // servers without a voice room are left out
            let has_voice = |s: &model::Server| {
                s.channels.iter().any(|id| matches!(m.channels.get(id).map(|c| &c.kind), Some(ChannelKind::Voice { .. })))
            };
            for s in m.servers.iter().filter(|s| has_voice(s)) {
                if first_server {
                    rows.push(Row { kind: 3, name: "SERVERS".into(), pic: -1, ..Default::default() });
                    first_server = false;
                }
                // a call going on in it shows beside its name
                let live_here = s.channels.iter().any(|c| self.call_channel.as_deref() == Some(c.as_str()));
                rows.push(Row {
                    kind: 0,
                    id: s.id.clone().into(),
                    initial: initial(&s.name),
                    name: s.name.clone().into(),
                    color: tint(&s.id),
                    pic: self.server_pic(s),
                    count: s.channels.iter().map(|c| count(c)).sum(),
                    active: live_here,
                    ..Default::default()
                });
            }
        }

        if in_call {
            rows.clear();
            server_head = Row::default();
        }

        let keys = Keys::from_settings(&self.settings);
        let label = |k: Option<Combo>| k.map(|k| k.label()).unwrap_or_default();
        let (inputs, outputs) = (&self.inputs, &self.outputs);
        let index = |list: &[String], name: &str| {
            list.iter().position(|n| n == name).map(|i| i as i32 + 1).unwrap_or(0)
        };
        let with_default = |list: &[String]| {
            std::iter::once(SharedString::from("System default")).chain(list.iter().map(|s| s.into())).collect()
        };

        View {
            page: self.page,
            busy: self.busy,
            error: self.error.clone(),
            online: self.online,
            me_name: if m.me.is_empty() { String::new() } else { m.user_name(&m.me) },
            me_color: tint(&m.me),
            me_pic: self.user_pic(&m.me),
            me_speaking: local_speaking && !self.muted && !self.deafened,
            mfa_hint: "Enter the 6-digit code from your authenticator app.".into(),
            zrzur_app: self.zrzur_app,
            waiting_zrzur: self.handoff.is_some(),
            use_recovery: None,
            in_call,
            call_name,
            call_place,
            call_state: self.call_state.clone(),
            people,
            rows,
            server: server_head,
            sharing_me: self.share.is_some() || self.demo_sharing,
            share_busy: self.share_busy,
            share_picker: self.share_pick.as_ref().is_some_and(|p| p.number == self.call_number)
                && (self.call.is_some() || self.demo)
                && self.call_state == "Connected",
            share_label: self.share.as_ref().map(|s| s.limit.label()).unwrap_or_else(|| if self.demo_sharing { "1080p 60".into() } else { String::new() }),
            muted: self.muted,
            deafened: self.deafened,
            ptt: self.settings.push_to_talk,
            ptt_label: label(keys.ptt),
            mute_label: label(keys.mute),
            deafen_label: label(keys.deafen),
            // none chosen: the overlay's own key (held while a game is in front)
            overlay_label: keys.overlay.map(|k| k.label()).unwrap_or_else(|| overlay::DEFAULT_KEY_LABEL.into()),
            chat_label: label(keys.chat),
            dock: dock::DockState {
                on: self.settings.dock,
                side: self.settings.dock_side,
                place: self.settings.dock_place,
                unread: self.chat.as_ref().map(|c| c.unread.min(999) as i32).unwrap_or(0),
                in_call: in_call,
                talking: self.call.is_some() && self.voices.values().any(|on| *on),
                autotuck: self.settings.dock_autotuck,
            },
            binding_for: self.binding_for.clone(),
            ptt_held: self.ptt_held,
            can_speak: self.can_speak,
            can_hear: self.can_hear,
            input_index: index(inputs, &self.settings.input),
            output_index: index(outputs, &self.settings.output),
            inputs: with_default(inputs),
            outputs: with_default(outputs),
            settings: self.settings.clone(),
            binding: self.binding.load(Ordering::Relaxed),
            ptt_allowed: self.ptt_allowed,
            // decibels, as people hear it: -60 dB empty, 0 dB full
            mic_level: ((20.0 * self.shared.level().max(1e-6).log10() + 60.0) / 60.0).clamp(0.0, 1.0),
            hearing_myself: self.hearing_myself,
            // what goes out has a voice in it (after isolation and the gate)
            voice_passing: self.shared.speaking.load(Ordering::Relaxed),
            chat: self.chat_view(),
        }
    }

    fn render(&self) {
        let view = self.view();
        let ui = self.ui.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = ui.upgrade() {
                apply(&ui, view);
            }
        });
    }

    fn show_error(&mut self, text: impl Into<String>) {
        self.error = text.into();
        self.error_id += 1;
        let (tx, id) = (self.tx.clone(), self.error_id);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(7)).await;
            let _ = tx.send(Cmd::ClearError(id));
        });
    }

    /// Settings without a call: open the microphone for the meter only
    /// (nothing is sent anywhere).
    fn sync_mic_test(&mut self) {
        let want = self.page == "settings" && self.call.is_none() && self.call_channel.is_none();
        self.mic_test = None;
        if want {
            let (frames, _) = mpsc::channel(1);
            self.mic_test =
                Some(audio::start(self.shared.clone(), self.settings.input.clone(), self.settings.output.clone(), frames));
        }
    }

    fn sync_audio_flags(&self) {
        self.shared.set_volumes(self.settings.mic_volume, self.settings.speaker_volume);
        // the voice server decides whether you may speak in this room
        self.shared.transmit.store(!self.muted && !self.deafened && self.can_speak, Ordering::Relaxed);
        self.shared.ptt_mode.store(self.settings.push_to_talk, Ordering::Relaxed);
        self.shared.ptt_open.store(self.ptt_held, Ordering::Relaxed);
        self.shared.deafened.store(self.deafened, Ordering::Relaxed);
        // the app's levels: Off, Standard (RNNoise), Strong (RNNoise that
        // also quietens what is not speech), AI (DeepFilterNet); music: none
        let music = self.settings.high_quality;
        self.shared.rnnoise.store(self.settings.isolation >= 1 && !music, Ordering::Relaxed);
        self.shared.strong.store(self.settings.isolation == 2 && !music, Ordering::Relaxed);
        // input sensitivity, as the app: off with push to talk (the key
        // decides) and with music (quiet passages must not be cut)
        self.shared.gate.store(!self.settings.push_to_talk && !music, Ordering::Relaxed);
        let ai = self.settings.isolation >= 3 && !music;
        self.shared.set_ai(ai);
        if ai && (self.call.is_some() || self.mic_test.is_some()) {
            self.shared.load_deep();
        }
    }

    fn start_session(&mut self, session: Session) {
        self.api = self.api.with_token(Some(session.token.clone()));
        self.model = Model { me: session.user_id.clone(), ..Default::default() };
        self.session = Some(session.clone());
        self.page = "main";
        self.error.clear();
        let (tx, api) = (self.tx.clone(), self.api.clone());
        let (send_tx, send_rx) = mpsc::unbounded_channel();
        self.gateway_send = Some(send_tx);
        let task = tokio::spawn(async move {
            // the socket address comes from the server's config
            let mut wait = 1;
            let config = loop {
                match api.config().await {
                    Ok(c) => break c,
                    Err(e) => {
                        log::warn!("config: {e:#}");
                        tokio::time::sleep(Duration::from_secs(wait)).await;
                        wait = (wait * 2).min(30);
                    }
                }
            };
            let ws = config.ws.clone();
            let _ = tx.send(Cmd::Config(config));
            if let Ok(levels) = api.voice_levels().await {
                let _ = tx.send(Cmd::VoiceLevels(levels));
            }
            let (gtx, mut grx) = mpsc::unbounded_channel();
            let socket = tokio::spawn(gateway::run(ws, session.token, gtx, send_rx));
            while let Some(e) = grx.recv().await {
                if tx.send(Cmd::Gateway(e)).is_err() {
                    break;
                }
            }
            socket.abort();
        });
        if let Some(old) = self.gateway.replace(task) {
            old.abort();
        }
    }

    async fn sign_out(&mut self, tell_server: bool) {
        self.leave_call().await;
        if tell_server {
            let _ = self.api.logout().await;
        }
        session::clear();
        if let Some(g) = self.gateway.take() {
            g.abort();
        }
        self.gateway_send = None;
        self.session = None;
        self.api = self.api.with_token(None);
        self.model = Model::default();
        self.online = false;
        self.page = "login";
    }

    async fn leave_call(&mut self) {
        self.leaving_on_purpose = true;
        self.end_share();
        self.call_number += 1;
        if let Some(call) = self.call.take() {
            close_call(call);
        }
        self.call_channel = None;
        self.call_state.clear();
        self.speakers.clear();
        self.voices.clear();
        self.sharing.clear();
        self.ptt_held = false;
        self.can_speak = true;
        self.can_hear = true;
        // leaving clears everyone you heard, your test voice too
        self.hearing_myself = false;
        self.shared.set_loopback(false);
        self.sync_ticker();
        self.sync_mic_test();
        self.trim_soon();
    }

    /// Why you can't join a room now, if you can't (the server would refuse).
    fn refusal(&self, channel: &str) -> Option<String> {
        match self.model.access(channel) {
            model::Access::Closed(why) => Some(why.to_string()),
            model::Access::Full => Some("This room is full.".to_string()),
            model::Access::Open | model::Access::ListenOnly => None,
        }
    }

    /// Trim once things have settled (pictures decoded, audio threads gone).
    fn trim_soon(&self) {
        tokio::spawn(async {
            tokio::time::sleep(Duration::from_secs(3)).await;
            let _ = tokio::task::spawn_blocking(memory::trim).await;
        });
    }

    fn sync_ticker(&mut self) {
        // a 20 Hz tick only while in a call or in settings (speaking rings,
        // mic meter); nothing wakes the app when idle
        let want = self.call.is_some() || self.page == "settings";
        self.tick_on.store(want, Ordering::Relaxed);
        if want && !self.ticking.swap(true, Ordering::Relaxed) {
            let (tx, on, ticking) = (self.tx.clone(), self.tick_on.clone(), self.ticking.clone());
            tokio::spawn(async move {
                let mut t = tokio::time::interval(Duration::from_millis(50));
                loop {
                    t.tick().await;
                    if !on.load(Ordering::Relaxed) || tx.send(Cmd::Tick).is_err() {
                        ticking.store(false, Ordering::Relaxed);
                        break;
                    }
                }
            });
        }
    }

    fn node_url(&self, name: &str) -> Option<String> {
        self.config.as_ref()?.nodes.iter().find(|n| n.name == name).map(|n| n.url.clone())
    }

    /// Join a channel: make a room first for "create a room" channels.
    fn join(&mut self, channel: String, given: Option<(String, String)>) {
        // the call opens the microphone itself
        self.mic_test = None;
        let Some(config) = self.config.clone() else {
            self.show_error("Still connecting to Zrzur. Try again in a moment.");
            return;
        };
        let maker = matches!(self.model.channels.get(&channel).map(|c| &c.kind), Some(ChannelKind::Voice { maker: true, .. }));
        self.call_channel = Some(channel.clone());
        self.call_state = "Connecting…".into();
        // until the voice server says: what the room's permissions say
        self.can_speak = self.model.access(&channel) != model::Access::ListenOnly;
        self.can_hear = true;
        self.leaving_on_purpose = false;
        self.call_number += 1;
        let number = self.call_number;
        self.apply_processing();
        self.sync_audio_flags();
        let quality = self.quality(&channel);
        let (tx, api, shared) = (self.tx.clone(), self.api.clone(), self.shared.clone());
        let devices = Devices { input: self.settings.input.clone(), output: self.settings.output.clone() };
        let volumes = self.settings.gains();
        tokio::spawn(async move {
            let result: anyhow::Result<(String, Call)> = async {
                let mut channel = channel;
                if maker && given.is_none() {
                    let room = api.make_room(&channel).await?;
                    channel = room["_id"].as_str().unwrap_or_default().to_string();
                    let _ = tx.send(Cmd::Gateway(GatewayEvent::Event(serde_json::json!({
                        "type": "ChannelCreate", "_id": channel, "channel_type": "TextChannel",
                        "server": room["server"], "name": room["name"], "voice": room["voice"]
                    }))));
                }
                let (url, token) = match given {
                    Some(g) => g,
                    None => {
                        let node = config.nodes.first().ok_or_else(|| anyhow::anyhow!("Voice is not available right now."))?;
                        api.join_call(&channel, &node.name).await?
                    }
                };
                let (etx, mut erx) = mpsc::unbounded_channel();
                let fwd = tx.clone();
                tokio::spawn(async move {
                    while let Some(e) = erx.recv().await {
                        if fwd.send(Cmd::CallEvent(number, e)).is_err() {
                            break;
                        }
                    }
                });
                let connecting = Call::connect(channel.clone(), &url, &token, shared, devices, volumes, quality, etx);
                let call = tokio::time::timeout(JOIN_TIMEOUT, connecting)
                    .await
                    .map_err(|_| anyhow::anyhow!("The voice server did not answer. Try again."))??;
                Ok((channel, call))
            }
            .await;
            match result {
                Ok((ch, call)) => {
                    let _ = tx.send(Cmd::Joined(number, ch, Ok(call)));
                }
                Err(e) => {
                    let _ = tx.send(Cmd::Joined(number, String::new(), Err(e)));
                }
            }
        });
    }

    /// The voice rate of the channel's server level, like the web app
    fn quality(&self, channel: &str) -> voice::Quality {
        let level = self.model.server_of(channel).map(|s| s.level).unwrap_or(0);
        let voice = self
            .voice_levels
            .iter()
            .find(|(l, _)| *l == level && level > 0)
            .map(|(_, b)| *b)
            .unwrap_or(64_000);
        let music = self.settings.high_quality;
        voice::Quality { bitrate: if music { voice.max(128_000) } else { voice }, music }
    }

    /// Music mode turns every voice treatment off (they damage music).
    fn apply_processing(&self) {
        let s = &self.settings;
        self.shared.set_processing(s.echo_cancellation, s.auto_gain, s.high_quality);
        self.sync_audio_flags();
    }

    fn report_state(&self) {
        let (Some(ch), true) = (self.call_channel.clone(), self.call.is_some()) else { return };
        let (api, muted, deafened) = (self.api.clone(), self.muted || self.deafened, self.deafened);
        tokio::spawn(async move {
            // right after joining, the server may not have the call yet:
            // try again for a few seconds before giving up
            for wait in [0u64, 1, 2, 4] {
                tokio::time::sleep(Duration::from_secs(wait)).await;
                match api.voice_state(&ch, muted, deafened).await {
                    Ok(()) => return,
                    Err(e) => log::debug!("voice state: {e:#}"),
                }
            }
            log::warn!("voice state: not saved");
        });
    }

    /// Put a screen in the call: `limit` what the account allows (asked
    /// for when not known), `screen` the one picked (none: the main one),
    /// `choice` the quality (see `Limit::pick`). False when no call to share in.
    fn begin_share(&mut self, limit: Option<screen::Limit>, what: Option<(screen::Kind, u64)>, choice: u8) -> bool {
        if self.share_busy || self.share.is_some() {
            return false;
        }
        let Some(call) = &self.call else { return false };
        if self.call_state != "Connected" {
            return false;
        }
        self.share_busy = true;
        let room = call.room();
        let (tx, api, number) = (self.tx.clone(), self.api.clone(), self.call_number);
        let server = self.call_channel.as_deref().and_then(|c| self.model.server_of(c)).map(|s| s.id.clone());
        tokio::spawn(async move {
            let limit = match limit {
                Some(l) => l,
                None => share_limit(&api, server.as_deref()).await,
            };
            let result = screen::start(&room, what, limit.pick(choice)).await;
            let _ = tx.send(Cmd::ShareStarted(number, result));
        });
        true
    }

    /// A message came while the window is in the background: its taskbar
    /// button flashes (the Dock icon jumps on a Mac) until it is in front;
    /// the tray icon's dot and the side button's dot show it as well
    fn ping(&self) {
        let ui = self.ui.clone();
        let _ = slint::invoke_from_event_loop(move || {
            use slint::winit_030::winit::window::UserAttentionType;
            use slint::winit_030::WinitWindowAccessor;
            if let Some(ui) = ui.upgrade() {
                ui.window().with_winit_window(|w| {
                    if !w.has_focus() {
                        w.request_user_attention(Some(UserAttentionType::Informational));
                    }
                });
            }
        });
    }

    /// Take your screen out of the call
    fn end_share(&mut self) {
        self.share_busy = false;
        self.share_pick = None;
        self.demo_sharing = false;
        let Some(share) = self.share.take() else { return };
        match &self.call {
            Some(call) => {
                let room = call.room();
                tokio::spawn(async move { share.end(&room).await });
            }
            None => drop(share),
        }
    }

    fn apply_mute(&self) {
        if let Some(call) = &self.call {
            call.set_muted(self.muted || self.deafened);
        }
        self.sync_audio_flags();
        self.report_state();
    }

    fn fetch_unknown_users(&mut self) {
        let ids = self.model.unknown_users();
        self.fetch_users(ids);
        self.fetch_chat_authors();
    }

    fn fetch_users(&mut self, ids: Vec<String>) {
        if self.demo {
            return;
        }
        for id in ids {
            if !self.fetching.insert(id.clone()) {
                continue;
            }
            let (tx, api) = (self.tx.clone(), self.api.clone());
            tokio::spawn(async move {
                if let Ok(v) = api.user(&id).await {
                    let _ = tx.send(Cmd::User(v));
                }
            });
        }
    }

    /// Listen to the keyboard and mouse anywhere only while something needs
    /// it (push to talk, a shortcut, choosing a key): otherwise no hook runs.
    fn start_keys(&mut self) {
        let keys = *self.keys.lock();
        let needed = self.settings.push_to_talk || keys.any_shortcut() || self.binding.load(Ordering::Relaxed);
        if !needed {
            zrzur_hotkey::stop();
            return;
        }
        let binding_now = self.binding.load(Ordering::Relaxed);
        // controllers are read only while a shortcut uses one (or one is chosen)
        zrzur_hotkey::gamepad(binding_now || keys.uses_pad());
        // the mouse is hooked only while a shortcut uses one of its buttons
        zrzur_hotkey::mouse(binding_now || keys.uses_mouse());
        let (tx, keys, binding) = (self.tx.clone(), self.keys.clone(), self.binding.clone());
        let shared = self.shared.clone();
        // what is held now, and what was pressed while choosing a shortcut
        let held: Arc<parking_lot::Mutex<HashSet<Input>>> = Arc::default();
        let picked: Arc<parking_lot::Mutex<Vec<Input>>> = Arc::default();
        let result = zrzur_hotkey::listen(move |input, down| {
            let mut held = held.lock();
            let fresh = if down { held.insert(input) } else { held.remove(&input) };
            if binding.load(Ordering::Relaxed) {
                // choosing: everything pressed together until the first
                // release is the shortcut (one, two or three of them)
                let mut picked = picked.lock();
                if down {
                    if !picked.contains(&input) {
                        picked.push(input);
                    }
                } else if let Some(combo) = Combo::from_inputs(&picked) {
                    picked.clear();
                    binding.store(false, Ordering::Relaxed);
                    let _ = tx.send(Cmd::Bound(combo));
                }
                return;
            }
            let keys = *keys.lock();
            // push to talk: open while all of its keys are held
            if let Some(ptt) = keys.ptt.filter(|c| c.uses(input)) {
                if shared.ptt_mode.load(Ordering::Relaxed) {
                    let open = ptt.held(&held);
                    if shared.ptt_open.swap(open, Ordering::Relaxed) != open {
                        // the audio thread reads it at once; the UI hears later
                        let _ = tx.send(Cmd::PttHeld(open));
                    }
                }
            }
            // shortcuts act once, when the last of their keys goes down
            // (held keys do not repeat)
            if down && fresh {
                for (combo, cmd) in keys.shortcuts() {
                    if combo.is_some_and(|c| c.uses(input) && c.held(&held)) {
                        let _ = tx.send(cmd());
                    }
                }
            }
        });
        self.ptt_allowed = result.is_ok() && zrzur_hotkey::allowed();
        if let Err(e) = result {
            log::warn!("push to talk: {e}");
        }
    }

    async fn handle(&mut self, cmd: Cmd) -> bool {
        match cmd {
            Cmd::Login(email, password) => {
                self.busy = true;
                self.error.clear();
                let (tx, api) = (self.tx.clone(), self.api.clone());
                tokio::spawn(async move {
                    let _ = tx.send(Cmd::LoginDone(api.login(email.trim(), &password).await));
                });
            }
            Cmd::Mfa(code, recovery) => {
                let Some(ticket) = self.mfa_ticket.clone() else { return true };
                self.busy = true;
                self.error.clear();
                let (tx, api) = (self.tx.clone(), self.api.clone());
                tokio::spawn(async move {
                    let _ = tx.send(Cmd::LoginDone(api.login_mfa(&ticket, &code, recovery).await));
                });
            }
            Cmd::LoginDone(result) => {
                self.busy = false;
                match result {
                    Ok(LoginResult::Ok(s)) => {
                        session::save(&s);
                        self.mfa_ticket = None;
                        self.start_session(s);
                    }
                    Ok(LoginResult::Mfa { ticket, methods }) => {
                        self.mfa_ticket = Some(ticket);
                        self.mfa_methods = methods;
                        self.page = "mfa";
                        let recovery_only = !self.mfa_methods.iter().any(|m| m == "Totp");
                        let ui = self.ui.clone();
                        let _ = slint::invoke_from_event_loop(move || {
                            if let Some(ui) = ui.upgrade() {
                                ui.set_use_recovery(recovery_only);
                            }
                        });
                    }
                    Err(e) => self.error = format!("{e:#}"),
                }
            }
            Cmd::ZrzurApp(installed) => {
                self.zrzur_app = installed;
                // nobody signed in and the Zrzur app is here: ask it once by
                // itself, so signing in is one click on Allow
                if installed && self.page == "login" && self.session.is_none() && !self.handoff_tried {
                    let _ = self.tx.send(Cmd::ZrzurSignIn);
                }
            }
            Cmd::ZrzurSignIn => {
                self.handoff_tried = true;
                self.error.clear();
                self.handoff_number.fetch_add(1, Ordering::SeqCst);
                self.handoff = None;
                self.busy = true;
                let (tx, api) = (self.tx.clone(), self.api.clone());
                tokio::spawn(async move {
                    let _ = tx.send(Cmd::HandoffStarted(api.handoff_start().await));
                });
            }
            Cmd::HandoffStarted(result) => {
                self.busy = false;
                match result {
                    Ok(handoff) => {
                        zrzur_app::open(&if self.zrzur_app {
                            zrzur_app::app_link(&handoff.code)
                        } else {
                            zrzur_app::web_link(&handoff.code)
                        });
                        let number = self.handoff_number.fetch_add(1, Ordering::SeqCst) + 1;
                        let current = self.handoff_number.clone();
                        let (tx, api, h) = (self.tx.clone(), self.api.clone(), handoff.clone());
                        tokio::spawn(async move {
                            let until = tokio::time::Instant::now() + Duration::from_secs(h.expires_in + 5);
                            let result = loop {
                                tokio::time::sleep(Duration::from_millis(2500)).await;
                                if current.load(Ordering::SeqCst) != number {
                                    return;
                                }
                                if tokio::time::Instant::now() > until {
                                    break Err(anyhow::anyhow!("NotFound"));
                                }
                                match api.handoff_claim(&h).await {
                                    Ok(api::Claim::Waiting) => continue,
                                    Ok(api::Claim::Done(s)) => break Ok(s),
                                    // a dropped connection: keep asking
                                    Err(e) if e.downcast_ref::<reqwest::Error>().is_some() => continue,
                                    Err(e) => break Err(e),
                                }
                            };
                            let _ = tx.send(Cmd::HandoffDone(number, result));
                        });
                        self.handoff = Some(handoff);
                    }
                    // a server without handoffs yet
                    Err(e) if e.to_string().contains("404") || e.to_string() == "NotFound" => {
                        self.error = "Continue with Zrzur isn't ready on the server yet. Sign in with email.".into()
                    }
                    Err(e) => self.error = format!("{e:#}"),
                }
            }
            Cmd::HandoffDone(number, result) => {
                if number != self.handoff_number.load(Ordering::SeqCst) {
                    return true;
                }
                self.handoff = None;
                match result {
                    Ok(s) => {
                        session::save(&s);
                        self.mfa_ticket = None;
                        self.start_session(s);
                        // back in front, after Allow in the other app
                        let ui = self.ui.clone();
                        let _ = slint::invoke_from_event_loop(move || {
                            if let Some(ui) = ui.upgrade() {
                                use slint::winit_030::WinitWindowAccessor;
                                let _ = ui.show();
                                ui.window().with_winit_window(|w| w.focus_window());
                            }
                        });
                    }
                    Err(e) => {
                        self.error = match e.to_string().as_str() {
                            "NotFound" => "The request ran out. Try again.".into(),
                            "Wrong email or password." => "This account can't sign in.".into(),
                            _ => format!("{e:#}"),
                        }
                    }
                }
            }
            Cmd::HandoffCancel => {
                self.handoff_number.fetch_add(1, Ordering::SeqCst);
                self.handoff = None;
                self.busy = false;
            }
            Cmd::HandoffInBrowser => {
                if let Some(h) = &self.handoff {
                    zrzur_app::open(&zrzur_app::web_link(&h.code));
                }
            }
            Cmd::BackToLogin => {
                self.mfa_ticket = None;
                self.page = "login";
                self.error.clear();
            }
            Cmd::SignOut => self.sign_out(true).await,
            Cmd::Config(c) => self.config = Some(c),
            Cmd::VoiceLevels(l) => self.voice_levels = l,
            Cmd::Gateway(GatewayEvent::Online) => {
                self.online = true;
                // messages may have come while the connection was down
                if self.chat.as_ref().is_some_and(|c| c.load != chat::Load::Loading) {
                    self.fetch_chat();
                }
            }
            Cmd::Gateway(GatewayEvent::Offline) => self.online = false,
            Cmd::Gateway(GatewayEvent::SignedOut) => {
                self.sign_out(false).await;
                self.error = "You were signed out. Please sign in again.".into();
            }
            Cmd::Gateway(GatewayEvent::Event(v)) => {
                if v.get("type").and_then(|t| t.as_str()) == Some("Ready") {
                    self.trim_soon();
                }
                let change = self.model.apply(&v, self.call_channel.as_deref());
                let chat_changed = self.apply_chat_event(&v);
                match change {
                    Change::None if !chat_changed => return true,
                    Change::None => {}
                    Change::Moved { node, to, token } => {
                        if self.call.is_some() {
                            if let Some(url) = self.node_url(&node) {
                                self.leave_call().await;
                                self.join(to, Some((url, token)));
                            }
                        }
                    }
                    // LiveKit tells us when we are really out (see CallEvent::Ended)
                    Change::LeftCall { .. } | Change::Refresh => {}
                }
                self.fetch_unknown_users();
            }
            Cmd::User(v) => {
                self.model.add_fetched_user(&v);
            }
            Cmd::Rejoin(ch) => {
                // still waiting to go back in (not left or moved meanwhile)
                if self.call.is_none() && self.call_channel.as_deref() == Some(ch.as_str()) {
                    // not when the room was closed to you meanwhile (that is
                    // often why the call ended)
                    if let Some(why) = self.refusal(&ch) {
                        self.leave_call().await;
                        self.show_error(&why);
                    } else {
                        self.join(ch, None);
                    }
                }
            }
            Cmd::Join(ch) => {
                if self.call_channel.as_deref() == Some(ch.as_str()) {
                    return true;
                }
                // say why at once, and keep you where you are
                if let Some(why) = self.refusal(&ch) {
                    self.show_error(&why);
                    self.render();
                    return true;
                }
                self.leave_call().await;
                self.join(ch, None);
            }
            // a join from before a leave or another join: not wanted any more
            Cmd::Joined(number, _, result) if number != self.call_number => {
                if let Ok(call) = result {
                    close_call(call);
                }
            }
            Cmd::Joined(_, ch, result) => match result {
                Ok(call) => {
                    if self.call_channel.is_none() {
                        // left while connecting
                        close_call(call);
                    } else {
                        self.call_channel = Some(ch);
                        self.call = Some(call);
                        self.call_state = "Connected".into();
                        self.rejoins = 0;
                        self.apply_mute();
                        self.sync_ticker();
                    }
                }
                Err(e) => {
                    // going back in after a drop: the network is often still
                    // down for a while (Wi-Fi, waking up): keep trying, with
                    // longer waits, before giving up
                    if self.rejoins > 0 && self.rejoins < MAX_REJOINS {
                        if let Some(ch) = self.call_channel.clone() {
                            self.rejoins += 1;
                            log::warn!("joining again failed ({e:#}); try {}", self.rejoins);
                            self.call_state = "Reconnecting…".into();
                            self.schedule_rejoin(ch);
                            self.render();
                            return true;
                        }
                    }
                    self.call_channel = None;
                    self.call_state.clear();
                    self.rejoins = 0;
                    // no call: the 20 Hz tick stops
                    self.sync_ticker();
                    self.show_error(format!("Could not join: {e:#}"));
                }
            },
            Cmd::Leave => self.leave_call().await,
            // from a call already left
            Cmd::CallEvent(number, _) if number != self.call_number => {}
            Cmd::CallEvent(_, e) => match e {
                CallEvent::Speakers(ids) => self.speakers = ids.into_iter().collect(),
                CallEvent::Sharing(ids) => self.sharing = ids.into_iter().collect(),
                CallEvent::Reconnecting => self.call_state = "Reconnecting…".into(),
                CallEvent::Reconnected => self.call_state = "Connected".into(),
                CallEvent::Rights { speak, hear } => {
                    if self.call.is_some() || self.call_channel.is_some() {
                        if !speak && self.can_speak {
                            self.show_error("You can only listen in this room.");
                        } else if speak && !self.can_speak {
                            self.show_error("You can speak now.");
                        }
                    }
                    self.can_speak = speak;
                    self.can_hear = hear;
                    self.sync_audio_flags();
                }
                CallEvent::Ended(reason) => {
                    let on_purpose = self.leaving_on_purpose;
                    self.end_share();
                    let channel = self.call_channel.clone();
                    if let Some(call) = self.call.take() {
                        close_call(call);
                    }
                    self.call_channel = None;
                    self.call_state.clear();
                    self.speakers.clear();
                    self.voices.clear();
                    self.sharing.clear();
                    // no call (even while trying again): the 20 Hz tick stops
                    self.sync_ticker();
                    // the network dropped (not: another device, removed,
                    // room gone): go back in by ourselves, a few times
                    let final_reason = ["Duplicate", "ParticipantRemoved", "RoomDeleted", "ClientInitiated"]
                        .iter()
                        .any(|r| reason.contains(r));
                    if !on_purpose && !final_reason && self.rejoins < MAX_REJOINS {
                        if let Some(ch) = channel {
                            self.rejoins += 1;
                            log::warn!("call ended ({reason}); joining again, try {}", self.rejoins);
                            self.call_channel = Some(ch.clone());
                            self.call_state = "Reconnecting…".into();
                            self.schedule_rejoin(ch);
                            self.render();
                            return true;
                        }
                    }
                    if !on_purpose {
                        self.show_error(if reason.contains("Duplicate") {
                            "You joined this call on another device.".to_string()
                        } else {
                            "You left the call (connection ended).".to_string()
                        });
                    }
                }
            },
            Cmd::ToggleMute if self.call_channel.is_some() && !self.can_speak => {
                self.show_error("You can't speak in this room. Its permissions or a moderator decide that.");
            }
            Cmd::ToggleMute => {
                if self.deafened {
                    self.deafened = false;
                    self.muted = false;
                } else {
                    self.muted = !self.muted;
                }
                self.apply_mute();
            }
            Cmd::ToggleDeafen => {
                self.deafened = !self.deafened;
                self.apply_mute();
            }
            Cmd::ToggleServer(id) => {
                if let Some(i) = self.settings.collapsed.iter().position(|x| *x == id) {
                    self.settings.collapsed.remove(i);
                } else {
                    self.settings.collapsed.push(id);
                }
                self.save_settings();
            }
            Cmd::Level(name, v) => {
                let v = if (v - 1.0).abs() < 0.03 { 1.0 } else { v.clamp(0.0, 2.0) };
                match name.as_str() {
                    "mic-volume" => self.settings.mic_volume = v,
                    "speaker-volume" => self.settings.speaker_volume = v,
                    _ => {}
                }
                self.sync_audio_flags();
                self.save_settings();
            }
            Cmd::Silence(id, on) => {
                if on {
                    self.settings.silenced.insert(id.clone());
                } else {
                    self.settings.silenced.remove(&id);
                }
                self.shared.set_gain(&id, self.settings.gain(&id));
                self.save_settings();
            }
            Cmd::Volume(id, v) => {
                // moving the slider of someone you muted brings them back
                self.settings.silenced.remove(&id);
                self.shared.set_gain(&id, v);
                if (v - 1.0).abs() < 0.001 {
                    self.settings.volumes.remove(&id);
                } else {
                    self.settings.volumes.insert(id, v);
                }
                self.save_settings();
            }
            Cmd::OpenSettings => {
                self.page = "settings";
                self.inputs = audio::input_names();
                self.outputs = audio::output_names();
                if self.settings.push_to_talk {
                    self.start_keys();
                }
                self.sync_ticker();
                self.sync_mic_test();
            }
            Cmd::CloseSettings => {
                self.page = "main";
                // the voice test ends with the settings
                self.hearing_myself = false;
                self.shared.set_loopback(false);
                self.binding.store(false, Ordering::Relaxed);
                self.sync_ticker();
                self.sync_mic_test();
            }
            Cmd::WindowSize(w, h) => {
                // a minimised or hidden window reports nothing useful
                let (lo, hi) = (settings::WINDOW_MIN, settings::WINDOW_MAX);
                let fits = (lo.0..=hi.0).contains(&w) && (lo.1..=hi.1).contains(&h);
                let moved = (w - self.settings.window_width).abs() >= 1.0 || (h - self.settings.window_height).abs() >= 1.0;
                if fits && moved {
                    self.settings.window_width = w;
                    self.settings.window_height = h;
                    // written once the dragging stops (save_settings waits)
                    self.save_settings();
                }
            }
            Cmd::PickInput(i) => {
                self.settings.input = if i == 0 { String::new() } else { self.inputs.get(i - 1).cloned().unwrap_or_default() };
                self.save_settings();
                self.reopen_devices();
            }
            Cmd::PickOutput(i) => {
                self.settings.output = if i == 0 { String::new() } else { self.outputs.get(i - 1).cloned().unwrap_or_default() };
                self.save_settings();
                self.reopen_devices();
            }
            Cmd::Option(name, on) => {
                match name.as_str() {
                    "echo" => self.settings.echo_cancellation = on,
                    "agc" => self.settings.auto_gain = on,
                    "high-quality" => self.settings.high_quality = on,
                    "start-minimised" => self.settings.start_minimised = on,
                    "open-at-login" => match autostart::set(on) {
                        Ok(()) => self.settings.open_at_login = on,
                        Err(e) => {
                            log::warn!("login item: {e:#}");
                            self.show_error("Could not change opening with the computer.");
                        }
                    },
                    "overlay" => self.settings.overlay = on,
                    "overlay-always" => self.settings.overlay_always = on,
                    "overlay-speaking-only" => self.settings.overlay_speaking_only = on,
                    "dock" => self.settings.dock = on,
                    "dock-autotuck" => self.settings.dock_autotuck = on,
                    "notify-messages" => self.settings.notify_messages = on,
                    "share-ask" => self.settings.share_ask = on,
                    "hide-from-capture" => {
                        self.settings.hide_from_capture = on;
                        privacy::HIDE.store(on, Ordering::Relaxed);
                    }
                    "ptt" => {
                        self.settings.push_to_talk = on;
                        self.ptt_held = false;
                        self.start_keys();
                    }
                    _ => {}
                }
                self.save_settings();
                self.sync_audio_flags();
                if matches!(name.as_str(), "echo" | "agc" | "high-quality") {
                    self.apply_processing();
                }
                // the bitrate is set when publishing: rejoin to change it
                if name == "high-quality" {
                    self.restart_audio();
                }
            }
            Cmd::Isolation(level) => {
                self.settings.isolation = level.clamp(0, 3) as u8;
                self.save_settings();
                self.apply_processing();
            }
            Cmd::OpenLink(path) => open_link(&path),
            Cmd::Trim => self.trim_soon(),
            Cmd::HearMyself(on) => {
                self.hearing_myself = on;
                self.shared.set_loopback(on);
            }
            Cmd::TestSound => self.shared.play_test_sound(),
            Cmd::Bind(action) => {
                // pressing the same button again stops choosing
                let again = self.binding.load(Ordering::Relaxed) && self.binding_for == action;
                self.binding.store(!again, Ordering::Relaxed);
                self.binding_for = if again { String::new() } else { action };
                self.start_keys();
                if !self.ptt_allowed {
                    self.binding.store(false, Ordering::Relaxed);
                    self.binding_for.clear();
                }
            }
            Cmd::Bound(combo) => {
                let action = std::mem::take(&mut self.binding_for);
                if let Some(slot) = self.settings.key_for(&action) {
                    // Escape clears the key instead
                    *slot = if combo == Combo::one(CANCEL_KEY) { String::new() } else { combo.to_code() };
                    // one key, one action: taken from any other action
                    let code = slot.clone();
                    if !code.is_empty() {
                        for other in ["ptt", "mute", "deafen", "overlay", "chat", "share"] {
                            if other != action {
                                if let Some(o) = self.settings.key_for(other) {
                                    if *o == code {
                                        o.clear();
                                    }
                                }
                            }
                        }
                    }
                    *self.keys.lock() = Keys::from_settings(&self.settings);
                    self.save_settings();
                }
                self.start_keys();
            }
            Cmd::ToggleShare => {
                if self.demo {
                    // no call server: shown as it would be
                    self.demo_sharing = self.call_channel.is_some() && !self.demo_sharing;
                    return true;
                }
                if self.share.is_some() {
                    self.end_share();
                    return true;
                }
                // the key shares the screen picked last, without asking (a
                // game in front keeps its place)
                let (id, choice) = (self.settings.share_screen, self.settings.share_quality);
                let kind = if self.settings.share_kind == 1 { screen::Kind::Window } else { screen::Kind::Screen };
                if !self.begin_share(None, (id != 0).then_some((kind, id)), choice) {
                    return false;
                }
            }
            Cmd::ShareAsk => {
                if self.demo {
                    // no call server: the window with this computer's
                    // screens, at Plus limits
                    if self.demo_sharing || self.call_channel.is_none() {
                        self.demo_sharing = false;
                        return true;
                    }
                    if self.share_busy || self.share_pick.is_some() {
                        return false;
                    }
                    self.share_busy = true;
                    let (tx, number) = (self.tx.clone(), self.call_number);
                    tokio::spawn(async move {
                        let (screens, apps) = tokio::task::spawn_blocking(|| (screen::list_screens(), screen::list_windows()))
                            .await
                            .unwrap_or_default();
                        let plus = screen::Limit { width: 1920, height: 1080, fps: 60 };
                        let _ = tx.send(Cmd::ShareChoices(number, plus, screens, apps));
                    });
                    return true;
                }
                if self.share.is_some() {
                    self.end_share();
                    return true;
                }
                if self.share_busy || self.share_pick.is_some() || self.call.is_none() || self.call_state != "Connected" {
                    return false;
                }
                self.share_busy = true;
                let (tx, api, number) = (self.tx.clone(), self.api.clone(), self.call_number);
                let server = self.call_channel.as_deref().and_then(|c| self.model.server_of(c)).map(|s| s.id.clone());
                tokio::spawn(async move {
                    let limit = share_limit(&api, server.as_deref()).await;
                    let (screens, apps) = tokio::task::spawn_blocking(|| (screen::list_screens(), screen::list_windows()))
                        .await
                        .unwrap_or_default();
                    let _ = tx.send(Cmd::ShareChoices(number, limit, screens, apps));
                });
            }
            Cmd::ShareChoices(number, limit, screens, apps) => {
                self.share_busy = false;
                if number != self.call_number || (self.call.is_none() && !self.demo) || self.call_state != "Connected" {
                    return true;
                }
                if screens.is_empty() && apps.is_empty() {
                    // a Mac: the system's own window asks which screen or app
                    let choice = self.settings.share_quality;
                    self.begin_share(Some(limit), None, choice);
                    return true;
                }
                let qualities = share_qualities(limit);
                let quality = qualities
                    .iter()
                    .position(|(c, _, _)| limit.pick(*c) == limit.pick(self.settings.share_quality))
                    .unwrap_or(0);
                // where it was left: the app picked last when it is still open
                let last_app = (self.settings.share_kind == 1)
                    .then(|| apps.iter().position(|s| s.id == self.settings.share_screen))
                    .flatten();
                // (the demo `share-apps`: on the apps, to look at them)
                let demo_apps = self.demo && std::env::var("ZRZUR_DEMO").is_ok_and(|k| k == "share-apps");
                let tab = if last_app.is_some() || screens.is_empty() || demo_apps { 1 } else { 0 };
                let picked = screens.iter().position(|s| s.id == self.settings.share_screen).unwrap_or(0);
                let app_picked = last_app.unwrap_or(0);
                let offered: Vec<(&'static str, String, &'static str)> =
                    qualities.iter().map(|(c, name, label)| (*name, label.clone(), share_hint(*c))).collect();
                type Card = (String, String, bool, Option<(u32, u32, Vec<u8>)>);
                let cards_of = |list: &[screen::Screen]| -> Vec<Card> {
                    list.iter()
                        .enumerate()
                        .map(|(i, s)| {
                            let size = if s.width > 0 { format!("{} \u{d7} {}", s.width, s.height) } else { String::new() };
                            (s.name.clone(), size, i == 0 && s.kind == screen::Kind::Screen, s.thumb.clone())
                        })
                        .collect()
                };
                let (cards, app_cards) = (cards_of(&screens), cards_of(&apps));
                // (the demo `share-quality`: on the quality step, to look at it)
                let step = i32::from(self.demo && std::env::var("ZRZUR_DEMO").is_ok_and(|k| k == "share-quality"));
                let ui = self.ui.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(ui) = ui.upgrade() else { return };
                    let model = |cards: Vec<Card>| -> ModelRc<ShareScreen> {
                        let cards: Vec<ShareScreen> = cards
                            .into_iter()
                            .map(|(name, size, main, thumb)| {
                                let picture = thumb
                                    .map(|(w, h, rgba)| {
                                        slint::Image::from_rgba8(slint::SharedPixelBuffer::clone_from_slice(&rgba, w, h))
                                    })
                                    .unwrap_or_default();
                                ShareScreen { name: name.into(), size: size.into(), main, picture }
                            })
                            .collect();
                        std::rc::Rc::new(VecModel::from(cards)).into()
                    };
                    ui.set_share_screens(model(cards));
                    ui.set_share_apps(model(app_cards));
                    ui.set_share_tab(tab);
                    ui.set_share_step(step);
                    ui.set_share_app_picked(app_picked as i32);
                    let offered: Vec<ShareQuality> = offered
                        .into_iter()
                        .map(|(name, label, hint)| ShareQuality { name: name.into(), label: label.into(), hint: hint.into() })
                        .collect();
                    ui.set_share_qualities(std::rc::Rc::new(VecModel::from(offered)).into());
                    ui.set_share_screen_picked(picked as i32);
                    ui.set_share_option_picked(quality as i32);
                });
                self.share_pick = Some(SharePick {
                    number,
                    limit,
                    screens: screens.iter().map(|s| s.id).collect(),
                    apps: apps.iter().map(|s| s.id).collect(),
                    qualities: qualities.iter().map(|(c, _, _)| *c).collect(),
                });
            }
            Cmd::ShareGo(tab, place, quality) => {
                let Some(pick) = self.share_pick.take() else { return true };
                if pick.number != self.call_number {
                    return true;
                }
                let (kind, list) =
                    if tab == 1 { (screen::Kind::Window, &pick.apps) } else { (screen::Kind::Screen, &pick.screens) };
                // an app: exactly the one picked; a screen: the main one if unsure
                let id = match kind {
                    screen::Kind::Window => list.get(place.max(0) as usize).copied(),
                    screen::Kind::Screen => list.get(place.max(0) as usize).or(list.first()).copied(),
                };
                let Some(id) = id else { return true };
                let choice = pick.qualities.get(quality.max(0) as usize).copied().unwrap_or(0);
                if self.demo {
                    self.demo_sharing = true;
                    return true;
                }
                self.settings.share_screen = id;
                self.settings.share_kind = if kind == screen::Kind::Window { 1 } else { 0 };
                self.settings.share_quality = choice;
                self.save_settings();
                self.begin_share(Some(pick.limit), Some((kind, id)), choice);
            }
            Cmd::ShareCancel => {
                self.share_pick = None;
            }
            Cmd::Focus(on) => {
                if self.focused == on {
                    return true;
                }
                self.focused = on;
                // back in front on the chat: what came meanwhile is read
                if on && self.chat_page.open {
                    if let Some(c) = &mut self.chat {
                        c.seen();
                    }
                }
            }
            Cmd::ShareStarted(number, result) => {
                self.share_busy = false;
                match result {
                    // a call left meanwhile: the share goes with it
                    Ok(share) if number != self.call_number || self.call.is_none() => drop(share),
                    Ok(share) => {
                        log::info!("sharing the screen at {}", share.limit.label());
                        self.share = Some(share);
                    }
                    Err(e) => self.show_error(format!("{e:#}")),
                }
            }
            Cmd::ToggleOverlay => {
                if self.call_channel.is_some() && self.settings.overlay {
                    // in a call: open it over the game, or close it
                    let _ = slint::invoke_from_event_loop(overlay::toggle);
                    return false;
                }
                self.settings.overlay = !self.settings.overlay;
                self.save_settings();
            }
            Cmd::OverlayOption(name, on) => {
                if !overlay::apply_option(&mut self.settings, &name, on) {
                    return false;
                }
                self.save_settings();
            }
            Cmd::OverlayPlace(name, x, y, w, h) => {
                let Some(widget) = overlay::Widget::parse(&name) else { return false };
                overlay::apply_place(&mut self.settings, widget, x, y, w, h);
                self.save_settings();
            }
            Cmd::OverlayPick(what, i) => {
                let i = i.clamp(0, 3) as u8;
                match what.as_str() {
                    "corner" => {
                        // a corner picked: the voice list goes there
                        self.settings.overlay_corner = i;
                        self.settings.overlay_voice_at = None;
                        self.settings.overlay_notes_at = None;
                    }
                    "size" => self.settings.overlay_size = i.min(2),
                    "dock-side" => self.settings.dock_side = i.min(2),
                    "share-quality" => self.settings.share_quality = i.min(2),
                    _ => {}
                }
                self.save_settings();
            }
            Cmd::OverlayOpacity(v) => {
                self.settings.overlay_opacity = v.clamp(0.3, 1.0);
                self.save_settings();
            }
            Cmd::PttHeld(down) => {
                self.ptt_held = down;
                self.sync_audio_flags();
            }
            Cmd::Tick => {
                // the app being shared was closed: the share ends, and says so
                if self.share.as_ref().is_some_and(|s| s.gone()) {
                    self.end_share();
                    self.show_error("The app you shared was closed, so sharing stopped.");
                }
                // a microphone or speakers that stopped working (or could
                // not be opened): say so once, instead of a silent call
                let trouble = self.shared.device_trouble();
                if trouble != self.device_trouble {
                    let new = trouble & !self.device_trouble;
                    self.device_trouble = trouble;
                    if new & audio::MIC_DOWN != 0 {
                        self.show_error("Your microphone isn't working. Check that it is plugged in, or pick another in Settings.");
                    } else if new & audio::SPEAKERS_DOWN != 0 {
                        self.show_error("Your speakers or headset aren't working. Check that they are plugged in, or pick others in Settings.");
                    }
                    self.render();
                    return true;
                }
                // redraw only when the local speaking ring changes (or the
                // settings mic meter is showing)
                // sound that ran out while playing (a person muting also
                // ends theirs once): the log tells network or device
                // trouble apart from the cleaning
                for (id, times, delay) in self.shared.take_gaps() {
                    let who = if id.starts_with('\0') { "the sound test" } else { id.as_str() };
                    log::info!("sound ran out for {who} ({times}x); playout delay now {delay} ms");
                }
                let now = self.shared.speaking.load(Ordering::Relaxed);
                if self.page == "settings" {
                    log::trace!("mic level {:.4} (test open: {})", self.shared.level(), self.mic_test.is_some());
                }
                let voices: HashMap<String, bool> =
                    if self.call.is_some() { self.shared.call_voices().into_iter().collect() } else { HashMap::new() };
                let ages_old = self.chat_minute_passed() | self.typing_expired();
                if now == self.last_local_speaking && voices == self.voices && self.page != "settings" && !ages_old {
                    return true;
                }
                self.last_local_speaking = now;
                self.voices = voices;
            }
            Cmd::Chat(c) => {
                if !self.handle_chat(c) {
                    return true;
                }
            }
            Cmd::ChatKey => {
                let docked = self.settings.dock;
                let ui = self.ui.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    use slint::winit_030::WinitWindowAccessor;
                    if docked {
                        dock::with(|d| if d.is_out() { d.tuck() } else { d.slide_out() });
                    } else if let Some(ui) = ui.upgrade() {
                        let focused = ui.window().is_visible()
                            && ui.window().with_winit_window(|w| w.has_focus()).unwrap_or(false);
                        if focused {
                            let _ = ui.hide();
                        } else {
                            let _ = ui.show();
                            ui.set_chat_focus_tick(ui.get_chat_focus_tick() + 1);
                            dock::take_focus(&ui);
                        }
                    }
                });
                if !docked {
                    self.handle_chat(ChatCmd::Enter);
                }
            }
            Cmd::DockOut => {
                self.handle_chat(ChatCmd::Enter);
            }
            Cmd::DockPlace(place) => {
                self.settings.dock_place = place.clamp(0.0, 1.0);
                self.save_settings();
            }
            Cmd::FocusServer(id) => {
                // into a server (its channels), or back to the list of them ("")
                self.settings.only_server = id;
                self.save_settings();
            }
            Cmd::ClearError(id) => {
                if id == self.error_id && self.page != "login" && self.page != "mfa" {
                    self.error.clear();
                }
            }
            Cmd::SaveSettings => {
                self.save_pending = false;
                let settings = self.settings.clone();
                let _ = tokio::task::spawn_blocking(move || settings.save()).await;
                return true;
            }
            Cmd::Quit => {
                // others see you leave now, not when the server gives up on
                // you; a dead network holds quitting up 3 s at most
                if let Some(mut call) = self.call.take() {
                    call.stop_audio();
                    if tokio::time::timeout(QUIT_LEAVE_TIMEOUT, call.leave()).await.is_err() {
                        log::warn!("leaving the call took too long; quitting anyway");
                    }
                }
                self.leave_call().await;
                if self.save_pending {
                    self.settings.save();
                }
                return false;
            }
        }
        self.sync_chat();
        self.render();
        true
    }

    /// Go back into `ch` after a wait that grows with each try (1, 2, 4, 8,
    /// then 15 s: about a minute in all)
    fn schedule_rejoin(&self, ch: String) {
        let tx = self.tx.clone();
        let wait = Duration::from_secs((1u64 << (self.rejoins.saturating_sub(1)).min(4)).min(15));
        tokio::spawn(async move {
            tokio::time::sleep(wait).await;
            let _ = tx.send(Cmd::Rejoin(ch));
        });
    }

    /// Write the settings soon, once, after a run of changes
    fn save_settings(&mut self) {
        // the demo never writes over the person's real settings
        if self.save_pending || self.demo {
            return;
        }
        self.save_pending = true;
        let tx = self.tx.clone();
        tokio::spawn(async move {
            tokio::time::sleep(SAVE_DELAY).await;
            let _ = tx.send(Cmd::SaveSettings);
        });
    }

    /// Open the chosen microphone and speakers: in a call only the devices
    /// change (nobody sees you leave), in Settings the test opens again.
    fn reopen_devices(&mut self) {
        let devices = Devices { input: self.settings.input.clone(), output: self.settings.output.clone() };
        match self.call.as_mut() {
            Some(call) => call.set_devices(devices),
            None => self.sync_mic_test(),
        }
    }

    fn restart_audio(&mut self) {
        // simplest correct way: rejoin the same channel with the new devices
        if let Some(ch) = self.call_channel.clone() {
            if self.call.is_some() {
                let tx = self.tx.clone();
                let _ = tx.send(Cmd::Leave);
                let _ = tx.send(Cmd::Join(ch));
            }
        }
    }
}

/// Replace a model's rows in place, so rows that did not change keep their
/// items (and their open/closed state).
fn sync_model<T: Clone + PartialEq + 'static>(model: &ModelRc<T>, rows: Vec<T>) {
    if let Some(vec) = model.as_any().downcast_ref::<VecModel<T>>() {
        if vec.row_count() == rows.len() {
            for (i, r) in rows.into_iter().enumerate() {
                if vec.row_data(i).as_ref() != Some(&r) {
                    vec.set_row_data(i, r);
                }
            }
        } else {
            vec.set_vec(rows);
        }
    }
}

/// The share window, while open: what its places stand for
struct SharePick {
    /// The call it was opened in
    number: u64,
    /// What the account (Plus) and the server's level allow
    limit: screen::Limit,
    /// The screens' ids, in the window's order
    screens: Vec<u64>,
    /// The apps' windows' ids, in the window's order
    apps: Vec<u64>,
    /// The qualities offered (see `Limit::pick`), in the window's order
    qualities: Vec<u8>,
}

/// What your account (Plus) and the server's level let you share
async fn share_limit(api: &Api, server: Option<&str>) -> screen::Limit {
    match api.entitlements(server).await {
        Ok(v) => screen::Limit::from_entitlements(&v),
        Err(e) => {
            log::info!("screen share limits: {e:#}");
            screen::Limit::BASIC
        }
    }
}

/// The qualities to offer: (the choice, its name, what it really is on
/// this account, "1080p 60"); one the same as a better one is left out
fn share_qualities(limit: screen::Limit) -> Vec<(u8, &'static str, String)> {
    let mut out: Vec<(u8, &'static str, String)> = Vec::new();
    for (choice, name) in [(0u8, "Best"), (1, "Smooth"), (2, "Light")] {
        let l = limit.pick(choice);
        if out.iter().any(|(c, _, _)| limit.pick(*c) == l) {
            continue;
        }
        out.push((choice, name, l.label()));
    }
    out
}

/// A line under the quality picked
fn share_hint(choice: u8) -> &'static str {
    match choice {
        0 => "Sharpest picture",
        1 => "For fast games",
        _ => "Easy on your PC",
    }
}

fn apply(ui: &AppWindow, v: View) {
    if ui.get_page() != v.page {
        ui.set_page(v.page.into());
    }
    ui.set_busy(v.busy);
    ui.set_error(v.error.into());
    ui.set_online(v.online);
    ui.set_me_initial(initial(&v.me_name));
    ui.set_me_color(v.me_color);
    ui.set_me_pic(v.me_pic);
    ui.set_me_speaking(v.me_speaking);
    ui.set_me_name(v.me_name.into());
    ui.set_mfa_hint(v.mfa_hint.into());
    ui.set_zrzur_app(v.zrzur_app);
    ui.set_waiting_zrzur(v.waiting_zrzur);
    if let Some(r) = v.use_recovery {
        ui.set_use_recovery(r);
    }
    overlay::OVERLAY.with(|o| {
        if let Some(o) = o.borrow_mut().as_mut() {
            o.update(&overlay::Feed {
                people: &v.people,
                settings: &v.settings,
                in_call: v.in_call,
                muted: v.muted,
                deafened: v.deafened,
                sharing: v.sharing_me,
                call_name: &v.call_name,
                chat: &v.chat,
                key_label: &v.overlay_label,
            });
        }
    });
    ui.set_in_call(v.in_call);
    ui.set_call_name(v.call_name.into());
    ui.set_call_place(v.call_place.into());
    ui.set_call_state(v.call_state.into());
    sync_model(&ui.get_people(), v.people);
    sync_model(&ui.get_rows(), v.rows);
    ui.set_server_head(v.server);
    ui.set_sharing_me(v.sharing_me);
    ui.set_share_busy(v.share_busy);
    if ui.get_share_picker_open() != v.share_picker {
        ui.set_share_picker_open(v.share_picker);
        if !v.share_picker {
            // its pictures of the screens go with it
            ui.set_share_screens(slint::ModelRc::default());
        }
    }
    ui.set_share_label(v.share_label.into());
    ui.set_muted(v.muted);
    ui.set_deafened(v.deafened);
    ui.set_ptt(v.ptt);
    ui.set_ptt_label(v.ptt_label.into());
    ui.set_mute_label(v.mute_label.into());
    ui.set_deafen_label(v.deafen_label.into());
    ui.set_overlay_label(v.overlay_label.into());
    ui.set_chat_label(v.chat_label.into());
    ui.set_dock_on(v.dock.on);
    ui.set_dock_autotuck(v.settings.dock_autotuck);
    ui.set_hide_from_capture(v.settings.hide_from_capture);
    ui.set_notify_messages(v.settings.notify_messages);
    ui.set_share_ask(v.settings.share_ask);
    ui.set_share_quality(v.settings.share_quality as i32);
    ui.set_share_key_label(Combo::from_code(&v.settings.share_key).map(|c| c.label()).unwrap_or_default().into());
    ui.set_dock_side(v.dock.side as i32);
    dock::with(|d| d.update(v.dock));
    ui.set_binding_for(v.binding_for.into());
    ui.set_ptt_held(v.ptt_held);
    ui.set_can_speak(v.can_speak);
    ui.set_can_hear(v.can_hear);
    if v.page == "settings" {
        sync_model(&ui.get_inputs(), v.inputs);
        sync_model(&ui.get_outputs(), v.outputs);
        ui.set_input_index(v.input_index);
        ui.set_output_index(v.output_index);
        ui.set_mic_level(v.mic_level);
        ui.set_voice_passing(v.voice_passing);
    }
    {
        ui.set_hearing_myself(v.hearing_myself);
    }
    ui.set_echo(v.settings.echo_cancellation);
    ui.set_isolation(v.settings.isolation as i32);
    ui.set_agc(v.settings.auto_gain);
    ui.set_high_quality(v.settings.high_quality);
    ui.set_ptt_mode(v.settings.push_to_talk);
    ui.set_start_minimised(v.settings.start_minimised);
    ui.set_overlay_on(v.settings.overlay);
    ui.set_overlay_always(v.settings.overlay_always);
    ui.set_overlay_speaking_only(v.settings.overlay_speaking_only);
    ui.set_overlay_corner(v.settings.overlay_corner as i32);
    ui.set_overlay_size(v.settings.overlay_size as i32);
    ui.set_overlay_opacity(v.settings.overlay_opacity);
    ui.set_open_at_login(v.settings.open_at_login);
    ui.set_mic_volume(v.settings.mic_volume);
    ui.set_speaker_volume(v.settings.speaker_volume);
    ui.set_binding(v.binding);
    ui.set_ptt_allowed(v.ptt_allowed);
    chat_page::apply(ui, v.chat);
    TRAY.with(|t| {
        if let Some(t) = t.borrow().as_ref() {
            t.update(v.in_call, v.muted || v.deafened, v.deafened);
            t.set_unread(if v.settings.notify_messages { v.dock.unread.max(0) as u32 } else { 0 });
        }
    });
}

thread_local! {
    static TRAY: std::cell::RefCell<Option<tray::Tray>> = const { std::cell::RefCell::new(None) };
}

fn main() -> anyhow::Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn,zrzur_voice=info")).init();
    // already running (Windows): that copy shows its window, this one ends
    if !reopen::first_copy() {
        log::info!("already running: showing that window");
        return Ok(());
    }
    // two TLS backends get linked in by the libraries; use one
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();

    // The software renderer: no GPU context, the least memory for a small
    // window (the OpenGL one costs 60-200 MB more). ZRZUR_RENDERER=femtovg
    // switches to OpenGL, for testing.
    let renderer = std::env::var("ZRZUR_RENDERER").unwrap_or_else(|_| "software".into());
    select_backend(renderer)?;
    main_after_backend()
}

fn select_backend(renderer: String) -> Result<(), slint::PlatformError> {
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name(renderer)
        .with_winit_window_attributes_hook(move |attrs| {
            use slint::winit_030::winit::window::Theme;
            // dark window frame everywhere, like the rest of the app
            let attrs = dock::attributes(overlay::attributes(attrs.with_theme(Some(Theme::Dark))));
            // macOS: no light title bar; the window's buttons sit on our own
            // dark top strip, next to the logo
            #[cfg(target_os = "macos")]
            let attrs = {
                use slint::winit_030::winit::platform::macos::WindowAttributesExtMacOS;
                attrs
                    .with_titlebar_transparent(true)
                    .with_title_hidden(true)
                    .with_fullsize_content_view(true)
                    // ZRZUR_WINDOWS_LOOK=1: see the Windows title bar on a Mac
                    .with_titlebar_buttons_hidden(windows_look())
            };
            // Windows: no light system frame; our dark top strip carries
            // minimize and close on the right, with Windows 11 round corners
            // (not the overlay: it gets no frame, corners or shadow at all,
            // or Windows draws a glass box around it)
            #[cfg(target_os = "windows")]
            let attrs = if overlay::making() || dock::making() {
                use slint::winit_030::winit::platform::windows::{CornerPreference, WindowAttributesExtWindows};
                attrs
                    .with_decorations(false)
                    .with_undecorated_shadow(false)
                    .with_corner_preference(CornerPreference::DoNotRound)
            } else {
                use slint::winit_030::winit::platform::windows::{CornerPreference, WindowAttributesExtWindows};
                use slint::winit_030::winit::platform::windows::IconExtWindows;
                use slint::winit_030::winit::window::Icon;
                let attrs = attrs
                    .with_decorations(false)
                    .with_undecorated_shadow(true)
                    .with_corner_preference(CornerPreference::Round);
                // the taskbar shows the big icon, which Slint does not set:
                // the one build.rs puts in the program (resource 1)
                match Icon::from_resource(1, None) {
                    Ok(icon) => attrs.with_taskbar_icon(Some(icon)),
                    Err(e) => {
                        log::warn!("taskbar icon: {e}");
                        attrs
                    }
                }
            };
            attrs
        })
        .select()
}

fn main_after_backend() -> anyhow::Result<()> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("zrzur-voice")
        .enable_all()
        .build()?;

    let ui = AppWindow::new()?;
    // every part of the app talks to the controller through this
    let (tx, mut rx) = mpsc::unbounded_channel::<Cmd>();
    ui.set_version(env!("CARGO_PKG_VERSION").into());
    ui.set_people(ModelRc::new(VecModel::<Person>::default()));
    ui.set_rows(ModelRc::new(VecModel::<Row>::default()));
    ui.set_inputs(ModelRc::new(VecModel::<SharedString>::default()));
    ui.set_outputs(ModelRc::new(VecModel::<SharedString>::default()));
    ui.set_chat_lines(ModelRc::new(VecModel::<ChatLine>::default()));
    ui.set_chat_quick(ModelRc::new(VecModel::<ChatReact>::default()));
    chat_page::SCALE.store(ui.window().scale_factor().to_bits(), Ordering::Relaxed);
    PICTURES.with(|list| ui.global::<Pictures>().set_list(ModelRc::from(list.clone())));
    // the overlay over games (hidden until a call and a full-screen game)
    let over = PICTURES.with(|list| overlay::Overlay::new(ModelRc::from(list.clone()), tx.clone()));
    overlay::OVERLAY.with(|o| *o.borrow_mut() = over);
    // the side button (made now, shown only when turned on)
    {
        let (t, out) = (tx.clone(), tx.clone());
        let side = dock::Dock::new(&ui, move |place| drop(t.send(Cmd::DockPlace(place))), move || drop(out.send(Cmd::DockOut)));
        dock::DOCK.with(|d| *d.borrow_mut() = side);
    }
    ui.on_tuck(|| dock::with(|d| d.tuck()));
    ui.set_mac(cfg!(target_os = "macos") && !windows_look());
    ui.set_frameless(cfg!(target_os = "windows"));
    {
        let weak = ui.as_weak();
        let w = weak.clone();
        ui.on_minimize_window(move || {
            if let Some(ui) = w.upgrade() {
                ui.window().set_minimized(true);
            }
        });
        let w = weak.clone();
        let quit = tx.clone();
        ui.on_close_window(move || {
            // the side button is on: into the screen's edge
            if dock::enabled() {
                dock::with(|d| d.tuck());
                return;
            }
            // to the tray, as closing does everywhere, and free what
            // drawing the window used
            if TRAY.with(|t| t.borrow().is_none()) {
                // no tray (Linux): quit, leaving the call properly first
                if quit.send(Cmd::Quit).is_err() {
                    let _ = slint::quit_event_loop();
                }
                return;
            }
            if let Some(ui) = w.upgrade() {
                let _ = ui.hide();
                std::thread::spawn(|| {
                    std::thread::sleep(Duration::from_secs(3));
                    memory::trim();
                });
            }
        });
        let w = weak.clone();
        ui.on_drag_window(move || {
            use slint::winit_030::WinitWindowAccessor;
            if let Some(ui) = w.upgrade() {
                ui.window().with_winit_window(|w| {
                    let _ = w.drag_window();
                });
            }
        });
        // our own edges (no system frame on Windows): the system resizes
        ui.on_resize_window(move |direction| {
            use slint::winit_030::winit::window::ResizeDirection as D;
            use slint::winit_030::WinitWindowAccessor;
            let direction = match direction {
                0 => D::East,
                1 => D::North,
                2 => D::NorthEast,
                3 => D::NorthWest,
                4 => D::South,
                5 => D::SouthEast,
                6 => D::SouthWest,
                _ => D::West,
            };
            if let Some(ui) = weak.upgrade() {
                ui.window().with_winit_window(|w| {
                    if let Err(e) = w.drag_resize_window(direction) {
                        log::warn!("resize: {e}");
                    }
                });
            }
        });
        let t = tx.clone();
        ui.on_window_size(move |w, h| drop(t.send(Cmd::WindowSize(w, h))));
        // Windows does not run our key listener while this window is in
        // front: choosing a key in the settings, or a shortcut with the
        // window open, would do nothing. The window passes them on itself.
        // and whether it is in front: a message is read, or waits (see Cmd::Focus)
        #[cfg(not(target_os = "windows"))]
        {
            use slint::winit_030::winit::event::WindowEvent;
            use slint::winit_030::{EventResult, WinitWindowAccessor};
            let t = tx.clone();
            ui.window().on_winit_window_event(move |_, event| {
                if let WindowEvent::Focused(on) = event {
                    let _ = t.send(Cmd::Focus(*on));
                }
                EventResult::Propagate
            });
        }
        #[cfg(target_os = "windows")]
        {
            use slint::winit_030::winit::event::{ElementState, MouseButton, WindowEvent};
            use slint::winit_030::winit::platform::scancode::PhysicalKeyExtScancode;
            use slint::winit_030::{EventResult, WinitWindowAccessor};
            let t = tx.clone();
            ui.window().on_winit_window_event(move |_, event| {
                match event {
                    WindowEvent::Focused(on) => {
                        let _ = t.send(Cmd::Focus(*on));
                    }
                    WindowEvent::KeyboardInput { event, .. } => {
                        if let Some(input) = event.physical_key.to_scancode().and_then(zrzur_hotkey::key_from_scancode) {
                            zrzur_hotkey::feed(input, event.state == ElementState::Pressed);
                        }
                    }
                    WindowEvent::MouseInput { state, button, .. } => {
                        // the same numbers as the listener: 2 middle, 3/4 side
                        let b = match button {
                            MouseButton::Middle => Some(2),
                            MouseButton::Back => Some(3),
                            MouseButton::Forward => Some(4),
                            _ => None,
                        };
                        if let Some(b) = b {
                            zrzur_hotkey::feed(Input::Mouse(b), *state == ElementState::Pressed);
                        }
                    }
                    _ => {}
                }
                EventResult::Propagate
            });
        }
    }

    // the demo is for screenshots of the design: it stays capturable, and
    // starts from the default settings (the person's own are not read, so
    // their side button or hidden start do not hide the window shown)
    let demo_run = std::env::var_os("ZRZUR_DEMO").is_some();
    let settings = if demo_run { Settings::default() } else { Settings::load() };
    privacy::HIDE.store(settings.hide_from_capture && !demo_run, Ordering::Relaxed);
    // the size the person left the window at
    if settings.window_width > 0.0 && settings.window_height > 0.0 {
        ui.window().set_size(slint::LogicalSize::new(settings.window_width, settings.window_height));
    }
    // The saved session is read after the window is up:
    // macOS may ask the user's OK first, and the window must not wait on it.
    let start_hidden = settings.start_minimised || std::env::args().any(|a| a == "--hidden");

    {
        let t = tx.clone();
        ui.on_login(move |e, p| drop(t.send(Cmd::Login(e.into(), p.into()))));
        let t = tx.clone();
        ui.on_mfa(move |c, r| drop(t.send(Cmd::Mfa(c.into(), r))));
        let t = tx.clone();
        ui.on_back_to_login(move || drop(t.send(Cmd::BackToLogin)));
        let t = tx.clone();
        ui.on_join(move |id| drop(t.send(Cmd::Join(id.into()))));
        let t = tx.clone();
        ui.on_toggle_server(move |id| drop(t.send(Cmd::ToggleServer(id.into()))));
        let t = tx.clone();
        ui.on_focus_server(move |id| drop(t.send(Cmd::FocusServer(id.into()))));
        let t = tx.clone();
        ui.on_leave(move || drop(t.send(Cmd::Leave)));
        let t = tx.clone();
        ui.on_toggle_share(move || drop(t.send(Cmd::ShareAsk)));
        let t = tx.clone();
        ui.on_share_go(move |tab, place, quality| drop(t.send(Cmd::ShareGo(tab, place, quality))));
        let t = tx.clone();
        ui.on_share_cancel(move || drop(t.send(Cmd::ShareCancel)));
        let t = tx.clone();
        ui.on_toggle_mute(move || drop(t.send(Cmd::ToggleMute)));
        let t = tx.clone();
        ui.on_toggle_deafen(move || drop(t.send(Cmd::ToggleDeafen)));
        let t = tx.clone();
        ui.on_volume(move |id, v| drop(t.send(Cmd::Volume(id.into(), v))));
        let t = tx.clone();
        ui.on_zrzur_sign_in(move || drop(t.send(Cmd::ZrzurSignIn)));
        let t = tx.clone();
        ui.on_handoff_cancel(move || drop(t.send(Cmd::HandoffCancel)));
        let t = tx.clone();
        ui.on_handoff_in_browser(move || drop(t.send(Cmd::HandoffInBrowser)));
        let t = tx.clone();
        ui.on_silence(move |id, on| drop(t.send(Cmd::Silence(id.into(), on))));
        let t = tx.clone();
        ui.on_open_settings(move || drop(t.send(Cmd::OpenSettings)));
        let t = tx.clone();
        ui.on_close_settings(move || drop(t.send(Cmd::CloseSettings)));
        let t = tx.clone();
        ui.on_pick_input(move |i| drop(t.send(Cmd::PickInput(i.max(0) as usize))));
        let t = tx.clone();
        ui.on_pick_output(move |i| drop(t.send(Cmd::PickOutput(i.max(0) as usize))));
        let t = tx.clone();
        ui.on_option(move |n, v| drop(t.send(Cmd::Option(n.into(), v))));
        let t = tx.clone();
        ui.on_overlay_pick(move |n, i| drop(t.send(Cmd::OverlayPick(n.into(), i))));
        let t = tx.clone();
        ui.on_overlay_opacity_changed(move |v| drop(t.send(Cmd::OverlayOpacity(v))));
    }
    {
        let t = tx.clone();
        ui.on_isolation_picked(move |l| drop(t.send(Cmd::Isolation(l))));
        let t = tx.clone();
        ui.on_hear_myself(move |on| drop(t.send(Cmd::HearMyself(on))));
        let t = tx.clone();
        ui.on_test_sound(move || drop(t.send(Cmd::TestSound)));
    }
    {
        let t = tx.clone();
        ui.on_open_link(move |p| drop(t.send(Cmd::OpenLink(p.into()))));
        let t = tx.clone();
        ui.on_chat_send(move |text| {
            let text = text.trim().to_string();
            if text.is_empty() {
                return false;
            }
            // too long: the controller says so, the text stays to shorten
            let fits = text.chars().count() <= chat::MAX_LEN;
            let _ = t.send(Cmd::Chat(ChatCmd::Send(text)));
            fits
        });
        let t = tx.clone();
        ui.on_chat_retry(move |id| drop(t.send(Cmd::Chat(ChatCmd::Retry(id.into())))));
        let t = tx.clone();
        ui.on_chat_discard(move |id| drop(t.send(Cmd::Chat(ChatCmd::Discard(id.into())))));
        let t = tx.clone();
        ui.on_chat_enter(move || drop(t.send(Cmd::Chat(ChatCmd::Enter))));
        let t = tx.clone();
        ui.on_chat_back(move || drop(t.send(Cmd::Chat(ChatCmd::Back))));
        let t = tx.clone();
        ui.on_chat_open_in_zrzur(move || drop(t.send(Cmd::Chat(ChatCmd::OpenInZrzur))));
        let t = tx.clone();
        ui.on_chat_link(move |id, url| drop(t.send(Cmd::Chat(ChatCmd::Link(id.into(), url.into())))));
        let t = tx.clone();
        ui.on_chat_reply(move |id| drop(t.send(Cmd::Chat(ChatCmd::Reply(id.into())))));
        let t = tx.clone();
        ui.on_chat_reply_cancel(move || drop(t.send(Cmd::Chat(ChatCmd::ReplyCancel))));
        let t = tx.clone();
        ui.on_chat_react(move |id, emoji| drop(t.send(Cmd::Chat(ChatCmd::React(id.into(), emoji.into())))));
        let t = tx.clone();
        ui.on_chat_edit(move |id| drop(t.send(Cmd::Chat(ChatCmd::Edit(id.into())))));
        let t = tx.clone();
        ui.on_chat_edit_last(move || drop(t.send(Cmd::Chat(ChatCmd::EditLast))));
        let t = tx.clone();
        ui.on_chat_edit_cancel(move || drop(t.send(Cmd::Chat(ChatCmd::EditCancel))));
        let t = tx.clone();
        ui.on_chat_delete(move |id| drop(t.send(Cmd::Chat(ChatCmd::Delete(id.into())))));
        let t = tx.clone();
        ui.on_chat_draft(move |text| drop(t.send(Cmd::Chat(ChatCmd::Draft(text.to_string())))));
        let t = tx.clone();
        ui.on_chat_open_file(move |url| drop(t.send(Cmd::Chat(ChatCmd::OpenFile(url.into())))));
        let t = tx.clone();
        ui.on_chat_component(move |m, id, url| drop(t.send(Cmd::Chat(ChatCmd::Component(m.into(), id.into(), url.into())))));
        let t = tx.clone();
        ui.on_chat_select(move |m, id| drop(t.send(Cmd::Chat(ChatCmd::SelectOpen(m.into(), id.into())))));
        let t = tx.clone();
        ui.on_chat_picker_pick(move |v| drop(t.send(Cmd::Chat(ChatCmd::PickerPick(v.into())))));
        let t = tx.clone();
        ui.on_chat_picker_search(move |v| drop(t.send(Cmd::Chat(ChatCmd::PickerSearch(v.into())))));
        let t = tx.clone();
        ui.on_chat_picker_confirm(move || drop(t.send(Cmd::Chat(ChatCmd::PickerConfirm))));
        let t = tx.clone();
        ui.on_chat_picker_close(move || drop(t.send(Cmd::Chat(ChatCmd::PickerClose))));
        let t = tx.clone();
        ui.on_chat_modal_input(move |i, v| drop(t.send(Cmd::Chat(ChatCmd::ModalInput(i.max(0) as usize, v.into())))));
        let t = tx.clone();
        ui.on_chat_modal_check(move |i| drop(t.send(Cmd::Chat(ChatCmd::ModalCheck(i.max(0) as usize)))));
        let t = tx.clone();
        ui.on_chat_modal_choose(move |i| drop(t.send(Cmd::Chat(ChatCmd::ModalChoose(i.max(0) as usize)))));
        let t = tx.clone();
        ui.on_chat_modal_submit(move || drop(t.send(Cmd::Chat(ChatCmd::ModalSubmit))));
        let t = tx.clone();
        ui.on_chat_modal_close(move || drop(t.send(Cmd::Chat(ChatCmd::ModalClose))));
        let t = tx.clone();
        ui.on_level(move |n, v| drop(t.send(Cmd::Level(n.into(), v))));
        let t = tx.clone();
        ui.on_bind_key(move |what| drop(t.send(Cmd::Bind(what.into()))));
        let t = tx.clone();
        ui.on_sign_out(move || drop(t.send(Cmd::SignOut)));
    }

    // the tray, once the event loop runs
    {
        let t = tx.clone();
        let ui_weak = ui.as_weak();
        slint::Timer::single_shot(Duration::from_millis(1), move || {
            let ui_weak = ui_weak.clone();
            let tray = tray::Tray::new(move |action| {
                let t = t.clone();
                let ui_weak = ui_weak.clone();
                let _ = slint::invoke_from_event_loop(move || match action {
                    tray::Action::Show => {
                        if let Some(ui) = ui_weak.upgrade() {
                            let _ = ui.show();
                        }
                    }
                    tray::Action::Mute => drop(t.send(Cmd::ToggleMute)),
                    tray::Action::Deafen => drop(t.send(Cmd::ToggleDeafen)),
                    tray::Action::Leave => drop(t.send(Cmd::Leave)),
                    tray::Action::Quit => drop(t.send(Cmd::Quit)),
                });
            });
            TRAY.with(|cell| *cell.borrow_mut() = tray);
        });
    }
    {
        // brought back from the tray (Dock, app switcher): show the window.
        // Not in the first seconds, so a hidden start at login stays hidden.
        let ui_weak = ui.as_weak();
        let started = std::time::Instant::now();
        slint::Timer::single_shot(Duration::from_millis(1), move || {
            let ui_weak = ui_weak.clone();
            reopen::on_activate(move || {
                if started.elapsed() < Duration::from_secs(3) {
                    return;
                }
                if let Some(ui) = ui_weak.upgrade() {
                    if !ui.window().is_visible() {
                        let _ = ui.show();
                    }
                    // opened again while the window was behind others or
                    // minimised: bring it to the front
                    use slint::winit_030::WinitWindowAccessor;
                    ui.window().with_winit_window(|w| {
                        w.set_minimized(false);
                        w.focus_window();
                    });
                }
            });
        });
    }

    let keys = Keys::from_settings(&settings);
    let mut controller = Controller {
        tx: tx.clone(),
        ui: ui.as_weak(),
        api: Api::new(),
        session: None,
        config: None,
        model: Model::default(),
        settings,
        shared: audio::Shared::new(),
        gateway: None,
        gateway_send: None,
        online: false,
        page: "loading",
        busy: false,
        error: String::new(),
        error_id: 0,
        mfa_ticket: None,
        mfa_methods: Vec::new(),
        call: None,
        share: None,
        share_busy: false,
        share_pick: None,
        demo_sharing: false,
        call_channel: None,
        call_state: String::new(),
        leaving_on_purpose: false,
        call_number: 0,
        speakers: HashSet::new(),
        voices: HashMap::new(),
        sharing: HashSet::new(),
        muted: false,
        deafened: false,
        ptt_held: false,
        can_speak: true,
        can_hear: true,
        ptt_allowed: true,
        binding: Arc::new(AtomicBool::new(false)),
        binding_for: String::new(),
        keys: Arc::new(parking_lot::Mutex::new(keys)),
        fetching: HashSet::new(),
        voice_levels: Vec::new(),
        inputs: Vec::new(),
        outputs: Vec::new(),
        last_local_speaking: false,
        tick_on: Arc::new(AtomicBool::new(false)),
        ticking: Arc::new(AtomicBool::new(false)),
        pics: Default::default(),
        rejoins: 0,
        hearing_myself: false,
        mic_test: None,
        zrzur_app: false,
        handoff: None,
        handoff_number: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        handoff_tried: false,
        save_pending: false,
        device_trouble: 0,
        chat: None,
        chat_page: Default::default(),
        chat_media: Default::default(),
        demo: false,
        focused: true,
    };

    runtime.spawn(async move {
        controller.render();
        let demo = std::env::var("ZRZUR_DEMO").ok();
        let saved = if demo.is_some() { None } else { tokio::task::spawn_blocking(session::load).await.ok().flatten() };
        if let Some(kind) = demo {
            // sample data for looking at the design without an account
            controller.model = model::demo();
            controller.online = true;
            controller.demo = true;
            controller.page = match kind.as_str() {
                "login" | "handoff" => "login",
                "mfa" => "mfa",
                "loading" => "loading",
                "settings" => "settings",
                _ => "main",
            };
            if kind == "handoff" {
                controller.zrzur_app = true;
                controller.handoff = Some(api::Handoff { code: String::new(), secret: String::new(), expires_in: 300 });
            }
            if kind == "settings" {
                controller.inputs = audio::input_names();
                controller.outputs = audio::output_names();
            }
            if kind == "overlay" || kind == "overlay-open" {
                // the overlay over any window (not saved)
                controller.settings.overlay = true;
                controller.settings.overlay_always = true;
            }
            // inside a server, with its channels
            if kind == "server" || kind == "share" {
                controller.settings.only_server = "s1".into();
            }
            if kind == "call" || kind == "chat" || kind == "ptt" || kind == "overlay" || kind == "overlay-open" || kind == "commands" || kind == "options" || kind == "share" || kind == "share-pick" || kind == "share-apps" || kind == "share-quality" || kind == "bot" || kind == "auto" || kind == "picker" || kind == "maps" || kind == "form" {
                controller.call_channel = Some("v1".into());
                controller.call_state = "Connected".into();
                controller.speakers = ["u2".to_string()].into_iter().collect();
                // someone sharing a screen: the LIVE badge
                if let Some(p) = controller.model.voice.get_mut("v1").and_then(|l| l.iter_mut().find(|p| p.id == "u2")) {
                    p.sharing = true;
                }
                controller.settings.push_to_talk = kind == "ptt";
                controller.settings.ptt_key = "mouse:3".into();
                controller.sync_chat();
                if kind == "chat" || kind == "commands" || kind == "options" || kind == "bot" || kind == "auto" || kind == "picker" || kind == "maps" || kind == "form" {
                    controller.handle_chat(ChatCmd::Enter);
                }
                // a command picked: the values of its first option
                if kind == "options" {
                    controller.compose("/match mode:".into());
                    controller.handle_chat(ChatCmd::Draft("/match mode:".into()));
                }
                // the bot's suggestions for a map (autocomplete)
                if kind == "auto" {
                    controller.compose("/match mode:Ranked map:i".into());
                    controller.handle_chat(ChatCmd::Draft("/match mode:Ranked map:i".into()));
                }
                // a bot's menu or form, open
                if kind == "picker" || kind == "maps" || kind == "form" {
                    controller.demo_overlay(kind.as_str());
                }
                // `/` typed: the command list over the composer
                if kind == "commands" {
                    controller.compose("/".into());
                    controller.handle_chat(ChatCmd::Draft("/".into()));
                }
                // the overlay: a message comes in a moment (a toast), and
                // "overlay-open" opens it as the key would
                if kind == "overlay" || kind == "overlay-open" {
                    let channel = controller.chat.as_ref().map(|c| c.channel.clone()).unwrap_or_default();
                    let (tx, open) = (controller.tx.clone(), kind == "overlay-open");
                    tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_secs(3)).await;
                        if open {
                            let _ = slint::invoke_from_event_loop(overlay::toggle);
                        }
                        tokio::time::sleep(Duration::from_secs(2)).await;
                        let msg = serde_json::json!({
                            "type": "Message",
                            "_id": "01OVERLAYDEMO0000000000000",
                            "channel": channel,
                            "author": "u2",
                            "content": "Ready for the next round? I'll take the left side.",
                        });
                        let _ = tx.send(Cmd::Chat(ChatCmd::Event(msg)));
                    });
                }
                // your screen in the call
                if kind == "share" {
                    controller.demo_sharing = true;
                }
                // the share window: which screen, how good
                if kind == "share-pick" || kind == "share-apps" || kind == "share-quality" {
                    let _ = controller.tx.send(Cmd::ShareAsk);
                }
            }
        } else { match saved {
            Some(s) => controller.start_session(s),
            None => {
                controller.page = "login";
                let tx = controller.tx.clone();
                tokio::task::spawn_blocking(move || {
                    let _ = tx.send(Cmd::ZrzurApp(zrzur_app::installed()));
                });
                // nobody signed in: a hidden start would leave nothing to see
                if start_hidden {
                    let ui = controller.ui.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(ui) = ui.upgrade() {
                            let _ = ui.show();
                        }
                    });
                }
            }
        }
        }
        *controller.keys.lock() = Keys::from_settings(&controller.settings);
        controller.start_keys();
        controller.sync_audio_flags();
        controller.render();
        while let Some(cmd) = rx.recv().await {
            if !controller.handle(cmd).await {
                break;
            }
        }
        let _ = slint::invoke_from_event_loop(|| {
            let _ = slint::quit_event_loop();
        });
    });

    {
        // closing the window hides it (the app stays in the tray): free
        // what drawing it used while you play
        let t = tx.clone();
        ui.window().on_close_requested(move || {
            // the side button is on: into the screen's edge
            if dock::enabled() {
                dock::with(|d| d.tuck());
                return slint::CloseRequestResponse::KeepWindowShown;
            }
            // no tray to come back from (Linux for now): closing quits,
            // leaving the call properly first
            if TRAY.with(|t| t.borrow().is_none()) {
                if t.send(Cmd::Quit).is_err() {
                    let _ = slint::quit_event_loop();
                }
                return slint::CloseRequestResponse::HideWindow;
            }
            let _ = t.send(Cmd::Trim);
            slint::CloseRequestResponse::HideWindow
        });
    }
    // out of streams and recordings (Settings): set once the window exists
    // (it may first show later, from the tray), and again when changed
    {
        let weak = ui.as_weak();
        let last = std::cell::Cell::new(None::<bool>);
        let timer = slint::Timer::default();
        timer.start(slint::TimerMode::Repeated, Duration::from_millis(500), move || {
            use slint::winit_030::WinitWindowAccessor;
            let hide = privacy::HIDE.load(Ordering::Relaxed);
            if last.get() == Some(hide) {
                return;
            }
            let Some(ui) = weak.upgrade() else { return };
            if ui.window().with_winit_window(privacy::apply).is_some() {
                last.set(Some(hide));
            }
        });
        PRIVACY_SET.with(|t| *t.borrow_mut() = Some(timer));
    }
    if !start_hidden {
        ui.show()?;
    }
    // closing the window hides it; the app keeps running in the tray
    slint::run_event_loop_until_quit()?;
    drop(ui);
    runtime.shutdown_timeout(Duration::from_secs(2));
    Ok(())
}

thread_local! {
    static PRIVACY_SET: std::cell::RefCell<Option<slint::Timer>> = const { std::cell::RefCell::new(None) };
}

/// Open a page of the Zrzur website (only paths on app.zrzur.com, so the
/// window can never be made to open anything else).
fn open_link(path: &str) {
    if !path.starts_with('/') || path.contains("..") {
        return;
    }
    open_url(&format!("https://app.zrzur.com{path}"));
}

/// Open an address in the browser. Callers check it is a web address
/// (`open_link`, `chat_page::open_web`).
fn open_url(url: &str) {
    #[cfg(target_os = "macos")]
    let r = std::process::Command::new("open").arg(url).spawn();
    #[cfg(target_os = "windows")]
    let r = {
        use std::os::windows::process::CommandExt;
        std::process::Command::new("rundll32").args(["url.dll,FileProtocolHandler", url]).creation_flags(0x0800_0000).spawn()
    };
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let r = std::process::Command::new("xdg-open").arg(url).spawn();
    if let Err(e) = r {
        log::warn!("open {url}: {e}");
    }
}

/// Show the Windows title bar (minimize and close on the right) on a Mac,
/// to check the design: `ZRZUR_WINDOWS_LOOK=1`.
fn windows_look() -> bool {
    cfg!(target_os = "windows") || std::env::var("ZRZUR_WINDOWS_LOOK").is_ok_and(|v| v == "1")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The share window offers what the account really gets, without the
    /// same quality twice
    #[test]
    fn share_qualities_say_what_they_are() {
        let plus = screen::Limit { width: 1920, height: 1080, fps: 60 };
        let offered: Vec<(&str, String)> = share_qualities(plus).into_iter().map(|(_, n, l)| (n, l)).collect();
        assert_eq!(
            offered,
            [("Best", "1080p 60".to_string()), ("Smooth", "720p 60".into()), ("Light", "720p 30".into())]
        );
        // the basic 720p 30: one choice only
        let basic = share_qualities(screen::Limit::BASIC);
        assert_eq!(basic.len(), 1);
        assert_eq!(basic[0].0, 0);
        // 1080p 30: smooth is light
        let mid = share_qualities(screen::Limit { width: 1920, height: 1080, fps: 30 });
        assert_eq!(mid.iter().map(|(c, _, _)| *c).collect::<Vec<_>>(), [0, 1]);
    }
}
