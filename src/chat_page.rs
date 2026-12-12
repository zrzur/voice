//! The chat page (proposal 0004): the chat of the call drawn the way the
//! Zrzur app draws a channel. Names in their role colours, pictures,
//! replies, files and pictures, link previews, reactions, day lines, the
//! "New" line, system messages; a composer that answers and sends.
//!
//! The controller builds plain data here (`LineData`, it crosses threads);
//! the window turns it into Slint rows on its own thread (`apply`), only
//! for the rows that changed.

use crate::chat::{self, FileKind, Sending};
use crate::commands::{self, Command};
use crate::format::{self, Names};
use crate::model::ChannelKind;
use crate::{api, perms, pictures, set_image, set_picture, AppWindow, Cmd, Controller};
use crate::components;
use crate::{ChatBlock, ChatButton, ChatEmbed, ChatFile, ChatLine, ChatReact, CommandChip, CommandHint, FormField, PickItem};
use slint::{Color, ComponentHandle, Model as _, ModelRc, VecModel};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::Duration;

/// The widest a picture in a message is drawn (the web app's 420)
const MEDIA_MAX: f32 = 420.0;
/// A link preview's small picture, beside its words
const THUMB: f32 = 64.0;
/// The last messages the overlay over games shows
const OVERLAY_LINES: usize = 40;
/// Messages by the same person closer than this are one group
const GROUP_MS: i64 = 7 * 60_000;
/// Reactions offered on a message (the Zrzur app's quick ones)
pub const QUICK: [&str; 6] = ["👍", "❤️", "😂", "😮", "😢", "🔥"];
/// Twemoji, from Zrzur's own site (as the web app draws emoji)
const TWEMOJI: &str = "https://app.zrzur.com/emoji/twemoji-14.0.2";

/// The screen's scale (f32 bits), for pictures drawn sharp
pub static SCALE: AtomicU32 = AtomicU32::new(0x3F80_0000);
/// Bumped when message pictures are let go: a download that ends after it
/// is dropped
static MEDIA_ROUND: AtomicU64 = AtomicU64::new(0);

fn scale() -> f32 {
    f32::from_bits(SCALE.load(Ordering::Relaxed)).clamp(1.0, 3.0)
}

pub enum ChatCmd {
    /// The history came: (channel, the answer)
    History(String, anyhow::Result<serde_json::Value>),
    Send(String),
    /// A send finished: (channel, nonce, the answer)
    Sent(String, String, anyhow::Result<serde_json::Value>),
    Retry(String),
    Discard(String),
    /// Open the chat page, or go back to the rooms
    Enter,
    Back,
    OpenInZrzur,
    /// A link in a message: (message id, address)
    Link(String, String),
    /// Answer a message, or stop answering
    Reply(String),
    ReplyCancel,
    /// Add or take back a reaction: (message id, emoji)
    React(String, String),
    /// A reaction the server refused: (message id, emoji, it was being added)
    ReactFailed(String, String, bool, String),
    /// A message a reply answers, fetched: (its id, the message)
    Quoted(String, Option<serde_json::Value>),
    /// A file or picture: opened in the browser
    OpenFile(String),
    /// Change your own message (its words go into the composer), your
    /// last one (Up in an empty composer), or stop changing it
    Edit(String),
    EditLast,
    EditCancel,
    /// A change the server refused: (message id, the words it had)
    EditFailed(String, String, String),
    /// Delete a message
    Delete(String),
    /// A delete the server refused: the messages are fetched again
    DeleteFailed(String),
    /// The composer's words changed: the others see "typing" (sent at most
    /// every 3 s), and a `/` lists the commands
    Draft(String),
    /// The bot commands of a chat came: (channel, the answer)
    Commands(String, anyhow::Result<serde_json::Value>),
    /// A command was handed to its bot: (the bot's name, the answer)
    Ran(String, anyhow::Result<serde_json::Value>),
    /// An event made here (the demo's bot answering)
    Event(serde_json::Value),
    /// A bot's button: (message, custom id, url for a link button)
    Component(String, String, String),
    /// A bot's select menu opened: (message, custom id)
    SelectOpen(String, String),
    /// In the open menu: a choice clicked, the search changed, confirmed, closed
    PickerPick(String),
    PickerSearch(String),
    PickerConfirm,
    PickerClose,
    /// A button or menu was handed to the bot: (its key, the answer)
    Used(String, anyhow::Result<serde_json::Value>),
    /// The open form: a field written, a box ticked, a choice opened,
    /// sent, closed; and the server's answer to sending it
    ModalInput(usize, String),
    ModalCheck(usize),
    ModalChoose(usize),
    ModalSubmit,
    ModalClose,
    ModalSent(anyhow::Result<serde_json::Value>),
    /// Ask the bot for values (after a short pause in typing): (round, body)
    AutoGo(u64, serde_json::Value),
    /// The server took the question: (round, the answer)
    AutoSent(u64, anyhow::Result<serde_json::Value>),
}

/// The bot's suggestions for the option being written (autocomplete)
#[derive(Default)]
pub struct Auto {
    /// Bumped with every question: older answers are dropped
    pub round: u64,
    /// What the last question was for (command and words)
    pub key: String,
    pub option: String,
    /// The interaction the answer comes for
    pub id: Option<String>,
    /// Asked and waiting since
    pub since: Option<std::time::Instant>,
    pub failed: bool,
    /// (shown, written)
    pub choices: Vec<(String, String)>,
}

/// A bot that does not suggest in this long: write the value yourself
const AUTO_FOR: Duration = Duration::from_millis(4500);

/// A bot's select menu while it is open (or a form's choice)
#[derive(Clone, Default)]
pub struct Picker {
    pub message: String,
    pub id: String,
    pub title: String,
    pub options: Vec<components::SelectOption>,
    pub chosen: Vec<String>,
    pub min: usize,
    pub max: usize,
    pub search: String,
    /// The form's field it fills, instead of going to the bot
    pub field: Option<usize>,
}

/// What the chat page keeps while the app runs (nothing of it is saved)
#[derive(Default)]
pub struct State {
    /// The page is on screen
    pub open: bool,
    /// The message being answered
    pub reply: Option<String>,
    /// Messages whose spoilers were clicked
    pub spoilers: HashSet<String>,
    /// Messages replies answer that are not loaded: fetched (None while
    /// fetching or when gone)
    pub quoted: HashMap<String, Option<chat::Message>>,
    /// The owner's chosen chat is hidden from you: the room's own shows
    pub fell_back: bool,
    /// The minute the times were last drawn at
    pub minute: i64,
    /// The message whose words you are changing
    pub editing: Option<String>,
    /// Words put into the composer, and the count that tells it to take them
    pub edit_text: String,
    pub edit_tick: i32,
    /// Who is writing now, and since when (the server says "stopped", or
    /// it ends by itself after a few seconds)
    pub typing: HashMap<String, std::time::Instant>,
    /// When you last told the others you are writing
    pub typing_sent: Option<std::time::Instant>,
    /// The bot commands of the chat (fetched when the page opens), and the
    /// chat they are for
    pub commands: Vec<Command>,
    pub commands_for: String,
    /// The list over the composer while a command is written
    pub hints: commands::Hints,
    /// Commands waiting for their bot: (interaction id, bot name, since)
    pub thinking: Vec<(String, String, std::time::Instant)>,
    /// The composer's words as last seen (the list is made again when the
    /// commands arrive after / was typed)
    pub draft: String,
    /// Buttons and menus pressed whose bot has not answered ("message\u{1}id")
    pub busy: HashSet<String>,
    /// (interaction id, key in `busy`, since)
    pub pending: Vec<(String, String, std::time::Instant)>,
    /// What was last picked in a menu, shown on it ("message\u{1}id" -> labels)
    pub picked: HashMap<String, String>,
    pub picker: Option<Picker>,
    /// A bot's form, open; its error, and whether it is being sent
    pub modal: Option<components::Modal>,
    pub modal_channel: String,
    pub modal_error: String,
    pub modal_busy: bool,
    /// Moves when the form's fields must be drawn again (not on typing)
    pub modal_tick: u32,
    pub auto: Auto,
}

/// A button or menu that gets no answer in this long is free again
const USE_FOR: Duration = Duration::from_secs(5);

fn use_key(message: &str, id: &str) -> String {
    format!("{message}\u{1}{id}")
}

/// A bot that does not answer in this long is not waited for any more
const THINKING_FOR: Duration = Duration::from_secs(15);

/// "typing" ends by itself after this long without a new one
const TYPING_FOR: Duration = Duration::from_secs(8);
/// You are said to be typing at most this often
const TYPING_EVERY: Duration = Duration::from_secs(3);

#[derive(Clone, PartialEq, Default)]
pub struct EmbedData {
    pub site: String,
    pub title: String,
    pub description: String,
    pub colour: Option<Color>,
    pub url: String,
    pub pic: i32,
    pub w: f32,
    pub h: f32,
    pub large: bool,
    pub video: bool,
}

#[derive(Clone, PartialEq, Default)]
pub struct ReplyData {
    pub id: String,
    pub author: String,
    pub color: Color,
    pub tint: Color,
    pub initial: String,
    pub pic: i32,
    pub text: String,
    pub missing: bool,
}

/// kind: 0 message, 1 day line, 2 "New" line, 3 system message, 4 the
/// start of what is loaded
#[derive(Clone, PartialEq, Default)]
pub struct LineData {
    pub kind: i32,
    pub id: String,
    pub head: bool,
    pub author: String,
    pub initial: String,
    pub tint: Color,
    pub name_color: Color,
    pub pic: i32,
    pub bot: bool,
    pub time: String,
    pub clock: String,
    pub md: String,
    pub plain: String,
    pub rtl: bool,
    pub big: bool,
    pub edited: bool,
    pub sending: bool,
    pub failed: bool,
    pub mentioned: bool,
    pub mine: bool,
    /// A bot's answer only you see
    pub ephemeral: bool,
    pub reply: Option<ReplyData>,
    pub files: Vec<ChatFile>,
    pub embeds: Vec<EmbedData>,
    pub reacts: Vec<ChatReact>,
    pub blocks: Vec<BlockData>,
    pub sys_icon: i32,
    pub sys_tone: i32,
    pub label: String,
}

/// A piece of a bot's components, ready for the window (`ChatBlock`)
#[derive(Clone, PartialEq, Default)]
pub struct BlockData {
    pub kind: i32,
    pub md: String,
    pub buttons: Vec<ChatButton>,
    pub select_id: String,
    pub select_text: String,
    pub select_chosen: bool,
    pub disabled: bool,
    pub busy: bool,
    pub boxed: bool,
    pub top: bool,
    pub bottom: bool,
    pub accent: Option<Color>,
}

/// The open menu or form, for the window
#[derive(Clone, PartialEq, Default)]
pub struct PickerView {
    pub title: String,
    pub multi: bool,
    pub note: String,
    pub search: bool,
    pub items: Vec<PickItem>,
    pub can_confirm: bool,
}

#[derive(Clone, PartialEq, Default)]
pub struct ModalView {
    pub title: String,
    pub fields: Vec<FormField>,
    pub error: String,
    pub busy: bool,
    pub tick: u32,
}

/// The chat as the window shows it
#[derive(Default)]
pub struct ChatView {
    pub shown: bool,
    pub open: bool,
    pub title: String,
    pub subtitle: String,
    /// 0 a text channel, 1 a voice room's own chat, 2 a direct message, 3 a group
    pub kind: i32,
    pub lines: Vec<LineData>,
    pub note: String,
    pub can_send: bool,
    pub can_react: bool,
    pub placeholder: String,
    pub unread: i32,
    /// The entry on the rooms page: the last message
    pub preview: String,
    pub preview_rtl: bool,
    pub replying: String,
    pub quick: Vec<ChatReact>,
    pub can_manage: bool,
    /// The message being changed ("" when none), and the composer's words
    pub editing: String,
    pub edit_text: String,
    pub edit_tick: i32,
    /// "Sara is typing…"
    pub typing: String,
    /// The list over the composer (commands, options, values)
    pub hints: commands::Hints,
    pub picker: Option<PickerView>,
    pub modal: Option<ModalView>,
    /// The last messages as plain words, for the overlay over games (only
    /// while it can show: in a call with the overlay on)
    pub recent: Vec<LineData>,
}

const INK: Color = Color::from_rgb_u8(0xF0, 0xF1, 0xF8);

fn colour(hex: &str) -> Option<Color> {
    let hex = format::hex_colour(hex)?;
    let n = u32::from_str_radix(&hex[1..], 16).ok()?;
    Some(Color::from_rgb_u8((n >> 16) as u8, (n >> 8) as u8, n as u8))
}

/// Twemoji's file name: the code points in hex, joined by `-`
fn twemoji_urls(emoji: &str) -> Vec<String> {
    let name = |skip_fe0f: bool| {
        emoji.chars().filter(|c| !(skip_fe0f && *c == '\u{fe0f}')).map(|c| format!("{:x}", c as u32)).collect::<Vec<_>>().join("-")
    };
    let mut urls = vec![format!("{TWEMOJI}/{}.svg", name(false))];
    let short = format!("{TWEMOJI}/{}.svg", name(true));
    if short != urls[0] {
        urls.push(short);
    }
    urls
}

