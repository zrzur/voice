//! The chat beside the voice room (proposal 0004): the last messages of one
//! channel, what you are sending, and live changes from the events socket.
//!
//! Which channel: the voice room's own messages, or the text channel the
//! server owner linked to the room (`voice.chat`); in a DM or group call the
//! conversation itself (see `Model::chat_for`).
//!
//! Messages keep what the Zrzur app shows of them: text, replies, files,
//! link previews, reactions, the name a bot posts under.

use serde_json::Value;
use std::collections::HashMap;

/// Messages kept (older ones are in the Zrzur app)
pub const KEEP: usize = 100;
/// Asked for when the chat opens
pub const HISTORY: u32 = 50;
/// The server's limit for one message
pub const MAX_LEN: usize = 2000;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Sending {
    /// On the server
    Sent,
    /// Sent, no answer yet
    Waiting,
    /// Refused or no connection: can be sent again
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FileKind {
    Image,
    Video,
    Audio,
    Text,
    Other,
}

/// A file sent with a message (`File` on the server)
#[derive(Clone, Debug, PartialEq)]
pub struct File {
    pub id: String,
    /// The bucket: "attachments" for messages
    pub tag: String,
    pub name: String,
    pub size: u64,
    pub kind: FileKind,
    /// Pictures and videos: their size in pixels (0: not known)
    pub width: u32,
    pub height: u32,
}

/// A picture in a link preview, on another site (fetched through Zrzur's
/// own link proxy, never from that site)
#[derive(Clone, Debug, PartialEq)]
pub struct Media {
    pub url: String,
    pub width: u32,
    pub height: u32,
    /// Shown big under the text, not as a small picture beside it
    pub large: bool,
}

/// A link preview, a picture or video link, or a bot's card
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Embed {
    pub url: Option<String>,
    pub site: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    /// `#rrggbb` (or any CSS colour: only plain hex is used)
    pub colour: Option<String>,
    pub image: Option<Media>,
    /// A video link: shown as its picture, opened in the browser
    pub video: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Reaction {
    /// A Unicode emoji, or a server emoji's id
    pub emoji: String,
    pub users: Vec<String>,
}

/// A bot or bridge posting under another name and picture
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Masquerade {
    pub name: Option<String>,
    pub avatar: Option<String>,
    pub colour: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Message {
    /// The server's id; for one not sent yet, its nonce
    pub id: String,
    /// What this app sent it with (`Idempotency-Key`): the server hands it
    /// back in the message, so the copy on its way becomes the real one
    pub nonce: Option<String>,
    pub author: String,
    pub masquerade: Option<Masquerade>,
    pub content: String,
    pub files: Vec<File>,
    pub embeds: Vec<Embed>,
    /// A bot's buttons, menus and cards under it
    pub components: Vec<crate::components::Block>,
    pub reactions: Vec<Reaction>,
    /// The messages this one answers
    pub replies: Vec<String>,
    /// People and roles named in it (for the "mentions you" mark)
    pub mentions: Vec<String>,
    pub role_mentions: Vec<String>,
    /// A system message ("joined", "started a call"): its raw form
    pub system: Option<Value>,
    pub edited: bool,
    pub sending: Sending,
    /// A bot's answer only you see (it lives here only, until you go)
    pub ephemeral: bool,
}

/// What a server knows of a member: the name and picture they use there,
/// and their roles (for the name's colour)
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Member {
    pub nickname: Option<String>,
    pub avatar: Option<String>,
    pub roles: Vec<String>,
}

/// Whether the chat could be read
#[derive(Clone, Debug, PartialEq)]
pub enum Load {
    Loading,
    Ready,
    /// The history could not be fetched (live messages still come)
    Failed(String),
}

#[derive(Clone, Debug)]
pub struct Chat {
    pub channel: String,
    pub messages: Vec<Message>,
    pub load: Load,
    /// Messages from others that came while the chat was not on screen
    pub unread: u32,
    /// The first of those (the "New" line goes before it)
    pub first_unread: Option<String>,
    /// Members of the chat's server, by user id
    pub members: HashMap<String, Member>,
}

/// What an event did to the chat
#[derive(Debug, PartialEq)]
pub enum Applied {
    /// Not about this chat
    None,
    Changed,
    /// A new message (not yours)
    New,
}

fn text(v: &Value) -> Option<String> {
    v.as_str().filter(|s| !s.is_empty()).map(str::to_string)
}

fn list(v: &Value) -> Vec<String> {
    v.as_array().into_iter().flatten().filter_map(|x| x.as_str().map(str::to_string)).collect()
}

fn size(v: &Value) -> u32 {
    v.as_u64().map(|n| n.min(u32::MAX as u64) as u32).unwrap_or(0)
}

pub fn parse_file(v: &Value) -> Option<File> {
    let meta = &v["metadata"];
    let kind = match meta["type"].as_str().unwrap_or_default() {
        "Image" => FileKind::Image,
        "Video" => FileKind::Video,
        "Audio" => FileKind::Audio,
        "Text" => FileKind::Text,
        _ => FileKind::Other,
    };
    Some(File {
        id: v["_id"].as_str()?.to_string(),
        tag: v["tag"].as_str().unwrap_or("attachments").to_string(),
        name: v["filename"].as_str().unwrap_or("file").to_string(),
        size: v["size"].as_u64().unwrap_or(0),
        kind,
        width: size(&meta["width"]),
        height: size(&meta["height"]),
    })
}

fn parse_media(v: &Value) -> Option<Media> {
    Some(Media {
        url: v["url"].as_str()?.to_string(),
        width: size(&v["width"]),
        height: size(&v["height"]),
        large: v["size"].as_str() == Some("Large"),
    })
}

pub fn parse_embed(v: &Value) -> Option<Embed> {
    match v["type"].as_str()? {
        "Website" => {
            let video = v["video"].is_object() || v["special"]["type"].as_str().is_some_and(|t| t != "None");
            let e = Embed {
                url: text(&v["url"]),
                site: text(&v["site_name"]),
                title: text(&v["title"]),
                description: text(&v["description"]),
                colour: text(&v["colour"]),
                image: parse_media(&v["image"]),
                video,
            };
            // a link with nothing to show
            (e.title.is_some() || e.description.is_some() || e.image.is_some()).then_some(e)
        }
        "Text" => Some(Embed {
            url: text(&v["url"]),
            site: None,
            title: text(&v["title"]),
            description: text(&v["description"]),
            colour: text(&v["colour"]),
            image: None,
            video: false,
        }),
        "Image" => Some(Embed {
            url: text(&v["url"]),
            image: parse_media(v).map(|m| Media { large: true, ..m }),
            ..Default::default()
        }),
        "Video" => Some(Embed { url: text(&v["url"]), image: None, video: true, ..Default::default() }),
        _ => None,
    }
}

fn parse_embeds(v: &Value) -> Vec<Embed> {
    v.as_array().into_iter().flatten().filter_map(parse_embed).collect()
}

fn parse_files(v: &Value) -> Vec<File> {
    v.as_array().into_iter().flatten().filter_map(parse_file).collect()
}

fn parse_reactions(v: &Value) -> Vec<Reaction> {
    v.as_object()
        .into_iter()
        .flatten()
        .map(|(emoji, users)| Reaction { emoji: emoji.clone(), users: list(users) })
        .filter(|r| !r.users.is_empty())
        .collect()
}

pub fn parse(v: &Value) -> Option<Message> {
    let id = v["_id"].as_str()?.to_string();
    let masquerade = v["masquerade"].is_object().then(|| Masquerade {
        name: text(&v["masquerade"]["name"]),
        avatar: text(&v["masquerade"]["avatar"]),
        colour: text(&v["masquerade"]["colour"]),
    });
    // a list of ids, or of { id, mention }
    let replies = v["replies"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| r.as_str().or_else(|| r["id"].as_str()).map(str::to_string));
    Some(Message {
        id,
        nonce: v["nonce"].as_str().map(str::to_string),
        author: v["author"].as_str().unwrap_or_default().to_string(),
        masquerade,
        content: v["content"].as_str().unwrap_or_default().to_string(),
        files: parse_files(&v["attachments"]),
        embeds: parse_embeds(&v["embeds"]),
        components: crate::components::parse(&v["components"]),
        reactions: parse_reactions(&v["reactions"]),
        replies: replies.collect(),
        mentions: list(&v["mentions"]),
        role_mentions: list(&v["role_mentions"]),
        system: v.get("system").filter(|s| s.is_object()).cloned(),
        edited: v["edited"].is_string(),
        sending: Sending::Sent,
        ephemeral: v["ephemeral"].as_bool().unwrap_or(false),
    })
}

pub fn parse_member(v: &Value) -> Member {
    Member {
        nickname: text(&v["nickname"]),
        avatar: v["avatar"]["_id"].as_str().map(str::to_string),
        roles: list(&v["roles"]),
    }
}

impl Chat {
    pub fn new(channel: String) -> Self {
        Self { channel, messages: Vec::new(), load: Load::Loading, unread: 0, first_unread: None, members: HashMap::new() }
    }

    /// The history as the server sends it (newest first), merged with what
    /// came live meanwhile and what is still being sent
    pub fn history(&mut self, list: &[Value]) {
        let mut merged: Vec<Message> = list.iter().filter_map(parse).collect();
        for m in self.messages.drain(..) {
            let known = merged.iter().any(|h| h.id == m.id || (m.nonce.is_some() && h.nonce == m.nonce));
            if !known {
                merged.push(m);
            }
        }
        // ids are ULIDs: in time order; yours still on their way go last
        merged.sort_by(|a, b| {
            (a.sending != Sending::Sent).cmp(&(b.sending != Sending::Sent)).then_with(|| a.id.cmp(&b.id))
        });
        self.messages = merged;
        self.load = Load::Ready;
        self.trim();
    }

    fn trim(&mut self) {
        while self.messages.len() > KEEP {
            // the oldest that is on the server; never one still being sent
            match self.messages.iter().position(|m| m.sending == Sending::Sent) {
                Some(i) => {
                    self.messages.remove(i);
                }
                None => break,
            }
        }
    }

    pub fn find(&mut self, id: &str) -> Option<&mut Message> {
        self.messages.iter_mut().find(|m| m.id == id)
    }

    /// One event from the socket. `me`: your user id.
    pub fn apply(&mut self, v: &Value, me: &str) -> Applied {
        let here = |key: &str| v[key].as_str() == Some(self.channel.as_str());
        match v["type"].as_str().unwrap_or_default() {
            "Message" if here("channel") => {
                let Some(m) = parse(v) else { return Applied::None };
                // your own, sent from here: it takes the place of the copy
                // on its way (sent or failed: the server has it now)
                if let Some(at) = m.nonce.as_ref().and_then(|n| {
                    self.messages.iter().position(|x| x.nonce.as_ref() == Some(n) && x.sending != Sending::Sent)
                }) {
                    self.messages.remove(at);
                }
                if self.messages.iter().any(|x| x.id == m.id) {
                    return Applied::None;
                }
                let new = m.author != me && m.system.is_none();
                // before the ones still being sent
                let at = self.messages.iter().position(|x| x.sending != Sending::Sent).unwrap_or(self.messages.len());
                self.messages.insert(at, m);
                self.trim();
                if new {
                    Applied::New
                } else {
                    Applied::Changed
                }
            }
            "MessageUpdate" if here("channel") => {
                let id = v["id"].as_str().unwrap_or_default();
                let Some(m) = self.find(id) else { return Applied::None };
                let data = &v["data"];
                if let Some(c) = data["content"].as_str() {
                    m.content = c.to_string();
                }
                if data["edited"].is_string() {
                    m.edited = true;
                }
                if data.get("attachments").is_some() {
                    m.files = parse_files(&data["attachments"]);
                }
                if data.get("embeds").is_some() {
                    m.embeds = parse_embeds(&data["embeds"]);
                }
                if data.get("reactions").is_some() {
                    m.reactions = parse_reactions(&data["reactions"]);
                }
                if data.get("components").is_some() {
                    m.components = crate::components::parse(&data["components"]);
                }
                for field in v["clear"].as_array().into_iter().flatten().filter_map(|f| f.as_str()) {
                    match field {
                        "Embeds" => m.embeds.clear(),
                        "Components" => m.components.clear(),
                        "Content" => m.content.clear(),
                        _ => {}
                    }
                }
                Applied::Changed
            }
            // link previews, made after the message was sent
            "MessageAppend" if here("channel") => {
                let id = v["id"].as_str().unwrap_or_default();
                let Some(m) = self.find(id) else { return Applied::None };
                m.embeds.extend(parse_embeds(&v["append"]["embeds"]));
                Applied::Changed
            }
            "MessageReact" if here("channel_id") => {
                let (id, user, emoji) = (v["id"].as_str(), v["user_id"].as_str(), v["emoji_id"].as_str());
                let (Some(id), Some(user), Some(emoji)) = (id, user, emoji) else { return Applied::None };
                let Some(m) = self.find(id) else { return Applied::None };
                match m.reactions.iter_mut().find(|r| r.emoji == emoji) {
                    Some(r) if r.users.iter().any(|u| u == user) => return Applied::None,
                    Some(r) => r.users.push(user.to_string()),
                    None => m.reactions.push(Reaction { emoji: emoji.to_string(), users: vec![user.to_string()] }),
                }
                Applied::Changed
            }
            "MessageUnreact" if here("channel_id") => {
                let (id, user, emoji) = (v["id"].as_str(), v["user_id"].as_str(), v["emoji_id"].as_str());
                let (Some(id), Some(user), Some(emoji)) = (id, user, emoji) else { return Applied::None };
                let Some(m) = self.find(id) else { return Applied::None };
                if let Some(r) = m.reactions.iter_mut().find(|r| r.emoji == emoji) {
                    r.users.retain(|u| u != user);
                }
                m.reactions.retain(|r| !r.users.is_empty());
                Applied::Changed
            }
            "MessageRemoveReaction" if here("channel_id") => {
                let (id, emoji) = (v["id"].as_str().unwrap_or_default(), v["emoji_id"].as_str().unwrap_or_default());
                let Some(m) = self.find(id) else { return Applied::None };
                m.reactions.retain(|r| r.emoji != emoji);
                Applied::Changed
            }
            "MessageDelete" if here("channel") => {
                let id = v["id"].as_str().unwrap_or_default();
                let before = self.messages.len();
                self.messages.retain(|m| m.id != id);
                if self.messages.len() == before {
                    Applied::None
                } else {
                    Applied::Changed
                }
            }
            "BulkMessageDelete" if here("channel") => {
                let ids: Vec<&str> = v["ids"].as_array().into_iter().flatten().filter_map(|i| i.as_str()).collect();
                let before = self.messages.len();
                self.messages.retain(|m| !ids.contains(&m.id.as_str()));
                if self.messages.len() == before {
                    Applied::None
                } else {
                    Applied::Changed
                }
            }
            _ => Applied::None,
        }
    }

    /// A message from someone else while the chat was not on screen
    pub fn mark_unread(&mut self, id: &str) {
        self.unread += 1;
        if self.first_unread.is_none() {
            self.first_unread = Some(id.to_string());
        }
    }

    /// The chat is on screen: nothing unread any more (the "New" line stays
    /// while you read, as in the Zrzur app)
    pub fn seen(&mut self) {
        self.unread = 0;
    }

    /// Your message, shown at once, while it goes to the server
    pub fn push_pending(&mut self, nonce: &str, author: &str, content: &str, reply: Option<&str>) {
        self.messages.push(Message {
            id: nonce.to_string(),
            nonce: Some(nonce.to_string()),
            author: author.to_string(),
            masquerade: None,
            content: content.to_string(),
            files: Vec::new(),
            embeds: Vec::new(),
            components: Vec::new(),
            reactions: Vec::new(),
            replies: reply.map(|r| vec![r.to_string()]).unwrap_or_default(),
            mentions: Vec::new(),
            role_mentions: Vec::new(),
            system: None,
            edited: false,
            sending: Sending::Waiting,
            ephemeral: false,
        });
    }

    /// The server's answer to a send: the real message (unless its event
    /// came first and took the place already)
    pub fn sent(&mut self, nonce: &str, v: &Value) {
        let Some(at) =
            self.messages.iter().position(|m| m.nonce.as_deref() == Some(nonce) && m.sending != Sending::Sent)
        else {
            return;
        };
        match parse(v) {
            Some(m) if !self.messages.iter().any(|x| x.id == m.id) => self.messages[at] = m,
            _ => {
                self.messages.remove(at);
            }
        }
    }

    pub fn failed(&mut self, nonce: &str) {
        if let Some(m) =
            self.messages.iter_mut().find(|m| m.nonce.as_deref() == Some(nonce) && m.sending == Sending::Waiting)
        {
            m.sending = Sending::Failed;
        }
    }

    /// Send a failed one again, under a new nonce (the server refuses one
    /// it has seen); its text and what it answers
    pub fn retry(&mut self, old: &str, new: &str) -> Option<(String, Option<String>)> {
        let at = self.messages.iter().position(|m| m.id == old && m.sending == Sending::Failed)?;
        let mut m = self.messages.remove(at);
        m.id = new.to_string();
        m.nonce = Some(new.to_string());
        m.sending = Sending::Waiting;
        let out = (m.content.clone(), m.replies.first().cloned());
        self.messages.push(m);
        Some(out)
    }

    /// Drop a failed one you do not want to send
    pub fn discard(&mut self, id: &str) {
        self.messages.retain(|m| !(m.id == id && m.sending == Sending::Failed));
    }

    pub fn get(&self, id: &str) -> Option<&Message> {
        self.messages.iter().find(|m| m.id == id)
    }

    /// Everyone who wrote, reacted or was named here (for their names and
    /// pictures)
    pub fn authors(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for m in &self.messages {
            out.push(m.author.clone());
            out.extend(m.mentions.iter().cloned());
            if let Some(s) = &m.system {
                for key in ["id", "by", "from", "to", "user"] {
                    if let Some(id) = s[key].as_str() {
                        out.push(id.to_string());
                    }
                }
            }
        }
        out.retain(|id| is_id(id));
        out.sort();
        out.dedup();
        out
    }
}

/// A Zrzur id (ULID): 26 letters and digits
pub fn is_id(s: &str) -> bool {
    s.len() == 26 && s.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// Right to left when the first letter is Arabic or Hebrew (as the web app
/// sets `dir="auto"`)
pub fn is_rtl(text: &str) -> bool {
    for c in text.chars() {
        let n = c as u32;
        if (0x0590..=0x08FF).contains(&n) || (0xFB1D..=0xFDFF).contains(&n) || (0xFE70..=0xFEFF).contains(&n) {
            return true;
        }
        if c.is_alphabetic() {
            return false;
        }
    }
    false
}

const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// When a message was written, in ms since 1970: the first 10 letters of
/// its id (a ULID) are the time
pub fn time_of(id: &str) -> Option<u64> {
    if !is_id(id) {
        return None;
    }
    id.bytes().take(10).try_fold(0u64, |t, b| {
        let v = CROCKFORD.iter().position(|&c| c == b.to_ascii_uppercase())? as u64;
        Some((t << 5) | v)
    })
}

/// An id for the time `ms` (sample data): its time part, then `n`
pub fn id_at(ms: u64, n: u64) -> String {
    let mut out = String::with_capacity(26);
    for i in (0..10).rev() {
        out.push(CROCKFORD[((ms >> (i * 5)) & 31) as usize] as char);
    }
    for i in (0..16u32).rev() {
        out.push(CROCKFORD[(n.checked_shr(i * 5).unwrap_or(0) & 31) as usize] as char);
    }
    out
}

/// A key for one message being sent: 26 characters, time first (as a
/// ULID), unique on this computer
pub fn nonce() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    let ms = now.as_millis() as u64;
    // 80 bits that differ per call and per run
    let mut h = std::collections::hash_map::DefaultHasher::new();
    std::hash::Hash::hash(&(now.as_nanos(), COUNTER.fetch_add(1, Ordering::Relaxed), std::process::id()), &mut h);
    let r1 = std::hash::Hasher::finish(&h);
    std::hash::Hash::hash(&r1, &mut h);
    let r2 = std::hash::Hasher::finish(&h);
    let mut out = String::with_capacity(26);
    for i in (0..10).rev() {
        out.push(CROCKFORD[((ms >> (i * 5)) & 31) as usize] as char);
    }
    let random = ((r1 as u128) << 16) ^ (r2 as u128 & 0xFFFF);
    for i in (0..16).rev() {
        out.push(CROCKFORD[((random >> (i * 5)) & 31) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn msg(id: &str, author: &str, text: &str) -> Value {
        json!({"type": "Message", "_id": id, "channel": "c", "author": author, "content": text})
    }

    #[test]
    fn live_messages_and_history_merge_in_order() {
        let mut c = Chat::new("c".into());
        c.apply(&msg("01J00000000000000000000003", "a", "third"), "me");
        c.history(&[
            json!({"_id": "01J00000000000000000000002", "channel": "c", "author": "b", "content": "second"}),
            json!({"_id": "01J00000000000000000000001", "channel": "c", "author": "a", "content": "first"}),
        ]);
        let texts: Vec<_> = c.messages.iter().map(|m| m.content.as_str()).collect();
        assert_eq!(texts, ["first", "second", "third"]);
        assert_eq!(c.load, Load::Ready);
        // another channel's message is not ours
        assert_eq!(c.apply(&json!({"type": "Message", "_id": "x", "channel": "other", "author": "a"}), "me"), Applied::None);
        // the same message twice counts once
        assert_eq!(c.apply(&msg("01J00000000000000000000003", "a", "third"), "me"), Applied::None);
        assert_eq!(c.messages.len(), 3);
    }

    #[test]
    fn your_message_shows_at_once_and_becomes_the_real_one() {
        let mut c = Chat::new("c".into());
        c.history(&[]);
        c.push_pending("N1", "me", "hi", None);
        assert_eq!(c.messages[0].sending, Sending::Waiting);
        // someone else writes meanwhile: before yours on its way
        assert_eq!(c.apply(&msg("01J00000000000000000000005", "a", "yo"), "me"), Applied::New);
        assert_eq!(c.messages[1].content, "hi");
        // the event with your nonce comes before the answer
        let mut real = msg("01J00000000000000000000006", "me", "hi");
        real["nonce"] = json!("N1");
        assert_eq!(c.apply(&real, "me"), Applied::Changed);
        assert_eq!(c.messages.len(), 2);
        assert_eq!(c.messages[1].sending, Sending::Sent);
        // then the answer: nothing more to do
        c.sent("N1", &real);
        assert_eq!(c.messages.len(), 2);
        // the other way round: answer first, then the event
        c.push_pending("N2", "me", "again", None);
        let mut second = msg("01J00000000000000000000007", "me", "again");
        second["nonce"] = json!("N2");
        c.sent("N2", &second);
        assert_eq!(c.apply(&second, "me"), Applied::None);
        assert_eq!(c.messages.len(), 3);
    }

    #[test]
    fn a_failed_message_can_be_sent_again_or_dropped() {
        let mut c = Chat::new("c".into());
        c.push_pending("N1", "me", "hello", Some("01J00000000000000000000001"));
        c.failed("N1");
        assert_eq!(c.messages[0].sending, Sending::Failed);
        // sent again with what it answered
        assert_eq!(c.retry("N1", "N2"), Some(("hello".into(), Some("01J00000000000000000000001".into()))));
        assert_eq!((c.messages[0].id.as_str(), c.messages[0].sending), ("N2", Sending::Waiting));
        // only failed ones are sent again
        assert_eq!(c.retry("N2", "N3"), None);
        c.failed("N2");
        c.discard("N2");
        assert!(c.messages.is_empty());
        // a failed send that reached the server after all: its event clears it
        c.push_pending("N4", "me", "late", None);
        c.failed("N4");
        let mut real = msg("01J00000000000000000000009", "me", "late");
        real["nonce"] = json!("N4");
        c.apply(&real, "me");
        assert_eq!(c.messages.len(), 1);
        assert_eq!(c.messages[0].sending, Sending::Sent);
    }

    #[test]
    fn edits_and_deletes_follow() {
        let mut c = Chat::new("c".into());
        c.apply(&msg("01J00000000000000000000001", "a", "typo"), "me");
        c.apply(&msg("01J00000000000000000000002", "a", "two"), "me");
        c.apply(&msg("01J00000000000000000000003", "a", "three"), "me");
        c.apply(&json!({"type": "MessageUpdate", "id": "01J00000000000000000000001", "channel": "c", "data": {"content": "fixed", "edited": "2026-12-06T10:00:00Z"}}), "me");
        assert_eq!((c.messages[0].content.as_str(), c.messages[0].edited), ("fixed", true));
        c.apply(&json!({"type": "MessageDelete", "id": "01J00000000000000000000002", "channel": "c"}), "me");
        c.apply(&json!({"type": "BulkMessageDelete", "channel": "c", "ids": ["01J00000000000000000000003"]}), "me");
        assert_eq!(c.messages.len(), 1);
    }

    #[test]
    fn only_the_last_messages_are_kept() {
        let mut c = Chat::new("c".into());
        c.push_pending("N", "me", "mine", None);
        for i in 0..KEEP + 20 {
            c.apply(&msg(&format!("01J{i:023}"), "a", "x"), "me");
        }
        assert_eq!(c.messages.len(), KEEP);
        // yours on its way is never dropped, and stays last
        assert_eq!(c.messages.last().unwrap().id, "N");
        assert_eq!(c.messages[0].id, format!("01J{:023}", 21));
    }

    #[test]
    fn files_previews_and_replies_are_read() {
        let v = json!({"type": "Message", "_id": "01J00000000000000000000001", "channel": "c", "author": "a",
            "content": "look", "replies": ["01J00000000000000000000000"],
            "attachments": [
                {"_id": "f1", "tag": "attachments", "filename": "map.png", "size": 52000, "content_type": "image/png",
                    "metadata": {"type": "Image", "width": 800, "height": 600}},
                {"_id": "f2", "tag": "attachments", "filename": "log.zip", "size": 2048, "content_type": "application/zip",
                    "metadata": {"type": "File"}}
            ],
            "embeds": [
                {"type": "Website", "url": "https://example.com", "site_name": "Example", "title": "A page",
                    "description": "About it", "colour": "#ff0000",
                    "image": {"url": "https://example.com/a.png", "width": 1200, "height": 630, "size": "Large"}},
                {"type": "Website", "url": "https://empty.example"},
                {"type": "None"}
            ],
            "masquerade": {"name": "Bridge", "colour": "#00ff00"}
        });
        let m = parse(&v).unwrap();
        assert_eq!(m.replies, ["01J00000000000000000000000"]);
        assert_eq!((m.files[0].kind, m.files[0].width, m.files[0].height), (FileKind::Image, 800, 600));
        assert_eq!((m.files[1].kind, m.files[1].size), (FileKind::Other, 2048));
        // a link without anything to show is left out
        assert_eq!(m.embeds.len(), 1);
        assert_eq!(m.embeds[0].title.as_deref(), Some("A page"));
        assert!(m.embeds[0].image.as_ref().unwrap().large);
        assert_eq!(m.masquerade.unwrap().name.as_deref(), Some("Bridge"));
    }

    #[test]
    fn previews_and_reactions_follow_live() {
        let mut c = Chat::new("c".into());
        let id = "01J00000000000000000000001";
        c.apply(&msg(id, "a", "https://example.com"), "me");
        // the link preview comes after the message
        c.apply(&json!({"type": "MessageAppend", "id": id, "channel": "c",
            "append": {"embeds": [{"type": "Website", "title": "Example"}]}}), "me");
        assert_eq!(c.messages[0].embeds.len(), 1);
        let react = |t: &str, user: &str| json!({"type": t, "id": id, "channel_id": "c", "user_id": user, "emoji_id": "👍"});
        assert_eq!(c.apply(&react("MessageReact", "me"), "me"), Applied::Changed);
        c.apply(&react("MessageReact", "b"), "me");
        // twice from one person counts once
        assert_eq!(c.apply(&react("MessageReact", "b"), "me"), Applied::None);
        assert_eq!(c.messages[0].reactions[0].users, ["me", "b"]);
        c.apply(&react("MessageUnreact", "me"), "me");
        assert_eq!(c.messages[0].reactions[0].users, ["b"]);
        c.apply(&react("MessageUnreact", "b"), "me");
        assert!(c.messages[0].reactions.is_empty());
        // a moderator removes one emoji for everyone
        c.apply(&react("MessageReact", "b"), "me");
        c.apply(&json!({"type": "MessageRemoveReaction", "id": id, "channel_id": "c", "emoji_id": "👍"}), "me");
        assert!(c.messages[0].reactions.is_empty());
        // previews taken off
        c.apply(&json!({"type": "MessageUpdate", "id": id, "channel": "c", "data": {}, "clear": ["Embeds"]}), "me");
        assert!(c.messages[0].embeds.is_empty());
    }

    #[test]
    fn unread_counts_until_seen() {
        let mut c = Chat::new("c".into());
        c.mark_unread("01J00000000000000000000001");
        c.mark_unread("01J00000000000000000000002");
        assert_eq!((c.unread, c.first_unread.as_deref()), (2, Some("01J00000000000000000000001")));
        c.seen();
        assert_eq!(c.unread, 0);
    }

    #[test]
    fn arabic_reads_right_to_left() {
        assert!(is_rtl("مرحبا"));
        assert!(is_rtl("123 مرحبا abc"));
        assert!(!is_rtl("ID: 4471 مرحبا"));
        assert!(!is_rtl("12345"));
    }

    #[test]
    fn nonces_are_ulid_sized_and_differ() {
        let a = nonce();
        let b = nonce();
        assert_eq!(a.len(), 26);
        assert_ne!(a, b);
        assert!(a.bytes().all(|c| c.is_ascii_alphanumeric()));
    }

    #[test]
    fn a_messages_time_comes_from_its_id() {
        let ms = 1_796_000_000_123;
        assert_eq!(time_of(&id_at(ms, 7)), Some(ms));
        assert_eq!(time_of(&nonce()).map(|t| t / 1000 > 1_700_000_000), Some(true));
        assert_eq!(time_of("not an id"), None);
    }
}
