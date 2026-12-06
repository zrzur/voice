//! The chat page (proposal 0004): the chat of the call drawn the way the
//! Zrzur app draws a channel. Names in their role colours, pictures,
//! replies, files and pictures, link previews, reactions, day lines, the
//! "New" line, system messages; a composer that answers and sends.
//!
//! The controller builds plain data here (`LineData`, it crosses threads);
//! the window turns it into Slint rows on its own thread (`apply`), only
//! for the rows that changed.

use crate::chat::{self, FileKind, Sending};
use crate::format::{self, Names};
use crate::model::ChannelKind;
use crate::{api, perms, pictures, set_image, set_picture, AppWindow, Cmd, Controller};
use crate::{ChatEmbed, ChatFile, ChatLine, ChatReact};
use slint::{Color, ComponentHandle, Model as _, ModelRc, VecModel};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::Duration;

/// The widest a picture in a message is drawn (the web app's 420)
const MEDIA_MAX: f32 = 420.0;
/// A link preview's small picture, beside its words
const THUMB: f32 = 64.0;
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
}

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
    pub reply: Option<ReplyData>,
    pub files: Vec<ChatFile>,
    pub embeds: Vec<EmbedData>,
    pub reacts: Vec<ChatReact>,
    pub sys_icon: i32,
    pub sys_tone: i32,
    pub label: String,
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
        let slot = pics.len() as i32;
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
            self.chat_picture(format!("emoji/{emoji}"), vec![format!("{}/emojis/{emoji}", cfg.files)], Make::Emoji)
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
            self.picture(format!("avatars/{f}"), format!("{}/avatars/{f}", cfg.files), pictures::Shape::Circle)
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

        let mut view = ChatView {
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
                            pic = self.media(&f.id, format!("{}/{}/{}", cfg.files, f.tag, f.id), w, h, 10.0);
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
                reply,
                files,
                embeds,
                reacts,
                ..Default::default()
            });
        }
        view.lines = lines;
        view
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
        let applied = c.apply(v, &self.model.me);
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
                if !self.chat_page.open && !blocked {
                    if let (Some(c), Some(id)) = (&mut self.chat, v["_id"].as_str()) {
                        c.mark_unread(id);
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
                let Some(c) = &mut self.chat else { return false };
                if text.is_empty() {
                    return false;
                }
                if text.chars().count() > chat::MAX_LEN {
                    self.show_error(format!("A message can be up to {} characters.", chat::MAX_LEN));
                    return true;
                }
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
                self.chat_page.minute = format::now_ms() / 60_000;
            }
            ChatCmd::Back => self.leave_chat_page(),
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
        }
        true
    }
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
    let quick = ui.get_chat_quick();
    if let Some(q) = quick.as_any().downcast_ref::<VecModel<ChatReact>>() {
        if q.row_count() != v.quick.len() || q.iter().zip(&v.quick).any(|(a, b)| a != *b) {
            q.set_vec(v.quick);
        }
    }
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