/// Only emoji (and spaces): drawn large, as in the Zrzur app
pub fn emoji_only(text: &str) -> bool {
    let t = text.trim();
    if t.is_empty() || t.chars().count() > 30 {
        return false;
    }
    t.chars().all(|c| {
        let n = c as u32;
        c.is_whitespace()
            || (0x1F000..=0x1FAFF).contains(&n)
            || (0x2600..=0x27BF).contains(&n)
            || (0x2B00..=0x2BFF).contains(&n)
            || (0x1F1E6..=0x1F1FF).contains(&n)
            || (0xE0020..=0xE007F).contains(&n)
            || matches!(n, 0x200D | 0xFE0F | 0x20E3 | 0x00A9 | 0x00AE | 0x203C | 0x2049 | 0x2122 | 0x2139)
            || (0x2190..=0x21FF).contains(&n)
            || (0x2300..=0x23FF).contains(&n)
    })
}

/// Only web addresses are opened (never a file or a program)
pub fn open_web(url: &str) {
    let Ok(parsed) = reqwest::Url::parse(url) else { return };
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return;
    }
    crate::open_url(parsed.as_str());
}

enum Make {
    /// A message's picture: (width, height, corner radius), in pixels
    Media(u32, u32, f32),
    /// A server emoji
    Emoji,
    /// Twemoji (drawn sharp at any size)
    Svg,
}

impl Controller {
    /// A picture for the chat, by key; the first ask downloads it (trying
    /// the addresses in turn)
    fn chat_picture(&self, key: String, urls: Vec<String>, make: Make) -> i32 {
        let mut pics = self.pics.lock();
        if let Some(&slot) = pics.get(&key) {
            return slot;
        }
        let slot = crate::free_slot(&pics);
        pics.insert(key, slot);
        drop(pics);
        let api = self.api.clone();
        let round = MEDIA_ROUND.load(Ordering::Relaxed);
        tokio::spawn(async move {
            let mut bytes = None;
            for url in &urls {
                match api.picture(url).await {
                    Ok(b) => {
                        bytes = Some(b);
                        break;
                    }
                    Err(e) => log::debug!("chat picture {url}: {e:#}"),
                }
            }
            let Some(bytes) = bytes else { return };
            let current = move || MEDIA_ROUND.load(Ordering::Relaxed) == round;
            match make {
                Make::Svg => {
                    let _ = slint::invoke_from_event_loop(move || {
                        match slint::Image::load_from_svg_data(&bytes) {
                            Ok(image) => set_image(slot, image),
                            Err(e) => log::debug!("emoji: {e:?}"),
                        }
                    });
                }
                Make::Media(w, h, r) => {
                    if let Ok(Ok(buf)) = tokio::task::spawn_blocking(move || pictures::prepare_media(&bytes, w, h, r)).await {
                        if current() {
                            let _ = slint::invoke_from_event_loop(move || set_picture(slot, buf));
                        }
                    }
                }
                Make::Emoji => {
                    if let Ok(Ok(buf)) = tokio::task::spawn_blocking(move || pictures::prepare_fit(&bytes, 48)).await {
                        let _ = slint::invoke_from_event_loop(move || set_picture(slot, buf));
                    }
                }
            }
        });
        slot
    }

    /// A message's picture, `w`×`h` on screen
    fn media(&self, key: &str, url: String, w: f32, h: f32, radius: f32) -> i32 {
        let s = scale();
        let key = format!("media/{key}/{}x{}", w as u32, h as u32);
        // remembered, to be let go with the page (see `release_media`)
        self.chat_media.lock().insert(key.clone());
        self.chat_picture(key, vec![url], Make::Media((w * s).round() as u32, (h * s).round() as u32, radius * s))
    }

    /// The message pictures go when the chat page closes: they are large,
    /// the window keeps only what it shows
    fn release_media(&mut self) {
        let keys: Vec<String> = self.chat_media.lock().drain().collect();
        if keys.is_empty() {
            return;
        }
        MEDIA_ROUND.fetch_add(1, Ordering::Relaxed);
        let mut pics = self.pics.lock();
        let slots: Vec<i32> = keys.iter().filter_map(|k| pics.remove(k)).collect();
        drop(pics);
        let _ = slint::invoke_from_event_loop(move || {
            for slot in slots {
                set_image(slot, slint::Image::default());
            }
        });
        self.trim_soon();
    }

    fn emoji_pic(&self, emoji: &str) -> i32 {
        if chat::is_id(emoji) {
            let Some(cfg) = &self.config else { return -1 };
            self.chat_picture(format!("emoji/{emoji}"), vec![format!("{}/emojis/{emoji}?size=small", cfg.files)], Make::Emoji)
        } else {
            self.chat_picture(format!("twemoji/{emoji}"), twemoji_urls(emoji), Make::Svg)
        }
    }

    /// A link preview's picture, through Zrzur's link proxy (the other
    /// site never sees you); none without the proxy
    fn proxied(&self, url: &str) -> Option<String> {
        let proxy = self.config.as_ref()?.proxy.as_ref()?;
        Some(format!("{proxy}/proxy?url={}", api::query_value(url)))
    }

    /// Who wrote a message, as the chat shows them: (name, picture, the
    /// name's colour)
    fn author(&self, msg: &chat::Message, members: &HashMap<String, chat::Member>, server: Option<&crate::model::Server>) -> (String, i32, Color) {
        let m = &self.model;
        let member = members.get(&msg.author);
        let masq = msg.masquerade.as_ref();
        let name = masq
            .and_then(|q| q.name.clone())
            .or_else(|| member.and_then(|mb| mb.nickname.clone()))
            .unwrap_or_else(|| m.user_name(&msg.author));
        let pic = if let Some(url) = masq.and_then(|q| q.avatar.as_ref()) {
            match self.proxied(url) {
                Some(p) => self.picture(format!("masq/{url}"), p, pictures::Shape::Circle),
                None => -1,
            }
        } else if let (Some(f), Some(cfg)) = (member.and_then(|mb| mb.avatar.as_ref()), &self.config) {
            self.picture(format!("avatars/{f}"), format!("{}/avatars/{f}?size=small", cfg.files), pictures::Shape::Circle)
        } else {
            self.user_pic(&msg.author)
        };
        // the masquerade's colour, else the highest role with one
        let role_colour = || {
            let server = server?;
            let roles = &member?.roles;
            roles
                .iter()
                .filter_map(|r| server.roles.get(r))
                .filter(|r| r.colour.is_some())
                .min_by_key(|r| r.rank)
                .and_then(|r| r.colour.as_deref().and_then(colour))
        };
        let color = masq.and_then(|q| q.colour.as_deref()).and_then(colour).or_else(role_colour).unwrap_or(INK);
        (name, pic, color)
    }

    /// The name used for someone in this chat (their nickname here)
    fn chat_name(&self, id: &str) -> String {
        self.chat
            .as_ref()
            .and_then(|c| c.members.get(id))
            .and_then(|mb| mb.nickname.clone())
            .unwrap_or_else(|| self.model.user_name(id))
    }

    pub(crate) fn chat_view(&self) -> ChatView {
        let m = &self.model;
        let Some(c) = &self.chat else { return ChatView::default() };
        let state = &self.chat_page;
        let server = m.server_of(&c.channel);
        let room = self.call_channel.as_ref().and_then(|id| m.channels.get(id));
        let room_name = room.map(|r| m.call_name(r)).unwrap_or_default();
        let (title, subtitle, kind) = match m.channels.get(&c.channel).map(|ch| (ch, &ch.kind)) {
            Some((ch, ChannelKind::Text { .. })) => (ch.name.clone(), format!("Chat of {room_name}"), 0),
            Some((ch, ChannelKind::Voice { .. })) => (m.call_name(ch), "Room chat".to_string(), 1),
            Some((ch, ChannelKind::DirectMessage { .. })) => (m.call_name(ch), "Direct message".to_string(), 2),
            Some((ch, ChannelKind::Group { .. })) => (m.call_name(ch), "Group".to_string(), 3),
            _ => ("Chat".to_string(), String::new(), 1),
        };
        let bits = m.permissions(&c.channel);
        let can_send = self.demo || m.chat_rights(&c.channel).1;
        let can_react = self.demo || (bits & perms::VIEW_CHANNEL != 0 && bits & perms::REACT != 0);
        let blocked = |id: &str| id != m.me && m.users.get(id).is_some_and(|u| u.blocked);

        let user = |id: &str| -> Option<String> { m.users.contains_key(id).then(|| self.chat_name(id)) };
        let channel = |id: &str| m.channels.get(id).map(|ch| ch.name.clone());
        let role = |id: &str| server.and_then(|s| s.roles.get(id)).map(|r| (r.name.clone(), r.colour.clone()));
        let emoji = |id: &str| m.emojis.get(id).cloned();
        let names = Names { user: &user, channel: &channel, role: &role, emoji: &emoji };

        // the rooms page shows the last message
        let last = c.messages.iter().rev().find(|msg| msg.system.is_none() && !blocked(&msg.author));
        let preview = last
            .map(|msg| {
                let (name, _, _) = self.author(msg, &c.members, server);
                let text = format::one_line(&format::plain(&msg.content, &names));
                let text = if text.is_empty() && !msg.files.is_empty() { "Sent an attachment".to_string() } else { text };
                format!("{name}: {text}")
            })
            .unwrap_or_else(|| match &c.load {
                chat::Load::Loading => "Loading messages…".to_string(),
                _ => "No messages yet. Say hi!".to_string(),
            });

        let note = if state.fell_back {
            "The chat this server chose for the room is hidden from you. These are the room's own messages.".to_string()
        } else {
            match &c.load {
                chat::Load::Loading => "Loading messages…".to_string(),
                chat::Load::Failed(why) => why.clone(),
                chat::Load::Ready => String::new(),
            }
        };
        let placeholder = match kind {
            0 => format!("Message #{title}"),
            2 => format!("Message @{title}"),
            _ => format!("Message {title}"),
        };
        let replying = state
            .reply
            .as_ref()
            .and_then(|id| c.get(id))
            .map(|msg| self.author(msg, &c.members, server).0)
            .unwrap_or_default();

        // who is writing, in the order they started
        let mut writers: Vec<(&String, &std::time::Instant)> =
            state.typing.iter().filter(|(id, _)| **id != m.me && !blocked(id)).collect();
        writers.sort_by_key(|(_, at)| **at);
        let writing: Vec<String> = writers.iter().map(|(id, _)| self.chat_name(id)).collect();
        let thinking = state.thinking.first().map(|(_, bot, _)| format!("{bot} is thinking…"));
        let typing = match writing.as_slice() {
            [] => thinking.unwrap_or_default(),
            [a] => format!("{a} is typing…"),
            [a, b] => format!("{a} and {b} are typing…"),
            [a, b, c] => format!("{a}, {b} and {c} are typing…"),
            _ => "Several people are typing…".to_string(),
        };
        let mut view = ChatView {
            can_manage: self.demo || self.chat_view_can_manage(),
            editing: state.editing.clone().unwrap_or_default(),
            edit_text: state.edit_text.clone(),
            edit_tick: state.edit_tick,
            typing,
            hints: state.hints.clone(),
            shown: true,
            open: state.open,
            title,
            subtitle,
            kind,
            note,
            can_send,
            can_react,
            placeholder,
            unread: c.unread.min(999) as i32,
            preview_rtl: chat::is_rtl(&preview),
            preview,
            replying,
            ..Default::default()
        };
        if self.settings.overlay && self.call_channel.is_some() {
            let from = c.messages.len().saturating_sub(OVERLAY_LINES);
            view.recent = c.messages[from..]
                .iter()
                .filter(|msg| msg.system.is_none() && !blocked(&msg.author))
                .map(|msg| {
                    let (author, pic, name_color) = self.author(msg, &c.members, server);
                    let plain = format::plain(&msg.content, &names);
                    let at = chat::time_of(&msg.id).map(|t| t as i64).unwrap_or_else(format::now_ms);
                    LineData {
                        kind: 0,
                        id: msg.id.clone(),
                        initial: crate::initial(&author).to_string(),
                        author,
                        tint: crate::tint(&msg.author),
                        name_color,
                        pic,
                        clock: format::clock(at),
                        rtl: chat::is_rtl(&plain),
                        // a file or picture alone: its name
                        plain: if plain.trim().is_empty() {
                            msg.files.first().map(|f| format!("📎 {}", f.name)).unwrap_or_default()
                        } else {
                            plain
                        },
                        mine: msg.author == m.me,
                        sending: msg.sending != Sending::Sent,
                        ..Default::default()
                    }
                })
                .collect();
        }
        if !state.open {
            return view;
        }
        view.quick = QUICK
            .iter()
            .map(|e| ChatReact { key: (*e).into(), glyph: (*e).into(), pic: self.emoji_pic(e), count: 0, mine: false })
            .collect();

        let cfg = self.config.as_ref();
        let now = format::now_ms();
        let my_roles: &[String] = server.and_then(|s| m.members.get(&s.id)).map(|mb| mb.roles.as_slice()).unwrap_or_default();
        let mut lines: Vec<LineData> = Vec::new();
        // the start of what is loaded
        if c.load == chat::Load::Ready {
            let all = c.messages.iter().filter(|msg| msg.sending == Sending::Sent).count() < chat::HISTORY as usize;
            lines.push(LineData {
                kind: 4,
                id: "start".into(),
                head: all,
                label: if all {
                    match kind {
                        0 => format!("This is the start of #{}.", view.title),
                        2 => format!("This is the start of your conversation with {}.", view.title),
                        _ => format!("This is the start of {}.", view.title),
                    }
                } else {
                    "Older messages are in the Zrzur app.".into()
                },
                ..Default::default()
            });
        }
        let mut prev: Option<(String, Option<chat::Masquerade>, i64)> = None;
        let mut prev_day: Option<i64> = None;
        for msg in &c.messages {
            if blocked(&msg.author) {
                continue;
            }
            let at = chat::time_of(&msg.id).map(|t| t as i64).unwrap_or(now);
            if prev_day.is_none_or(|d| !format::same_day(d, at)) {
                lines.push(LineData { kind: 1, id: format!("day:{}", format::day(at)), label: format::day(at), ..Default::default() });
                prev = None;
            }
            prev_day = Some(at);
            if c.first_unread.as_deref() == Some(msg.id.as_str()) {
                lines.push(LineData { kind: 2, id: "new".into(), label: "New".into(), ..Default::default() });
                prev = None;
            }
            if let Some(s) = &msg.system {
                let Some(sys) = format::system(s, |id| self.chat_name(id), server.is_some()) else { continue };
                lines.push(LineData {
                    kind: 3,
                    id: msg.id.clone(),
                    sys_icon: sys.icon,
                    sys_tone: sys.tone,
                    rtl: chat::is_rtl(&sys.text),
                    label: sys.text,
                    clock: format::clock(at),
                    time: format::calendar(at, now),
                    ..Default::default()
                });
                prev = None;
                continue;
            }
            let head = msg.replies.is_empty()
                && !matches!(&prev, Some((a, q, t)) if *a == msg.author && *q == msg.masquerade && at - t < GROUP_MS);
            prev = Some((msg.author.clone(), msg.masquerade.clone(), at));
            let (author, pic, name_color) = self.author(msg, &c.members, server);
            let reply = msg.replies.first().map(|id| {
                let found = c.get(id).or_else(|| state.quoted.get(id).and_then(|q| q.as_ref()));
                match found {
                    Some(q) => {
                        let (name, pic, color) = self.author(q, &c.members, server);
                        let text = format::one_line(&format::plain(&q.content, &names));
                        ReplyData {
                            id: id.clone(),
                            initial: crate::initial(&name).to_string(),
                            author: name,
                            color,
                            tint: crate::tint(&q.author),
                            pic,
                            text: if text.is_empty() { "Sent an attachment".into() } else { text },
                            missing: false,
                        }
                    }
                    None => ReplyData {
                        id: id.clone(),
                        text: if state.quoted.contains_key(id) { "Original message was deleted".into() } else { "Loading…".into() },
                        missing: true,
                        pic: -1,
                        ..Default::default()
                    },
                }
            });
            let files = msg
                .files
                .iter()
                .map(|f| {
                    let original = cfg
                        .map(|cfg| format!("{}/{}/{}/{}", cfg.files, f.tag, f.id, api::path_segment(&f.name)))
                        .unwrap_or_default();
                    let kind = match f.kind {
                        FileKind::Image => 0,
                        FileKind::Video => 1,
                        FileKind::Audio => 2,
                        FileKind::Text => 3,
                        FileKind::Other => 4,
                    };
                    let (mut w, mut h, mut pic) = (0.0, 0.0, -1);
                    if f.kind == FileKind::Image {
                        (w, h) = pictures::fit_media(f.width, f.height, MEDIA_MAX);
                        if let Some(cfg) = cfg {
                            // the file server's preview: 480 px (small) when that is
                            // enough for the box, else 1280; never the original
                            let small = (w.max(h) * scale()) <= 480.0;
                            let size = if small { "?size=small" } else { "" };
                            pic = self.media(&f.id, format!("{}/{}/{}{size}", cfg.files, f.tag, f.id), w, h, 10.0);
                        }
                    }
                    ChatFile {
                        kind,
                        name: f.name.clone().into(),
                        size: format::file_size(f.size).into(),
                        pic,
                        w,
                        h,
                        url: original.into(),
                    }
                })
                .collect();
            let embeds = msg
                .embeds
                .iter()
                .map(|e| {
                    let words = e.title.is_some() || e.description.is_some();
                    let large = e.image.as_ref().is_some_and(|i| i.large) || !words;
                    let (mut w, mut h, mut pic) = (0.0, 0.0, -1);
                    if let Some(img) = &e.image {
                        (w, h) = if large { pictures::fit_media(img.width, img.height, MEDIA_MAX) } else { (THUMB, THUMB) };
                        if let Some(url) = self.proxied(&img.url) {
                            pic = self.media(&img.url, url, w, h, if large { 10.0 } else { 6.0 });
                        }
                    }
                    let url = e.url.clone().unwrap_or_default();
                    let host = reqwest::Url::parse(&url).ok().and_then(|u| u.host_str().map(str::to_string)).unwrap_or_default();
                    EmbedData {
                        site: e.site.clone().unwrap_or_default(),
                        title: e.title.clone().unwrap_or_else(|| if e.video && pic < 0 { host.clone() } else { String::new() }),
                        description: e.description.as_deref().map(|d| format::to_markdown(d, &names, true)).unwrap_or_default(),
                        colour: e.colour.as_deref().and_then(colour),
                        url,
                        pic,
                        w,
                        h,
                        large,
                        video: e.video,
                    }
                })
                .collect();
            let reacts = msg
                .reactions
                .iter()
                .map(|r| ChatReact {
                    key: r.emoji.clone().into(),
                    glyph: if chat::is_id(&r.emoji) {
                        format!(":{}:", m.emojis.get(&r.emoji).cloned().unwrap_or_else(|| "emoji".into())).into()
                    } else {
                        r.emoji.clone().into()
                    },
                    pic: self.emoji_pic(&r.emoji),
                    count: r.users.len() as i32,
                    mine: r.users.iter().any(|u| *u == m.me),
                })
                .collect();
            let blocks = self.blocks_of(msg, &names);
            let mentioned = msg.author != m.me
                && (msg.mentions.iter().any(|u| *u == m.me) || msg.role_mentions.iter().any(|r| my_roles.contains(r)));
            let plain = format::plain(&msg.content, &names);
            let mut md = format::to_markdown(&msg.content, &names, state.spoilers.contains(&msg.id));
            if msg.edited {
                // as the Zrzur app: a quiet "(edited)" after the words
                md.push_str(if md.is_empty() { "" } else { " " });
                md.push_str("<font color=\"#979BB1\">(edited)</font>");
            }
            lines.push(LineData {
                kind: 0,
                id: msg.id.clone(),
                head,
                initial: crate::initial(&author).to_string(),
                author,
                tint: crate::tint(&msg.author),
                name_color,
                pic,
                bot: m.users.get(&msg.author).is_some_and(|u| u.bot),
                time: format::calendar(at, now),
                clock: format::clock(at),
                md,
                rtl: chat::is_rtl(&plain),
                big: emoji_only(&msg.content),
                plain,
                edited: msg.edited,
                sending: msg.sending == Sending::Waiting,
                failed: msg.sending == Sending::Failed,
                mentioned,
                mine: msg.author == m.me,
                ephemeral: msg.ephemeral,
                reply,
                files,
                embeds,
                reacts,
                blocks,
                ..Default::default()
            });
        }
        view.lines = lines;
        view.picker = state.picker.as_ref().map(picker_view);
        view.modal = state.modal.as_ref().map(|md| ModalView {
            title: md.title.clone(),
            fields: md
                .fields
                .iter()
                .map(|f| FormField {
                    label: f.label.clone().into(),
                    detail: f.description.clone().into(),
                    kind: f.kind,
                    placeholder: f.placeholder.clone().into(),
                    required: f.required,
                    value: f.value.clone().into(),
                    checked: f.checked,
                    choice: f.options.iter().find(|o| o.value == f.value).map(|o| o.label.clone()).unwrap_or_default().into(),
                })
                .collect(),
            error: state.modal_error.clone(),
            busy: state.modal_busy,
            tick: state.modal_tick,
        });
        view
    }

    /// A message's buttons, menus and cards, as the window draws them
    fn blocks_of(&self, msg: &chat::Message, names: &Names) -> Vec<BlockData> {
        let parts = &msg.components;
        let mut out: Vec<BlockData> = Vec::new();
        for (i, b) in parts.iter().enumerate() {
            let top = b.boxed && (i == 0 || !parts[i - 1].boxed);
            let bottom = b.boxed && parts.get(i + 1).is_none_or(|n| !n.boxed);
            let base = BlockData { boxed: b.boxed, top, bottom, accent: b.accent.as_deref().and_then(colour), ..Default::default() };
            match &b.part {
                components::Part::Text(t) => {
                    out.push(BlockData { kind: 1, md: format::to_markdown(t, names, true), ..base });
                }
                components::Part::Line => out.push(BlockData { kind: 3, ..base }),
                components::Part::Buttons(list) => {
                    // rows that fit the chat's width (about 300 px)
                    let mut row: Vec<ChatButton> = Vec::new();
                    let mut width = 0usize;
                    let flush = |row: &mut Vec<ChatButton>, out: &mut Vec<BlockData>, last: bool| {
                        if !row.is_empty() {
                            out.push(BlockData { kind: 0, buttons: std::mem::take(row), top: false, bottom: last && bottom, ..base.clone() });
                        }
                    };
                    let mut first = true;
                    for btn in list {
                        let w = btn.label.chars().count() * 8 + 30;
                        if !row.is_empty() && width + w > 300 {
                            let mut r = std::mem::take(&mut row);
                            let mut one = vec![];
                            flush(&mut r, &mut one, false);
                            if let Some(mut blk) = one.pop() {
                                blk.top = first && top;
                                out.push(blk);
                            }
                            first = false;
                            width = 0;
                        }
                        width += w;
                        row.push(ChatButton {
                            id: btn.id.clone().into(),
                            label: btn.label.clone().into(),
                            style: btn.style,
                            url: btn.url.clone().into(),
                            disabled: btn.disabled || msg.sending != Sending::Sent,
                            busy: self.chat_page.busy.contains(&use_key(&msg.id, &btn.id)),
                        });
                    }
                    let mut one = vec![];
                    flush(&mut row, &mut one, true);
                    if let Some(mut blk) = one.pop() {
                        blk.top = first && top;
                        out.push(blk);
                    }
                }
                components::Part::Select(sel) => {
                    let key = use_key(&msg.id, &sel.id);
                    let defaults: Vec<&str> = sel.options.iter().filter(|o| o.default).map(|o| o.label.as_str()).collect();
                    let (text, chosen) = match self.chat_page.picked.get(&key) {
                        Some(p) => (p.clone(), true),
                        None if !defaults.is_empty() => (defaults.join(", "), true),
                        None if !sel.placeholder.is_empty() => (sel.placeholder.clone(), false),
                        None => ("Make a selection".to_string(), false),
                    };
                    out.push(BlockData {
                        kind: 2,
                        select_id: sel.id.clone(),
                        select_text: text,
                        select_chosen: chosen,
                        disabled: sel.disabled || msg.sending != Sending::Sent,
                        busy: self.chat_page.busy.contains(&key),
                        ..base
                    });
                }
            }
        }
        out
    }

    /// The choices of a select menu: its own, or people, roles, channels
    fn select_options(&self, sel: &components::Select) -> Vec<components::SelectOption> {
        let kind = match sel.kind.as_str() {
            "UserSelect" => "User",
            "RoleSelect" => "Role",
            "ChannelSelect" => "Channel",
            "MentionableSelect" => "Mentionable",
            _ => return sel.options.clone(),
        };
        let opt = commands::Opt { kind: kind.to_string(), ..Default::default() };
        self.command_values(&opt)
            .into_iter()
            .map(|(label, written)| {
                let value = written.trim_start_matches('<').trim_end_matches('>').trim_start_matches(['@', '%', '#']).to_string();
                let default = sel.defaults.contains(&value);
                components::SelectOption { value, label, description: String::new(), default }
            })
            .collect()
    }

    /// Hand a button or menu to its bot
    fn use_component(&mut self, message: String, id: String, values: Option<Vec<String>>) {
        let Some(c) = &self.chat else { return };
        let channel = c.channel.clone();
        let key = use_key(&message, &id);
        if self.chat_page.busy.contains(&key) {
            return;
        }
        self.chat_page.busy.insert(key.clone());
        let tx = self.tx.clone();
        if self.demo {
            tokio::spawn(async move {
                let iid = chat::nonce();
                let _ = tx.send(Cmd::Chat(ChatCmd::Used(key, Ok(serde_json::json!({"_id": iid})))));
                tokio::time::sleep(Duration::from_millis(700)).await;
                let ev = demo_answer(&channel, &iid, &id, values.as_deref());
                let _ = tx.send(Cmd::Chat(ChatCmd::Event(ev)));
            });
            return;
        }
        let body = components::use_body(&channel, &message, &id, values, &chat::nonce());
        let api = self.api.clone();
        tokio::spawn(async move {
            let result = api.interaction(body).await;
            let _ = tx.send(Cmd::Chat(ChatCmd::Used(key, result)));
        });
    }

    /// A component's interaction ended (answered, failed, timed out)
    fn used_done(&mut self, interaction: &str) -> Option<String> {
        let at = self.chat_page.pending.iter().position(|(i, _, _)| i == interaction)?;
        let (_, key, _) = self.chat_page.pending.remove(at);
        self.chat_page.busy.remove(&key);
        Some(key)
    }

    /// Follow the call: its chat (the owner's choice or the room's own),
    /// fetched when it changes
    pub(crate) fn sync_chat(&mut self) {
        let target = self.call_channel.as_deref().and_then(|c| self.model.chat_for(c));
        let Some((channel, fell_back)) = target else {
            if self.chat.take().is_some() {
                self.leave_chat_page();
            }
            self.chat_page.fell_back = false;
            return;
        };
        self.chat_page.fell_back = fell_back;
        if self.chat.as_ref().is_some_and(|c| c.channel == channel) {
            return;
        }
        let was_open = self.chat_page.open;
        self.leave_chat_page();
        self.chat_page.open = was_open;
        self.chat = Some(chat::Chat::new(channel));
        self.fetch_chat();
    }

    /// Back to the rooms (or the chat went): what the page held goes
    fn leave_chat_page(&mut self) {
        self.chat_page.open = false;
        self.chat_page.reply = None;
        self.chat_page.spoilers.clear();
        self.chat_page.quoted.clear();
        self.chat_page.typing.clear();
        self.chat_page.thinking.clear();
        self.chat_page.busy.clear();
        self.chat_page.pending.clear();
        self.chat_page.picked.clear();
        self.chat_page.picker = None;
        self.chat_page.modal = None;
        self.chat_page.hints = commands::Hints::default();
        self.chat_page.auto = Auto { round: self.chat_page.auto.round + 1, ..Default::default() };
        self.chat_page.draft.clear();
        if let Some(c) = &mut self.chat {
            // what only you could see goes with the page
            c.messages.retain(|m| !m.ephemeral);
        }
        if self.chat_page.editing.take().is_some() {
            self.chat_page.edit_text.clear();
            self.chat_page.edit_tick += 1;
        }
        if let Some(c) = &mut self.chat {
            c.first_unread = None;
        }
        self.release_media();
    }

    /// The last messages of the chat (again after the connection came back:
    /// the ones missed meanwhile)
    pub(crate) fn fetch_chat(&mut self) {
        let Some(c) = &mut self.chat else { return };
        if self.demo {
            let (list, members) = demo_messages(&c.channel);
            c.members = members;
            c.history(&list);
            return;
        }
        let (read, _) = self.model.chat_rights(&c.channel);
        if !read {
            // new messages still come; earlier ones are not for you
            c.load = chat::Load::Failed("You can see new messages here, not earlier ones.".into());
            return;
        }
        let (tx, api, channel) = (self.tx.clone(), self.api.clone(), c.channel.clone());
        tokio::spawn(async move {
            let result = api.messages(&channel, chat::HISTORY).await;
            let _ = tx.send(Cmd::Chat(ChatCmd::History(channel, result)));
        });
    }

    /// An event for the chat: true when it changed something shown
    pub(crate) fn apply_chat_event(&mut self, v: &serde_json::Value) -> bool {
        let Some(c) = &mut self.chat else { return false };
        let server = self.model.server_of(&c.channel).map(|s| s.id.clone());
        // a member's name, picture or roles changed in the chat's server
        if v["type"].as_str() == Some("ServerMemberUpdate") && v["id"]["server"].as_str() == server.as_deref() {
            let Some(user) = v["id"]["user"].as_str() else { return false };
            let Some(mb) = c.members.get_mut(user) else { return false };
            let data = &v["data"];
            if let Some(n) = data["nickname"].as_str() {
                mb.nickname = Some(n.to_string());
            }
            if let Some(a) = data["avatar"]["_id"].as_str() {
                mb.avatar = Some(a.to_string());
            }
            if data["roles"].is_array() {
                mb.roles = chat::parse_member(data).roles;
            }
            for field in v["clear"].as_array().into_iter().flatten().filter_map(|f| f.as_str()) {
                match field {
                    "Nickname" => mb.nickname = None,
                    "Avatar" => mb.avatar = None,
                    "Roles" => mb.roles.clear(),
                    _ => {}
                }
            }
            return true;
        }
        // someone started or stopped writing here
        let kind = v["type"].as_str().unwrap_or_default();
        if (kind == "ChannelStartTyping" || kind == "ChannelStopTyping") && v["id"].as_str() == Some(c.channel.as_str()) {
            let Some(user) = v["user"].as_str() else { return false };
            if user == self.model.me {
                return false;
            }
            if kind == "ChannelStartTyping" {
                let fresh = !self.chat_page.typing.contains_key(user);
                self.chat_page.typing.insert(user.to_string(), std::time::Instant::now());
                return fresh;
            }
            return self.chat_page.typing.remove(user).is_some();
        }
        match kind {
            "EphemeralMessageCreate" | "EphemeralMessageUpdate" => {
                let msg = &v["message"];
                if msg["channel_id"].as_str() != Some(c.channel.as_str()) {
                    return false;
                }
                let id = msg["_id"].as_str().unwrap_or_default().to_string();
                let interaction = msg["interaction_id"].as_str().unwrap_or_default().to_string();
                self.chat_page.thinking.retain(|(i, _, _)| *i != interaction);
                // a bot's own embeds carry no type: they are text ones
                let embeds: Vec<serde_json::Value> = msg["embeds"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|e| {
                        let mut e = e.clone();
                        if e["type"].is_null() {
                            e["type"] = "Text".into();
                        }
                        e
                    })
                    .collect();
                let author = msg["author"].as_str().unwrap_or_default().to_string();
                let as_message = serde_json::json!({
                    "type": "Message", "_id": id, "channel": c.channel, "author": author,
                    "content": msg["content"], "embeds": embeds, "components": msg["components"], "ephemeral": true,
                    "edited": if msg["edited"].is_string() { msg["edited"].clone() } else { serde_json::Value::Null },
                });
                // an update takes the place of what it changes
                c.messages.retain(|m| m.id != id);
                c.apply(&as_message, &self.model.me);
                if !self.model.users.contains_key(&author) && chat::is_id(&author) {
                    self.fetch_users(vec![author]);
                }
                self.used_done(&interaction);
                return true;
            }
            "EphemeralMessageDelete" => {
                let before = c.messages.len();
                let id = v["id"].as_str().unwrap_or_default();
                c.messages.retain(|m| !(m.ephemeral && m.id == id));
                return c.messages.len() != before;
            }
            "InteractionAutocompleteResult" => {
                let auto = &self.chat_page.auto;
                let ours = match (&auto.id, v["id"].as_str()) {
                    (Some(a), Some(b)) => a == b,
                    // the answer came before the server's reply to asking
                    (None, _) => auto.since.is_some(),
                    _ => false,
                };
                if !ours {
                    return false;
                }
                self.auto_answer(&v["choices"]);
                return true;
            }
            "InteractionModal" => {
                let Some(modal) = components::parse_modal(v) else { return false };
                if v["channel_id"].as_str().is_some_and(|ch| ch != c.channel) {
                    return false;
                }
                let channel = c.channel.clone();
                self.used_done(&modal.parent);
                self.chat_page.thinking.retain(|(i, _, _)| *i != modal.parent);
                self.chat_page.picker = None;
                self.chat_page.modal = Some(modal);
                self.chat_page.modal_channel = channel;
                self.chat_page.modal_error.clear();
                self.chat_page.modal_busy = false;
                self.chat_page.modal_tick = self.chat_page.modal_tick.wrapping_add(1);
                return true;
            }
            "InteractionStateUpdate" => {
                let id = v["id"].as_str().unwrap_or_default().to_string();
                if self.used_done(&id).is_some() {
                    match v["state"].as_str().unwrap_or_default() {
                        "Failed" => self.show_error("The bot could not handle that.".to_string()),
                        // the bot answers with a message later
                        "Deferred" => self.chat_page.thinking.push((id, "The bot".to_string(), std::time::Instant::now())),
                        _ => {}
                    }
                    return true;
                }
                let id = id.as_str();
                let Some(at) = self.chat_page.thinking.iter().position(|(i, _, _)| i == id) else { return false };
                return match v["state"].as_str().unwrap_or_default() {
                    "Failed" => {
                        let (_, bot, _) = self.chat_page.thinking.remove(at);
                        self.show_error(format!("{bot} didn't answer."));
                        true
                    }
                    "Responded" => {
                        self.chat_page.thinking.remove(at);
                        true
                    }
                    // Deferred: the bot is on it, and has longer
                    _ => {
                        self.chat_page.thinking[at].2 = std::time::Instant::now();
                        false
                    }
                };
            }
            "ApplicationCommandsUpdate" => {
                let channel = c.channel.clone();
                let server = self.model.server_of(&channel).map(|s| s.id.clone());
                let ours = match v["server_id"].as_str() {
                    Some(s) => Some(s) == server.as_deref(),
                    None => self.chat_page.commands.iter().any(|cmd| v["application_id"].as_str() == Some(cmd.app.as_str()))
                        || self.dm_bot(&channel).is_some(),
                };
                if ours && self.chat_page.open {
                    self.fetch_commands(true);
                }
                return false;
            }
            _ => {}
        }
        let Some(c) = &mut self.chat else { return false };
        let applied = c.apply(v, &self.model.me);
        // their message came: they are done writing (a bot, done thinking)
        if kind == "Message" {
            if let Some(author) = v["author"].as_str() {
                self.chat_page.typing.remove(author);
                if self.model.users.get(author).is_some_and(|u| u.bot) {
                    self.chat_page.thinking.clear();
                }
            }
        }
        if applied != chat::Applied::None && v["type"].as_str() == Some("Message") {
            // the author's server profile and account come with the message
            if let Some(user) = v["author"].as_str() {
                if v["member"].is_object() {
                    c.members.insert(user.to_string(), chat::parse_member(&v["member"]));
                }
            }
            if v["user"].is_object() {
                self.model.add_fetched_user(&v["user"]);
            }
        }
        match applied {
            chat::Applied::None => false,
            chat::Applied::Changed => true,
            chat::Applied::New => {
                let author = v["author"].as_str().unwrap_or_default();
                let blocked = self.model.users.get(author).is_some_and(|u| u.blocked);
                // not read yet: the chat not open, or the window not in
                // front (minimised, in the tray, behind the game)
                let mine = author == self.model.me;
                if (!self.chat_page.open || !self.focused) && !blocked && !mine {
                    if let (Some(c), Some(id)) = (&mut self.chat, v["_id"].as_str()) {
                        c.mark_unread(id);
                    }
                    if !self.focused && self.settings.notify_messages {
                        self.ping();
                    }
                }
                self.fetch_quoted();
                true
            }
        }
    }

    /// Names and pictures of the chat's authors not known yet
    pub(crate) fn fetch_chat_authors(&mut self) {
        let Some(c) = &self.chat else { return };
        let unknown: Vec<String> = c.authors().into_iter().filter(|id| !self.model.users.contains_key(id)).collect();
        self.fetch_users(unknown);
    }

    /// Messages that replies answer and that are not loaded (older ones)
    fn fetch_quoted(&mut self) {
        let Some(c) = &self.chat else { return };
        if self.demo {
            return;
        }
        let missing: Vec<String> = c
            .messages
            .iter()
            .filter_map(|msg| msg.replies.first())
            .filter(|id| c.get(id).is_none() && !self.chat_page.quoted.contains_key(*id))
            .cloned()
            .collect();
        for id in missing {
            self.chat_page.quoted.insert(id.clone(), None);
            let (tx, api, channel) = (self.tx.clone(), self.api.clone(), c.channel.clone());
            tokio::spawn(async move {
                let found = api.message(&channel, &id).await.ok();
                let _ = tx.send(Cmd::Chat(ChatCmd::Quoted(id, found)));
            });
        }
    }

    fn send_chat(&self, channel: String, text: String, nonce: String, reply: Option<String>) {
        let tx = self.tx.clone();
        if self.demo {
            // no server: the message comes back as it would from one
            let me = self.model.me.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(250)).await;
                let id = chat::nonce();
                let replies: Vec<String> = reply.into_iter().collect();
                let v = serde_json::json!({"_id": id, "nonce": nonce, "channel": channel, "author": me, "content": text, "replies": replies});
                let _ = tx.send(Cmd::Chat(ChatCmd::Sent(channel, nonce, Ok(v))));
            });
            return;
        }
        let api = self.api.clone();
        tokio::spawn(async move {
            let result = api.send_message(&channel, &text, &nonce, reply.as_deref()).await;
            let _ = tx.send(Cmd::Chat(ChatCmd::Sent(channel, nonce, result)));
        });
    }

    /// The minute changed: times ("Today at") are drawn again
    pub(crate) fn chat_minute_passed(&mut self) -> bool {
        let minute = format::now_ms() / 60_000;
        let passed = self.chat.is_some() && self.chat_page.open && minute != self.chat_page.minute;
        self.chat_page.minute = minute;
        passed
    }

    /// You may delete other people's messages in this chat (Manage Messages,
    /// in a server's channel only)
    fn chat_view_can_manage(&self) -> bool {
        let Some(c) = &self.chat else { return false };
        let m = &self.model;
        let in_server = m.server_of(&c.channel).is_some();
        let bits = m.permissions(&c.channel);
        in_server && bits & perms::VIEW_CHANNEL != 0 && bits & perms::MANAGE_MESSAGES != 0
    }

    /// "typing" that was never ended by the server runs out: true when one
    /// went (drawn again)
    pub(crate) fn typing_expired(&mut self) -> bool {
        let before = self.chat_page.typing.len();
        self.chat_page.typing.retain(|_, at| at.elapsed() < TYPING_FOR);
        let waiting = self.chat_page.thinking.len();
        // a bot that never answered: said, as the Zrzur app does
        if let Some((_, bot, _)) = self.chat_page.thinking.iter().find(|(_, _, at)| at.elapsed() >= THINKING_FOR) {
            let bot = bot.clone();
            self.show_error(format!("{bot} did not respond in time."));
        }
        self.chat_page.thinking.retain(|(_, _, at)| at.elapsed() < THINKING_FOR);
        let mut asked = false;
        if self.chat_page.auto.since.is_some_and(|at| at.elapsed() >= AUTO_FOR) {
            self.chat_page.auto.since = None;
            self.chat_page.auto.failed = true;
            let draft = self.chat_page.draft.clone();
            self.chat_page.hints = self.hints_for(&draft);
            asked = true;
        }
        let used = self.chat_page.pending.len();
        let late: Vec<String> =
            self.chat_page.pending.iter().filter(|(_, _, at)| at.elapsed() >= USE_FOR).map(|(i, _, _)| i.clone()).collect();
        for i in &late {
            self.used_done(i);
        }
        if !late.is_empty() {
            self.show_error("The bot did not respond in time.".to_string());
        }
        self.chat_page.typing.len() != before || self.chat_page.thinking.len() != waiting || self.chat_page.pending.len() != used || asked
    }

    /// Put words into the composer (the window takes them when the count moves)
    pub(crate) fn compose(&mut self, text: String) {
        self.chat_page.edit_text = text;
        self.chat_page.edit_tick = self.chat_page.edit_tick.wrapping_add(1);
    }

    /// Start changing one of your messages
    fn start_edit(&mut self, id: &str) -> bool {
        let me = self.model.me.clone();
        let Some(c) = &self.chat else { return false };
        let Some(msg) = c.get(id).filter(|m| m.author == me && m.sending == Sending::Sent && m.system.is_none()) else {
            return false;
        };
        let text = msg.content.clone();
        self.chat_page.editing = Some(id.to_string());
        self.chat_page.reply = None;
        self.compose(text);
        true
    }

    /// Tell the others you are writing (at most every few seconds)
    fn say_typing(&mut self) {
        let Some(c) = &self.chat else { return };
        if self.demo || self.chat_page.typing_sent.is_some_and(|at| at.elapsed() < TYPING_EVERY) {
            return;
        }
        if let Some(send) = &self.gateway_send {
            self.chat_page.typing_sent = Some(std::time::Instant::now());
            let _ = send.send(serde_json::json!({"type": "BeginTyping", "channel": c.channel}));
        }
    }

    /// You sent (or stopped): the others' "typing" for you ends at once
    fn stop_typing(&mut self) {
        let Some(c) = &self.chat else { return };
        if self.chat_page.typing_sent.take().is_some() {
            if let Some(send) = &self.gateway_send {
                let _ = send.send(serde_json::json!({"type": "EndTyping", "channel": c.channel}));
            }
        }
    }

    /// The bot of a direct message with one: (its id, its name)
    fn dm_bot(&self, channel: &str) -> Option<(String, String)> {
        let m = &self.model;
        let ChannelKind::DirectMessage { recipients } = &m.channels.get(channel)?.kind else { return None };
        let other = recipients.iter().find(|r| **r != m.me)?;
        let user = m.users.get(other).filter(|u| u.bot)?;
        Some((other.clone(), user.name.clone()))
    }

    /// The commands of the chat's bots, fetched once per chat (again when a
    /// bot changes them)
    pub(crate) fn fetch_commands(&mut self, again: bool) {
        let Some(c) = &self.chat else { return };
        if !again && self.chat_page.commands_for == c.channel {
            return;
        }
        let channel = c.channel.clone();
        self.chat_page.commands_for = channel.clone();
        self.chat_page.commands.clear();
        let tx = self.tx.clone();
        if self.demo {
            let v = demo_commands();
            let _ = tx.send(Cmd::Chat(ChatCmd::Commands(channel, Ok(v))));
            return;
        }
        let server = self.model.server_of(&channel).map(|s| s.id.clone());
        let bot = self.dm_bot(&channel).map(|(id, _)| id);
        if server.is_none() && bot.is_none() {
            return;
        }
        let api = self.api.clone();
        tokio::spawn(async move {
            let result = match (server, bot) {
                (Some(server), _) => api.server_commands(&server, &channel).await,
                (None, Some(bot)) => api.bot_commands(&bot).await,
                _ => return,
            };
            let _ = tx.send(Cmd::Chat(ChatCmd::Commands(channel, result)));
        });
    }

    /// The app's own commands, then the bots'
    fn all_commands(&self) -> Vec<Command> {
        let mut all = commands::builtins();
        all.extend(self.chat_page.commands.iter().cloned());
        all
    }

    /// What to offer for the composer's words (see commands::hints)
    fn hints_for(&self, text: &str) -> commands::Hints {
        if !text.starts_with('/') {
            return commands::Hints::default();
        }
        let all = self.all_commands();
        let auto = &self.chat_page.auto;
        let ask = commands::ask(&all, text);
        let theirs = ask.as_ref().is_some_and(|a| a.option == auto.option) && !auto.choices.is_empty();
        let mut hints = commands::hints(&all, text, &|o| {
            if o.autocomplete && theirs && o.name == auto.option {
                auto.choices.clone()
            } else {
                self.command_values(o)
            }
        });
        if let Some(a) = ask.filter(|_| !theirs) {
            let title = if auto.failed {
                "The bot did not answer. You can still write a value."
            } else {
                "Asking the bot for suggestions…"
            };
            hints.title = a.option.clone();
            hints.list = vec![commands::Hint { title: title.into(), insert: text.to_string(), ..Default::default() }];
            hints.enter_takes = false;
        }
        hints.bar = commands::bar(&all, text);
        hints
    }

    /// The option being written asks its bot for values: asked after a
    /// short pause (a newer question drops the older one)
    fn ask_bot(&mut self, text: &str) {
        let all = self.all_commands();
        let Some(a) = commands::ask(&all, text) else {
            let auto = &mut self.chat_page.auto;
            if !auto.key.is_empty() {
                auto.key.clear();
                auto.since = None;
                auto.id = None;
            }
            return;
        };
        let Some(c) = &self.chat else { return };
        let auto = &mut self.chat_page.auto;
        if a.key == auto.key {
            return;
        }
        if a.option != auto.option {
            auto.choices.clear();
        }
        auto.round += 1;
        auto.key = a.key;
        auto.option = a.option;
        auto.id = None;
        auto.since = Some(std::time::Instant::now());
        auto.failed = false;
        let mut body = a.body;
        body["channel_id"] = c.channel.clone().into();
        body["nonce"] = chat::nonce().into();
        let (tx, round) = (self.tx.clone(), auto.round);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(250)).await;
            let _ = tx.send(Cmd::Chat(ChatCmd::AutoGo(round, body)));
        });
    }

    /// The bot's suggestions came
    fn auto_answer(&mut self, choices: &serde_json::Value) {
        let auto = &mut self.chat_page.auto;
        auto.since = None;
        auto.failed = false;
        auto.choices = choices
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|c| {
                let name = c["name"].as_str()?.to_string();
                let value = match &c["value"] {
                    serde_json::Value::String(v) => v.clone(),
                    serde_json::Value::Null => name.clone(),
                    v => v.to_string(),
                };
                Some((name, value))
            })
            .take(25)
            .collect();
        let draft = self.chat_page.draft.clone();
        self.chat_page.hints = self.hints_for(&draft);
    }

    /// The people, roles or channels a command's option may name, from this
    /// chat: (shown, written)
    fn command_values(&self, opt: &commands::Opt) -> Vec<(String, String)> {
        let m = &self.model;
        let Some(c) = &self.chat else { return Vec::new() };
        let server = m.server_of(&c.channel);
        let mut out = Vec::new();
        if matches!(opt.kind.as_str(), "User" | "Mentionable") {
            // who is in the chat, then who is in the room
            let mut ids: Vec<&String> = c.members.keys().collect();
            for p in m.voice.values().flatten() {
                if !ids.contains(&&p.id) {
                    ids.push(&p.id);
                }
            }
            for id in ids {
                out.push((m.user_name(id), format!("<@{id}>")));
            }
        }
        if matches!(opt.kind.as_str(), "Role" | "Mentionable") {
            if let Some(s) = server {
                for (id, r) in &s.roles {
                    out.push((format!("@{}", r.name), format!("<%{id}>")));
                }
            }
        }
        if opt.kind == "Channel" {
            if let Some(s) = server {
                for id in &s.channels {
                    if let Some(ch) = m.channels.get(id) {
                        out.push((format!("#{}", ch.name), format!("<#{id}>")));
                    }
                }
            }
        }
        out.sort_by_key(|a| a.0.to_lowercase());
        out.dedup();
        out
    }

    /// A person, role or channel written by name in a command
    fn command_lookup(&self, kind: &str, name: &str) -> Option<String> {
        let low = name.to_lowercase();
        let opt = commands::Opt { kind: kind.to_string(), ..Default::default() };
        self.command_values(&opt).into_iter().find_map(|(shown, written)| {
            (shown.trim_start_matches(['@', '#']).to_lowercase() == low)
                .then(|| written.trim_start_matches('<').trim_end_matches('>').trim_start_matches(['@', '%', '#']).to_string())
        })
    }

    /// Hand a command to its bot (the answer comes as a message)
    fn run_command(&mut self, cmd: Command, options: Vec<serde_json::Value>) {
        self.stop_typing();
        let Some(c) = &self.chat else { return };
        let channel = c.channel.clone();
        let tx = self.tx.clone();
        let bot = cmd.app_name.clone();
        if self.demo {
            // no server: the bot answers only you, as one would
            let me = self.model.me.clone();
            tokio::spawn(async move {
                let id = chat::nonce();
                let _ = tx.send(Cmd::Chat(ChatCmd::Ran(bot, Ok(serde_json::json!({"_id": id})))));
                tokio::time::sleep(Duration::from_millis(900)).await;
                let text = format!("**/{}** ran for <@{me}>. Only you can see this answer.", cmd.name);
                let ev = serde_json::json!({"type": "EphemeralMessageCreate", "message": {
                    "_id": chat::nonce(), "interaction_id": id, "channel_id": channel, "author": "b1", "content": text,
                    "embeds": [{"title": "Done", "description": "The bot answered your command.", "colour": "#55DCC8"}]}});
                let _ = tx.send(Cmd::Chat(ChatCmd::Event(ev)));
            });
            return;
        }
        let body = commands::interaction(&cmd, &channel, options, &chat::nonce());
        let api = self.api.clone();
        tokio::spawn(async move {
            let result = api.interaction(body).await;
            let _ = tx.send(Cmd::Chat(ChatCmd::Ran(bot, result)));
        });
    }

    /// One chat command; false when nothing changed on screen
    pub(crate) fn handle_chat(&mut self, cmd: ChatCmd) -> bool {
        match cmd {
            ChatCmd::History(channel, result) => {
                let Some(c) = self.chat.as_mut().filter(|c| c.channel == channel) else { return false };
                match result {
                    Ok(v) => {
                        for u in v["users"].as_array().into_iter().flatten() {
                            self.model.add_fetched_user(u);
                        }
                        for mb in v["members"].as_array().into_iter().flatten() {
                            if let Some(user) = mb["_id"]["user"].as_str() {
                                c.members.insert(user.to_string(), chat::parse_member(mb));
                            }
                        }
                        c.history(v["messages"].as_array().map(Vec::as_slice).unwrap_or_default());
                        self.fetch_chat_authors();
                        self.fetch_quoted();
                    }
                    Err(e) => {
                        log::warn!("chat history: {e:#}");
                        c.load = chat::Load::Failed(format!("Could not load the messages: {e:#}"));
                    }
                }
            }
            ChatCmd::Send(text) => {
                let text = text.trim().to_string();
                if text.is_empty() {
                    return false;
                }
                if text.chars().count() > chat::MAX_LEN {
                    self.show_error(format!("A message can be up to {} characters.", chat::MAX_LEN));
                    return true;
                }
                self.stop_typing();
                // changing a message: its new words are saved, not sent anew
                if let Some(id) = self.chat_page.editing.take() {
                    self.chat_page.edit_text.clear();
                    let Some(c) = &mut self.chat else { return true };
                    let Some(msg) = c.find(&id) else { return true };
                    if msg.content == text {
                        return true;
                    }
                    // shown at once; the server's event confirms it
                    let old = std::mem::replace(&mut msg.content, text.clone());
                    msg.edited = true;
                    let channel = c.channel.clone();
                    if !self.demo {
                        let (tx, api) = (self.tx.clone(), self.api.clone());
                        tokio::spawn(async move {
                            if let Err(e) = api.edit_message(&channel, &id, &text).await {
                                let _ = tx.send(Cmd::Chat(ChatCmd::EditFailed(id, old, format!("{e:#}"))));
                            }
                        });
                    }
                    return true;
                }
                // a command: run by its bot, or (the app's own) rewritten
                let mut text = text;
                if text.starts_with('/') {
                    let all = self.all_commands();
                    let lookup = |kind: &str, name: &str| self.command_lookup(kind, name);
                    let typed = commands::read(&all, &lookup, &text);
                    match typed {
                        commands::Typed::Run(cmd, _) if cmd.builtin => {
                            let rest = text.split_once(char::is_whitespace).map(|(_, r)| r).unwrap_or_default();
                            text = commands::builtin_text(&cmd.name, rest);
                        }
                        commands::Typed::Run(cmd, options) => {
                            let cmd = cmd.clone();
                            self.run_command(cmd, options);
                            self.chat_page.hints = commands::Hints::default();
                            return true;
                        }
                        commands::Typed::Wrong(why) => {
                            // the words stay, to be put right
                            self.compose(text.clone());
                            self.show_error(why);
                            return true;
                        }
                        commands::Typed::NotACommand => {}
                    }
                }
                self.chat_page.hints = commands::Hints::default();
                let Some(c) = &mut self.chat else { return false };
                if !self.demo && !self.model.chat_rights(&c.channel).1 {
                    self.show_error("You don't have permission to send messages in this channel.");
                    return true;
                }
                let nonce = chat::nonce();
                let reply = self.chat_page.reply.take().filter(|r| c.get(r).is_some());
                c.push_pending(&nonce, &self.model.me, &text, reply.as_deref());
                let channel = c.channel.clone();
                self.send_chat(channel, text, nonce, reply);
            }
            ChatCmd::Sent(channel, nonce, result) => {
                let Some(c) = self.chat.as_mut().filter(|c| c.channel == channel) else { return false };
                match result {
                    Ok(v) => c.sent(&nonce, &v),
                    Err(e) => {
                        log::warn!("chat send: {e:#}");
                        c.failed(&nonce);
                        self.show_error(format!("{e:#}"));
                    }
                }
            }
            ChatCmd::Retry(id) => {
                let Some(c) = &mut self.chat else { return false };
                let nonce = chat::nonce();
                if let Some((text, reply)) = c.retry(&id, &nonce) {
                    let channel = c.channel.clone();
                    self.send_chat(channel, text, nonce, reply);
                }
            }
            ChatCmd::Discard(id) => {
                if let Some(c) = &mut self.chat {
                    c.discard(&id);
                }
            }
            ChatCmd::Enter => {
                let Some(c) = &mut self.chat else { return false };
                self.chat_page.open = true;
                c.seen();
                self.fetch_commands(false);
                self.chat_page.minute = format::now_ms() / 60_000;
            }
            ChatCmd::Back => {
                self.leave_chat_page();
            }
            ChatCmd::OpenInZrzur => {
                if let Some(c) = &self.chat {
                    let path = match self.model.server_of(&c.channel) {
                        Some(s) => format!("/server/{}/channel/{}", s.id, c.channel),
                        None => format!("/channel/{}", c.channel),
                    };
                    crate::open_link(&path);
                }
                return false;
            }
            ChatCmd::Link(id, url) => {
                if url.starts_with(format::SPOILER_LINK) {
                    self.chat_page.spoilers.insert(id);
                } else {
                    open_web(&url);
                    return false;
                }
            }
            ChatCmd::Reply(id) => {
                if self.chat.as_ref().is_some_and(|c| c.get(&id).is_some_and(|m| m.sending == Sending::Sent)) {
                    self.chat_page.reply = Some(id);
                }
            }
            ChatCmd::ReplyCancel => self.chat_page.reply = None,
            ChatCmd::React(id, emoji) => {
                let me = self.model.me.clone();
                let Some(c) = &mut self.chat else { return false };
                let Some(msg) = c.get(&id).filter(|m| m.sending == Sending::Sent) else { return false };
                let on = !msg.reactions.iter().any(|r| r.emoji == emoji && r.users.contains(&me));
                // shown at once; the server's event changes nothing more
                let kind = if on { "MessageReact" } else { "MessageUnreact" };
                let ev = serde_json::json!({"type": kind, "id": id, "channel_id": c.channel, "user_id": me, "emoji_id": emoji});
                c.apply(&ev, &me);
                if !self.demo {
                    let (tx, api, channel) = (self.tx.clone(), self.api.clone(), c.channel.clone());
                    tokio::spawn(async move {
                        if let Err(e) = api.react(&channel, &id, &emoji, on).await {
                            let _ = tx.send(Cmd::Chat(ChatCmd::ReactFailed(id, emoji, on, format!("{e:#}"))));
                        }
                    });
                }
            }
            ChatCmd::ReactFailed(id, emoji, on, why) => {
                let me = self.model.me.clone();
                if let Some(c) = &mut self.chat {
                    let kind = if on { "MessageUnreact" } else { "MessageReact" };
                    let ev = serde_json::json!({"type": kind, "id": id, "channel_id": c.channel, "user_id": me, "emoji_id": emoji});
                    c.apply(&ev, &me);
                }
                self.show_error(why);
            }
            ChatCmd::Quoted(id, found) => {
                let msg = found.as_ref().and_then(chat::parse);
                if let Some(author) = msg.as_ref().map(|m| m.author.clone()) {
                    if !self.model.users.contains_key(&author) && chat::is_id(&author) {
                        self.fetch_users(vec![author]);
                    }
                }
                self.chat_page.quoted.insert(id, msg);
            }
            ChatCmd::OpenFile(url) => {
                open_web(&url);
                return false;
            }
            ChatCmd::Edit(id) => return self.start_edit(&id),
            ChatCmd::EditLast => {
                let me = self.model.me.clone();
                let last = self.chat.as_ref().and_then(|c| {
                    c.messages
                        .iter()
                        .rev()
                        .find(|m| m.author == me && m.sending == Sending::Sent && m.system.is_none() && !m.content.is_empty())
                        .map(|m| m.id.clone())
                });
                return last.is_some_and(|id| self.start_edit(&id));
            }
            ChatCmd::EditCancel => {
                if self.chat_page.editing.take().is_none() {
                    return false;
                }
                self.compose(String::new());
            }
            ChatCmd::EditFailed(id, old, why) => {
                if let Some(msg) = self.chat.as_mut().and_then(|c| c.find(&id)) {
                    msg.content = old;
                }
                self.show_error(why);
            }
            ChatCmd::Delete(id) => {
                let me = self.model.me.clone();
                let can_manage = self.demo || self.chat_view_can_manage();
                let Some(c) = &mut self.chat else { return false };
                let Some(msg) = c.get(&id) else { return false };
                // a bot's answer only you see: it only lives here
                if msg.ephemeral {
                    c.messages.retain(|m| m.id != id);
                    return true;
                }
                if msg.sending != Sending::Sent || (msg.author != me && !can_manage) {
                    return false;
                }
                if self.chat_page.editing.as_deref() == Some(id.as_str()) {
                    self.chat_page.editing = None;
                    self.chat_page.edit_text.clear();
                    self.chat_page.edit_tick = self.chat_page.edit_tick.wrapping_add(1);
                }
                if self.chat_page.reply.as_deref() == Some(id.as_str()) {
                    self.chat_page.reply = None;
                }
                // gone at once; if the server says no, the messages come again
                let channel = c.channel.clone();
                c.apply(&serde_json::json!({"type": "MessageDelete", "id": id, "channel": channel}), &me);
                if !self.demo {
                    let (tx, api) = (self.tx.clone(), self.api.clone());
                    tokio::spawn(async move {
                        if let Err(e) = api.delete_message(&channel, &id).await {
                            let _ = tx.send(Cmd::Chat(ChatCmd::DeleteFailed(format!("{e:#}"))));
                        }
                    });
                }
            }
            ChatCmd::DeleteFailed(why) => {
                self.show_error(why);
                self.fetch_chat();
            }
            ChatCmd::Draft(text) => {
                if !text.is_empty() && self.chat_page.editing.is_none() {
                    self.say_typing();
                }
                self.ask_bot(&text);
                let hints = self.hints_for(&text);
                self.chat_page.draft = text;
                if hints == self.chat_page.hints {
                    return false;
                }
                self.chat_page.hints = hints;
            }
            ChatCmd::Commands(channel, result) => {
                if self.chat.as_ref().is_none_or(|c| c.channel != channel) {
                    return false;
                }
                match result {
                    Ok(v) => {
                        let bot = self.dm_bot(&channel).map(|(_, name)| name);
                        self.chat_page.commands = commands::parse_list(&v, bot.as_deref());
                        let draft = self.chat_page.draft.clone();
                        // something was written before they came: ask its bot now
                        self.chat_page.auto.key.clear();
                        self.ask_bot(&draft);
                        self.chat_page.hints = self.hints_for(&draft);
                        return true;
                    }
                    // no commands (no bots here, or not allowed): only the app's own
                    Err(e) => log::info!("bot commands: {e:#}"),
                }
                return false;
            }
            ChatCmd::Event(v) => return self.apply_chat_event(&v),
            ChatCmd::Ran(bot, result) => match result {
                Ok(v) => {
                    let id = v["_id"].as_str().unwrap_or_default().to_string();
                    self.chat_page.thinking.push((id, bot, std::time::Instant::now()));
                }
                Err(e) => self.show_error(format!("{bot}: {}", crate::api::interaction_error(&e))),
            },
            ChatCmd::Component(message, id, url) => {
                if !url.is_empty() {
                    return self.handle_chat(ChatCmd::Link(message, url));
                }
                self.use_component(message, id, None);
            }
            ChatCmd::SelectOpen(message, id) => {
                let Some(msg) = self.chat.as_ref().and_then(|c| c.get(&message)) else { return false };
                let Some(sel) = msg.components.iter().find_map(|b| match &b.part {
                    components::Part::Select(s) if s.id == id => Some(s.clone()),
                    _ => None,
                }) else {
                    return false;
                };
                let options = self.select_options(&sel);
                let chosen = options.iter().filter(|o| o.default).map(|o| o.value.clone()).collect();
                let title = if sel.placeholder.is_empty() { "Make a selection".to_string() } else { sel.placeholder.clone() };
                self.chat_page.picker =
                    Some(Picker { message, id, title, options, chosen, min: sel.min, max: sel.max, search: String::new(), field: None });
            }
            ChatCmd::PickerPick(value) => {
                let Some(p) = &mut self.chat_page.picker else { return false };
                if p.max <= 1 {
                    let p = self.chat_page.picker.take().unwrap_or_default();
                    return self.picked(p, vec![value]);
                }
                if let Some(at) = p.chosen.iter().position(|v| *v == value) {
                    p.chosen.remove(at);
                } else if p.chosen.len() < p.max {
                    p.chosen.push(value);
                }
            }
            ChatCmd::PickerSearch(text) => {
                let Some(p) = &mut self.chat_page.picker else { return false };
                p.search = text;
            }
            ChatCmd::PickerConfirm => {
                let Some(p) = self.chat_page.picker.take() else { return false };
                if p.chosen.len() < p.min || p.chosen.len() > p.max {
                    self.chat_page.picker = Some(p);
                    return false;
                }
                let values = p.chosen.clone();
                return self.picked(p, values);
            }
            ChatCmd::PickerClose => {
                if self.chat_page.picker.take().is_none() {
                    return false;
                }
            }
            ChatCmd::Used(key, result) => match result {
                Ok(v) => {
                    let id = v["_id"].as_str().unwrap_or_default().to_string();
                    self.chat_page.pending.push((id, key, std::time::Instant::now()));
                    return false;
                }
                Err(e) => {
                    self.chat_page.busy.remove(&key);
                    self.show_error(crate::api::interaction_error(&e));
                }
            },
            ChatCmd::ModalInput(i, text) => {
                if let Some(f) = self.chat_page.modal.as_mut().and_then(|m| m.fields.get_mut(i)) {
                    f.value = text;
                }
                // typed: the window already shows it
                return false;
            }
            ChatCmd::ModalCheck(i) => {
                let Some(f) = self.chat_page.modal.as_mut().and_then(|m| m.fields.get_mut(i)) else { return false };
                f.checked = !f.checked;
                self.chat_page.modal_tick = self.chat_page.modal_tick.wrapping_add(1);
            }
            ChatCmd::ModalChoose(i) => {
                let Some(f) = self.chat_page.modal.as_ref().and_then(|m| m.fields.get(i)) else { return false };
                let chosen = if f.value.is_empty() { vec![] } else { vec![f.value.clone()] };
                self.chat_page.picker = Some(Picker {
                    title: f.label.clone(),
                    options: f.options.clone(),
                    chosen,
                    min: 1,
                    max: 1,
                    field: Some(i),
                    ..Default::default()
                });
            }
            ChatCmd::ModalSubmit => {
                let Some(m) = &self.chat_page.modal else { return false };
                if self.chat_page.modal_busy {
                    return false;
                }
                if let Some(why) = components::check(m) {
                    self.chat_page.modal_error = why;
                    return true;
                }
                self.chat_page.modal_error.clear();
                self.chat_page.modal_busy = true;
                let tx = self.tx.clone();
                if self.demo {
                    let channel = self.chat_page.modal_channel.clone();
                    let said: Vec<String> = m.fields.iter().filter(|f| f.kind < 2).map(|f| format!("**{}:** {}", f.label, f.value)).collect();
                    tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_millis(500)).await;
                        let _ = tx.send(Cmd::Chat(ChatCmd::ModalSent(Ok(serde_json::json!({})))));
                        let ev = serde_json::json!({"type": "EphemeralMessageCreate", "message": {
                            "_id": chat::nonce(), "channel_id": channel, "author": "b1",
                            "content": format!("Thanks, your report was sent.\n{}", said.join("\n"))}});
                        let _ = tx.send(Cmd::Chat(ChatCmd::Event(ev)));
                    });
                    return true;
                }
                let body = components::submit_body(m, &self.chat_page.modal_channel, &chat::nonce());
                let api = self.api.clone();
                tokio::spawn(async move {
                    let _ = tx.send(Cmd::Chat(ChatCmd::ModalSent(api.interaction(body).await)));
                });
            }
            ChatCmd::ModalClose => {
                self.chat_page.picker = None;
                if self.chat_page.modal.take().is_none() {
                    return false;
                }
            }
            ChatCmd::AutoGo(round, body) => {
                if round != self.chat_page.auto.round {
                    return false;
                }
                let tx = self.tx.clone();
                if self.demo {
                    // the demo bot: maps that match what is typed
                    let typed = body["options"].as_array().into_iter().flatten().find(|o| o["focused"] == true)
                        .and_then(|o| o["value"].as_str()).unwrap_or_default().to_lowercase();
                    let maps = ["Dust II", "Mirage", "Inferno", "Nuke", "Ancient", "Anubis", "Vertigo", "Overpass"];
                    let choices: Vec<serde_json::Value> = maps
                        .iter()
                        .filter(|m| m.to_lowercase().contains(&typed))
                        .map(|m| serde_json::json!({"name": m, "value": m.to_lowercase().replace(' ', "_")}))
                        .collect();
                    let id = format!("demo-{round}");
                    self.chat_page.auto.id = Some(id.clone());
                    tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_millis(300)).await;
                        let ev = serde_json::json!({"type": "InteractionAutocompleteResult", "id": id, "choices": choices});
                        let _ = tx.send(Cmd::Chat(ChatCmd::Event(ev)));
                    });
                    return false;
                }
                let api = self.api.clone();
                tokio::spawn(async move {
                    let _ = tx.send(Cmd::Chat(ChatCmd::AutoSent(round, api.autocomplete(body).await)));
                });
                return false;
            }
            ChatCmd::AutoSent(round, result) => {
                if round != self.chat_page.auto.round {
                    return false;
                }
                match result {
                    Ok(v) if v["choices"].is_array() => self.auto_answer(&v["choices"]),
                    Ok(v) => {
                        self.chat_page.auto.id = v["_id"].as_str().or_else(|| v["id"].as_str()).map(str::to_string);
                        return false;
                    }
                    Err(e) => {
                        log::info!("autocomplete: {e:#}");
                        self.chat_page.auto.since = None;
                        self.chat_page.auto.failed = true;
                        let draft = self.chat_page.draft.clone();
                        self.chat_page.hints = self.hints_for(&draft);
                    }
                }
            }
            ChatCmd::ModalSent(result) => {
                if self.chat_page.modal.is_none() {
                    return false;
                }
                self.chat_page.modal_busy = false;
                match result {
                    Ok(_) => self.chat_page.modal = None,
                    Err(e) => self.chat_page.modal_error = crate::api::interaction_error(&e),
                }
            }
        }
        true
    }

    /// A menu's choice made: into the form, or to the bot
    fn picked(&mut self, p: Picker, values: Vec<String>) -> bool {
        if let Some(i) = p.field {
            if let Some(f) = self.chat_page.modal.as_mut().and_then(|m| m.fields.get_mut(i)) {
                f.value = values.into_iter().next().unwrap_or_default();
                self.chat_page.modal_tick = self.chat_page.modal_tick.wrapping_add(1);
            }
            return true;
        }
        let labels: Vec<String> =
            values.iter().map(|v| p.options.iter().find(|o| o.value == *v).map(|o| o.label.clone()).unwrap_or_else(|| v.clone())).collect();
        let key = use_key(&p.message, &p.id);
        if labels.is_empty() {
            self.chat_page.picked.remove(&key);
        } else {
            self.chat_page.picked.insert(key, labels.join(", "));
        }
        self.use_component(p.message, p.id, Some(values));
        true
    }
}

impl Controller {
    /// Demo: a bot's menu or form open at start (screenshots)
    pub(crate) fn demo_overlay(&mut self, kind: &str) {
        let channel = self.chat.as_ref().map(|c| c.channel.clone()).unwrap_or_default();
        if kind == "form" {
            self.apply_chat_event(&demo_answer(&channel, "demo-form", "report", None));
            return;
        }
        let v = serde_json::json!([{"type": "ActionRow", "components": [
            {"type": "StringSelect", "custom_id": "roles", "placeholder": "Your roles (up to 2)", "max_values": 2, "options": [
                {"label": "Entry", "value": "entry", "description": "First through the door"}, {"label": "Support", "value": "support"},
                {"label": "Sniper", "value": "awp"}, {"label": "IGL", "value": "igl", "description": "Calls the plays"}]},
            {"type": "StringSelect", "custom_id": "map", "placeholder": "Vote for a map", "options": [
                {"label": "Dust", "value": "dust", "description": "Classic, long lanes"}, {"label": "Nuke", "value": "nuke"},
                {"label": "Mirage", "value": "mirage"}, {"label": "Inferno", "value": "inferno"}, {"label": "Ancient", "value": "ancient"},
                {"label": "Anubis", "value": "anubis"}, {"label": "Vertigo", "value": "vertigo"}]}]}]);
        let id = if kind == "maps" { "map" } else { "roles" };
        let Some(sel) = components::find_select(&v, id) else { return };
        let chosen = if id == "roles" { vec!["entry".to_string()] } else { Vec::new() };
        self.chat_page.picker = Some(Picker {
            message: "demo".into(),
            id: sel.id.clone(),
            title: sel.placeholder.clone(),
            options: sel.options.clone(),
            chosen,
            min: sel.min,
            max: sel.max,
            ..Default::default()
        });
    }
}

/// The open menu, filtered by its search
fn picker_view(p: &Picker) -> PickerView {
    let q = p.search.trim().to_lowercase();
    let items = p
        .options
        .iter()
        .filter(|o| q.is_empty() || o.label.to_lowercase().contains(&q) || o.description.to_lowercase().contains(&q))
        .take(100)
        .map(|o| PickItem {
            value: o.value.clone().into(),
            label: o.label.clone().into(),
            detail: o.description.clone().into(),
            chosen: p.chosen.contains(&o.value),
        })
        .collect();
    let multi = p.max > 1;
    PickerView {
        title: p.title.clone(),
        multi,
        note: if multi { format!("{} of {} selected", p.chosen.len(), p.max) } else { String::new() },
        search: p.options.len() > 6,
        items,
        can_confirm: p.chosen.len() >= p.min && p.chosen.len() <= p.max,
    }
}

/// The demo bot's answer to a button or menu
fn demo_answer(channel: &str, interaction: &str, id: &str, values: Option<&[String]>) -> serde_json::Value {
    if id == "report" {
        return serde_json::json!({"type": "InteractionModal", "id": interaction, "channel_id": channel, "modal": {
            "custom_id": "report_form", "title": "Report a player", "components": [
                {"type": "Field", "label": "Player", "component": {"type": "TextInput", "custom_id": "who", "style": "Short", "placeholder": "Their name"}},
                {"type": "Field", "label": "What happened", "description": "A few words are enough.",
                 "component": {"type": "TextInput", "custom_id": "why", "style": "Paragraph", "max_length": 500}},
                {"type": "Field", "label": "Where", "component": {"type": "RadioGroup", "custom_id": "where", "options": [
                    {"label": "In a match", "value": "match"}, {"label": "In voice", "value": "voice"}, {"label": "In chat", "value": "chat"}]}},
                {"type": "Field", "label": "I have a clip of it", "component": {"type": "Checkbox", "custom_id": "clip", "required": false}}]}});
    }
    let text = match values {
        Some(v) if !v.is_empty() => format!("You picked **{}**.", v.join(", ")),
        Some(_) => "You cleared your pick.".to_string(),
        None => format!("You pressed **{id}**. Only you can see this answer."),
    };
    serde_json::json!({"type": "EphemeralMessageCreate", "message": {
        "_id": chat::nonce(), "interaction_id": interaction, "channel_id": channel, "author": "b1", "content": text}})
}

/// The demo server's bot and its commands
fn demo_commands() -> serde_json::Value {
    serde_json::json!({
        "applications": [{"_id": "b1", "username": "haris", "display_name": "Haris"}],
        "commands": [
            {"_id": "dc1", "application_id": "b1", "type": "ChatInput", "name": "lfg", "version": "1",
             "description": "Find players for a game",
             "options": [{"type": "String", "name": "game", "required": true}, {"type": "Integer", "name": "players"}]},
            {"_id": "dc2", "application_id": "b1", "type": "ChatInput", "name": "poll", "version": "1",
             "description": "Ask the room a question",
             "options": [{"type": "String", "name": "question", "required": true}]},
            {"_id": "dc3", "application_id": "b1", "type": "ChatInput", "name": "roll", "version": "1",
             "description": "Roll a die", "options": [{"type": "Integer", "name": "sides", "description": "How many sides"}]},
            {"_id": "dc4", "application_id": "b1", "type": "ChatInput", "name": "match", "version": "1",
             "description": "Start a match in the room",
             "options": [
                {"type": "String", "name": "mode", "description": "How to play", "required": true,
                 "choices": [{"name": "Ranked", "value": "ranked"}, {"name": "Casual", "value": "casual"}, {"name": "Custom", "value": "custom"}]},
                {"type": "String", "name": "map", "description": "Which map", "autocomplete": true},
                {"type": "User", "name": "rival", "description": "Who you play against"},
                {"type": "Boolean", "name": "private", "description": "Only invited people"}]}
        ]
    })
}

/// Sample messages for ZRZUR_DEMO (made-up people, codes and pictures),
/// newest first as the server sends them, and the members (nicknames, roles)
fn demo_messages(channel: &str) -> (Vec<serde_json::Value>, HashMap<String, chat::Member>) {
    let now = format::now_ms() as u64;
    let id = |mins: u64, n: u64| chat::id_at(now - mins * 60_000, n);
    let first = id(26 * 60 + 3, 1);
    let code = id(12, 4);
    let list = vec![
        serde_json::json!({"_id": first, "channel": channel, "author": "u2", "content": "مين جاهز لسهرة الليلة؟ 🎮"}),
        serde_json::json!({"_id": id(26 * 60, 2), "channel": channel, "author": "u4",
            "content": "**Patch notes** are out: https://zrzur.com/blog\n> ranked resets on Friday",
            "reactions": {"🔥": ["u2", "u3"], "👍": ["u1"]}}),
        serde_json::json!({"_id": id(38, 3), "channel": channel, "author": "u1", "system": {"type": "user_joined", "id": "u6"}}),
        serde_json::json!({"_id": code, "channel": channel, "author": "u3", "content": "server code: `7731-ZQX` — ||the password is zrzur||"}),
        serde_json::json!({"_id": id(11, 5), "channel": channel, "author": "u6", "content": "joining now, lobby ID 448 120 977",
            "replies": [code]}),
        serde_json::json!({"_id": id(10, 6), "channel": channel, "author": "u6", "content": "map vote is in #general, ping me when you start",
            "mentions": ["u1"]}),
        serde_json::json!({"_id": id(3, 7), "channel": channel, "author": "u5", "content": "تمام، أنا بالروم — *خمس دقائق* وبكون معكم",
            "reactions": {"❤️": ["u1", "u2", "u3"]}}),
        serde_json::json!({"_id": id(2, 9), "channel": channel, "author": "b1", "content": "", "components": [
            {"type": "Container", "accent": "#55DCC8", "components": [
                {"type": "Text", "content": "**Ranked 5v5 is ready**
Lobby fills in 2 minutes. Pick your side and map."},
                {"type": "Separator"},
                {"type": "ActionRow", "components": [
                    {"type": "Button", "style": "Success", "label": "Join", "custom_id": "join"},
                    {"type": "Button", "style": "Secondary", "label": "Spectate", "custom_id": "spectate"},
                    {"type": "Button", "style": "Danger", "label": "Report", "custom_id": "report"},
                    {"type": "Button", "style": "Link", "label": "Rules", "url": "https://zrzur.com"}]}]},
            {"type": "ActionRow", "components": [
                {"type": "StringSelect", "custom_id": "map", "placeholder": "Vote for a map", "options": [
                    {"label": "Dust", "value": "dust", "description": "Classic, long lanes"},
                    {"label": "Nuke", "value": "nuke", "description": "Two floors"},
                    {"label": "Mirage", "value": "mirage"}, {"label": "Inferno", "value": "inferno"},
                    {"label": "Ancient", "value": "ancient"}, {"label": "Anubis", "value": "anubis"},
                    {"label": "Vertigo", "value": "vertigo"}]}]},
            {"type": "ActionRow", "components": [
                {"type": "StringSelect", "custom_id": "roles", "placeholder": "Your roles (up to 2)", "min_values": 1, "max_values": 2, "options": [
                    {"label": "Entry", "value": "entry"}, {"label": "Support", "value": "support"},
                    {"label": "Sniper", "value": "awp"}, {"label": "IGL", "value": "igl"}]}]}]}),
        serde_json::json!({"_id": id(1, 8), "channel": channel, "author": "u2", "content": "🎉🎉"}),
    ];
    let members = [
        ("u2", chat::Member { nickname: Some("سامر | Samer".into()), avatar: None, roles: vec!["r1".into()] }),
        ("u4", chat::Member { nickname: None, avatar: None, roles: vec!["r2".into()] }),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect();
    let mut list = list;
    list.reverse();
    (list, members)
}

thread_local! {
    /// The rows the window shows and the data each was made from (UI thread)
    static ROWS: RefCell<HashMap<String, (LineData, ChatLine)>> = RefCell::new(HashMap::new());
}

fn styled(md: &str) -> slint::StyledText {
    slint::StyledText::from_markdown(md).unwrap_or_else(|e| {
        log::debug!("chat markdown not drawn ({e})");
        slint::StyledText::from_plain_text(md)
    })
}

fn row(l: &LineData) -> ChatLine {
    let r = l.reply.clone().unwrap_or_default();
    let embeds: Vec<ChatEmbed> = l
        .embeds
        .iter()
        .map(|e| ChatEmbed {
            site: e.site.clone().into(),
            title: e.title.clone().into(),
            has_description: !e.description.is_empty(),
            description: styled(&e.description),
            has_colour: e.colour.is_some(),
            colour: e.colour.unwrap_or_default(),
            url: e.url.clone().into(),
            pic: e.pic,
            w: e.w,
            h: e.h,
            large: e.large,
            video: e.video,
        })
        .collect();
    ChatLine {
        kind: l.kind,
        id: l.id.clone().into(),
        head: l.head,
        author: l.author.clone().into(),
        initial: l.initial.clone().into(),
        tint: l.tint,
        name_color: l.name_color,
        pic: l.pic,
        bot: l.bot,
        time: l.time.clone().into(),
        clock: l.clock.clone().into(),
        has_body: !l.md.trim().is_empty(),
        body: styled(&l.md),
        plain: l.plain.clone().into(),
        rtl: l.rtl,
        big: l.big,
        edited: l.edited,
        sending: l.sending,
        failed: l.failed,
        mentioned: l.mentioned,
        mine: l.mine,
        ephemeral: l.ephemeral,
        reply: l.reply.is_some(),
        reply_id: r.id.into(),
        reply_author: r.author.into(),
        reply_color: r.color,
        reply_tint: r.tint,
        reply_initial: r.initial.into(),
        reply_pic: r.pic,
        reply_text: r.text.into(),
        reply_missing: r.missing,
        files: ModelRc::new(VecModel::from(l.files.clone())),
        embeds: ModelRc::new(VecModel::from(embeds)),
        reacts: ModelRc::new(VecModel::from(l.reacts.clone())),
        blocks: ModelRc::new(VecModel::from(
            l.blocks
                .iter()
                .map(|b| ChatBlock {
                    kind: b.kind,
                    text: if b.kind == 1 { styled(&b.md) } else { Default::default() },
                    buttons: ModelRc::new(VecModel::from(b.buttons.clone())),
                    select_id: b.select_id.clone().into(),
                    select_text: b.select_text.clone().into(),
                    select_chosen: b.select_chosen,
                    disabled: b.disabled,
                    busy: b.busy,
                    boxed: b.boxed,
                    top: b.top,
                    bottom: b.bottom,
                    has_accent: b.accent.is_some(),
                    accent: b.accent.unwrap_or_default(),
                })
                .collect::<Vec<_>>(),
        )),
        sys_icon: l.sys_icon,
        sys_tone: l.sys_tone,
        label: l.label.clone().into(),
    }
}

/// The chat in the window: properties, and the rows changed in place
/// (a new message is one row added, not the list made again)
pub fn apply(ui: &AppWindow, v: ChatView) {
    SCALE.store(ui.window().scale_factor().to_bits(), Ordering::Relaxed);
    ui.set_chat_shown(v.shown);
    ui.set_chat_page(v.open);
    ui.set_chat_title(v.title.into());
    ui.set_chat_subtitle(v.subtitle.into());
    ui.set_chat_kind(v.kind);
    ui.set_chat_note(v.note.into());
    ui.set_chat_can_send(v.can_send);
    ui.set_chat_can_react(v.can_react);
    ui.set_chat_placeholder(v.placeholder.into());
    ui.set_chat_unread(v.unread);
    ui.set_chat_preview(v.preview.into());
    ui.set_chat_preview_rtl(v.preview_rtl);
    ui.set_chat_replying(v.replying.into());
    ui.set_chat_can_manage(v.can_manage);
    ui.set_chat_editing(v.editing.into());
    ui.set_chat_typing(v.typing.into());
    let bar = v.hints.bar.clone().unwrap_or_default();
    ui.set_chat_bar_shown(v.hints.bar.is_some());
    ui.set_chat_bar_command(bar.command.into());
    ui.set_chat_bar_bot(bar.bot.into());
    ui.set_chat_bar_info(bar.info.into());
    let chip = |c: &commands::Chip| CommandChip {
        name: c.name.clone().into(),
        required: c.required,
        filled: c.filled,
        active: c.active,
        insert: c.insert.clone().into(),
    };
    let needed: Vec<CommandChip> = bar.chips.iter().filter(|c| c.required).map(chip).collect();
    let optional: Vec<CommandChip> = bar.chips.iter().filter(|c| !c.required).map(chip).collect();
    // the same chips stay (a new list each time would rebuild them on
    // every update of the window, many a second in a call)
    let same = |m: ModelRc<CommandChip>, new: &[CommandChip]| {
        m.row_count() == new.len() && new.iter().enumerate().all(|(i, c)| m.row_data(i).as_ref() == Some(c))
    };
    if !same(ui.get_chat_bar_required(), &needed) {
        ui.set_chat_bar_required(ModelRc::new(VecModel::from(needed)));
    }
    if !same(ui.get_chat_bar_optional(), &optional) {
        ui.set_chat_bar_optional(ModelRc::new(VecModel::from(optional)));
    }
    ui.set_chat_hints_title(v.hints.title.into());
    ui.set_chat_hints_enter(v.hints.enter_takes);
    let hints: Vec<CommandHint> = v
        .hints
        .list
        .into_iter()
        .map(|h| CommandHint {
            title: h.title.into(),
            detail: h.detail.into(),
            side: h.side.into(),
            insert: h.insert.into(),
        })
        .collect();
    let shown = ui.get_chat_hints();
    match shown.as_any().downcast_ref::<VecModel<CommandHint>>() {
        Some(m) if m.row_count() == hints.len() && m.iter().zip(&hints).all(|(a, b)| a == *b) => {}
        Some(m) => {
            m.set_vec(hints);
            ui.set_chat_hint_index(0);
        }
        None => {
            ui.set_chat_hints(ModelRc::new(VecModel::from(hints)));
            ui.set_chat_hint_index(0);
        }
    }
    // the words first: the count moving makes the composer take them
    if ui.get_chat_edit_tick() != v.edit_tick {
        ui.set_chat_edit_text(v.edit_text.into());
        ui.set_chat_edit_tick(v.edit_tick);
    }
    let quick = ui.get_chat_quick();
    if let Some(q) = quick.as_any().downcast_ref::<VecModel<ChatReact>>() {
        if q.row_count() != v.quick.len() || q.iter().zip(&v.quick).any(|(a, b)| a != *b) {
            q.set_vec(v.quick);
        }
    }
    apply_overlays(ui, v.picker, v.modal);
    let lines = ui.get_chat_lines();
    let Some(model) = lines.as_any().downcast_ref::<VecModel<ChatLine>>() else { return };
    ROWS.with(|rows| {
        let mut rows = rows.borrow_mut();
        let key = |l: &LineData| format!("{}:{}", l.kind, l.id);
        let wanted: HashSet<String> = v.lines.iter().map(key).collect();
        // rows that went (oldest dropped, a message deleted)
        for i in (0..model.row_count()).rev() {
            let Some(r) = model.row_data(i) else { continue };
            let k = format!("{}:{}", r.kind, r.id);
            if !wanted.contains(&k) {
                model.remove(i);
                rows.remove(&k);
            }
        }
        for (i, l) in v.lines.iter().enumerate() {
            let k = key(l);
            let made = match rows.get(&k) {
                Some((data, line)) if data == l => line.clone(),
                _ => {
                    let line = row(l);
                    rows.insert(k.clone(), (l.clone(), line.clone()));
                    line
                }
            };
            let here = model.row_data(i).map(|r| format!("{}:{}", r.kind, r.id));
            match here {
                Some(h) if h == k => {
                    if model.row_data(i).as_ref() != Some(&made) {
                        model.set_row_data(i, made);
                    }
                }
                Some(_) => model.insert(i, made),
                None => model.push(made),
            }
        }
        // anything past the end (a row moved): dropped
        while model.row_count() > v.lines.len() {
            model.remove(model.row_count() - 1);
        }
        if v.lines.is_empty() {
            rows.clear();
        }
    });
}

thread_local! {
    /// The form's tick last drawn: its fields are made again only when it
    /// moves (never while typing, which would reset the cursor)
    static MODAL_TICK: RefCell<Option<u32>> = const { RefCell::new(None) };
}

/// A bot's open menu and form
fn apply_overlays(ui: &AppWindow, picker: Option<PickerView>, modal: Option<ModalView>) {
    ui.set_chat_picker_open(picker.is_some());
    if let Some(p) = picker {
        ui.set_chat_picker_title(p.title.into());
        ui.set_chat_picker_multi(p.multi);
        ui.set_chat_picker_note(p.note.into());
        ui.set_chat_picker_search_shown(p.search);
        ui.set_chat_picker_can_confirm(p.can_confirm);
        let old = ui.get_chat_picker_items();
        if old.row_count() != p.items.len() || old.iter().zip(&p.items).any(|(a, b)| a != *b) {
            ui.set_chat_picker_items(ModelRc::new(VecModel::from(p.items)));
        }
    }
    ui.set_chat_modal_open(modal.is_some());
    match modal {
        Some(m) => {
            ui.set_chat_modal_title(m.title.into());
            ui.set_chat_modal_error(m.error.into());
            ui.set_chat_modal_busy(m.busy);
            MODAL_TICK.with(|t| {
                if *t.borrow() != Some(m.tick) {
                    *t.borrow_mut() = Some(m.tick);
                    ui.set_chat_modal_fields(ModelRc::new(VecModel::from(m.fields)));
                }
            });
        }
        None => MODAL_TICK.with(|t| *t.borrow_mut() = None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emoji_only_messages_are_large() {
        assert!(emoji_only("🎉🎉"));
        assert!(emoji_only(" 👍🏽 ❤️ "));
        assert!(emoji_only("👨‍👩‍👧"));
        assert!(!emoji_only("gg 🎉"));
        assert!(!emoji_only(""));
        assert!(!emoji_only("123"));
    }

    #[test]
    fn twemoji_names_like_the_web_app() {
        assert_eq!(twemoji_urls("🔥"), vec![format!("{TWEMOJI}/1f525.svg")]);
        assert_eq!(twemoji_urls("❤️"), vec![format!("{TWEMOJI}/2764-fe0f.svg"), format!("{TWEMOJI}/2764.svg")]);
    }

    #[test]
    fn colours_from_roles() {
        assert_eq!(colour("#55dcc8"), Some(Color::from_rgb_u8(0x55, 0xDC, 0xC8)));
        assert_eq!(colour("linear-gradient(#f00, #00f)"), Some(Color::from_rgb_u8(255, 0, 0)));
        assert_eq!(colour("red"), None);
    }

    #[test]
    fn demo_chat_reads_like_a_real_one() {
        let (list, members) = demo_messages("t1");
        let mut c = chat::Chat::new("t1".into());
        c.members = members;
        c.history(&list);
        assert_eq!(c.messages.len(), list.len());
        assert!(c.messages.iter().any(|m| !m.replies.is_empty()));
        assert!(c.messages.iter().any(|m| m.system.is_some()));
        assert_eq!(c.members["u2"].roles, vec!["r1".to_string()]);
    }
}
