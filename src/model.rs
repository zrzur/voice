//! What the app knows: servers, voice channels, calls and who is in them.
//! Filled from the events socket (a trimmed Ready, then live events).

use crate::perms::{self, Category, Membership, Override, Role, RoomRules, ServerRules};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Debug, Default)]
pub struct User {
    pub name: String,
    /// File id of the avatar; none = the default picture
    pub avatar: Option<String>,
    /// An official Zrzur account: its default picture is the logo, from the
    /// server, as in the web app
    pub official: bool,
    /// You blocked them: their messages are hidden in the chat
    pub blocked: bool,
    /// A bot account (the BOT label in the chat)
    pub bot: bool,
}

#[derive(Clone, Debug)]
pub struct Server {
    pub id: String,
    pub name: String,
    /// Supercharge level (0 = none); higher levels carry clearer voice
    pub level: u32,
    /// File id of the server icon
    pub icon: Option<String>,
    /// Channel ids in display order (categories first, in their order).
    pub channels: Vec<String>,
    pub owner: String,
    /// What everyone gets (before roles and room overrides)
    pub default_permissions: u64,
    pub roles: HashMap<String, Role>,
    pub categories: Vec<Category>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ChannelKind {
    /// A voice channel of a server. `maker`: joining makes a room of your own.
    Voice { server: String, maker: bool },
    DirectMessage { recipients: Vec<String> },
    Group { recipients: Vec<String> },
    /// A server's text channel: not in the list; it can be a voice room's
    /// chat (`Channel::chat`)
    Text { server: String },
    /// Saved messages and anything else: not shown.
    Other,
}

#[derive(Clone, Debug)]
pub struct Channel {
    pub id: String,
    pub name: String,
    pub kind: ChannelKind,
    /// A server voice room's permissions, limit and lock
    pub rules: RoomRules,
    /// A group's owner and what its members may do
    pub owner: Option<String>,
    pub group_permissions: Option<u64>,
    /// A voice room's chat in Zrzur Voice, as its server's owner set it
    /// (`voice.chat`): a text channel of the same server; none = the room's
    /// own messages
    pub chat: Option<String>,
}

/// Can you get into a room, and what can you do there?
#[derive(Clone, Debug, PartialEq)]
pub enum Access {
    Open,
    /// You may join and hear, but not speak (no Speak, or server mute)
    ListenOnly,
    /// You may not join; why, in words for the person
    Closed(&'static str),
    /// It has as many people as it allows
    Full,
}


#[derive(Clone, Debug)]
pub struct Participant {
    pub id: String,
    pub joined_at: i64,
    pub publishing: bool,
    pub receiving: bool,
    /// Sharing a screen now (the LIVE badge)
    pub sharing: bool,
}

#[derive(Default)]
pub struct Model {
    pub me: String,
    /// Server emoji: id -> name (`:name:` in the chat)
    pub emojis: HashMap<String, String>,
    pub users: HashMap<String, User>,
    pub servers: Vec<Server>,
    pub channels: HashMap<String, Channel>,
    /// channel id -> people in it, in join order
    pub voice: HashMap<String, Vec<Participant>>,
    /// Your membership in each server (roles, timeout, server mute)
    pub members: HashMap<String, Membership>,
    /// A Zrzur staff account: every server room is open to it
    pub privileged: bool,
}

fn s(v: &Value, key: &str) -> String {
    v[key].as_str().unwrap_or_default().to_string()
}

fn string_list(v: &Value) -> Vec<String> {
    v.as_array()
        .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
        .unwrap_or_default()
}

fn user_name(v: &Value) -> String {
    v["display_name"]
        .as_str()
        .filter(|n| !n.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| s(v, "username"))
}

fn file_id(v: &Value) -> Option<String> {
    v["_id"].as_str().map(str::to_string)
}

fn cleared(v: &Value, field: &str) -> bool {
    v["clear"].as_array().is_some_and(|c| c.iter().any(|x| x == field))
}

fn parse_channel(v: &Value) -> Option<Channel> {
    let id = v["_id"].as_str()?.to_string();
    let kind = match v["channel_type"].as_str()? {
        "TextChannel" if v["voice"].is_object() => ChannelKind::Voice {
            server: s(v, "server"),
            maker: v["voice"]["maker"].as_bool().unwrap_or(false),
        },
        "DirectMessage" => ChannelKind::DirectMessage { recipients: string_list(&v["recipients"]) },
        "Group" => ChannelKind::Group { recipients: string_list(&v["recipients"]) },
        "TextChannel" if v["server"].is_string() => ChannelKind::Text { server: s(v, "server") },
        _ => ChannelKind::Other,
    };
    let rules = if matches!(kind, ChannelKind::Voice { .. } | ChannelKind::Text { .. }) {
        RoomRules::parse(v)
    } else {
        RoomRules::default()
    };
    Some(Channel {
        id,
        name: s(v, "name"),
        kind,
        rules,
        owner: v["owner"].as_str().map(str::to_string),
        group_permissions: v["permissions"].as_u64().or_else(|| v["permissions"].as_i64().map(|n| n as u64)),
        chat: voice_chat(&v["voice"]),
    })
}

/// `voice.chat`: the linked text channel, if one is set
fn voice_chat(voice: &Value) -> Option<String> {
    voice["chat"].as_str().filter(|c| !c.is_empty()).map(str::to_string)
}

fn parse_roles(v: &Value) -> HashMap<String, Role> {
    v.as_object()
        .map(|m| {
            m.iter()
                .map(|(id, r)| {
                    let role = Role {
                        rank: r["rank"].as_i64().unwrap_or(0),
                        permissions: Override::parse(&r["permissions"]).unwrap_or_default(),
                        name: s(r, "name"),
                        colour: r["colour"].as_str().and_then(crate::format::hex_colour),
                    };
                    (id.clone(), role)
                })
                .collect()
        })
        .unwrap_or_default()
}

fn parse_categories(v: &Value) -> Vec<Category> {
    v.as_array()
        .into_iter()
        .flatten()
        .map(|c| Category {
            title: c["title"].as_str().unwrap_or_default().to_string(),
            channels: string_list(&c["channels"]),
            default: Override::parse(&c["default_permissions"]),
            roles: Override::parse_map(&c["role_permissions"]),
        })
        .collect()
}

fn parse_membership(v: &Value) -> Membership {
    Membership {
        roles: string_list(&v["roles"]),
        timeout_until: v["timeout"].as_str().and_then(perms::parse_time),
        can_publish: v["can_publish"].as_bool().unwrap_or(true),
        can_receive: v["can_receive"].as_bool().unwrap_or(true),
    }
}

fn bits(v: &Value) -> Option<u64> {
    v.as_u64().or_else(|| v.as_i64().map(|n| n as u64))
}

fn categories_value(v: &Value) -> Value {
    v["categories"].clone()
}

fn parse_server(v: &Value) -> Option<Server> {
    let id = v["_id"].as_str()?.to_string();
    let all = string_list(&v["channels"]);
    // categories decide the order; channels in no category come first
    let mut ordered = Vec::new();
    let mut seen = HashSet::new();
    let categories = v["categories"].as_array().cloned().unwrap_or_default();
    let in_category: HashSet<String> =
        categories.iter().flat_map(|c| string_list(&c["channels"])).collect();
    for ch in &all {
        if !in_category.contains(ch) && seen.insert(ch.clone()) {
            ordered.push(ch.clone());
        }
    }
    for c in &categories {
        for ch in string_list(&c["channels"]) {
            if seen.insert(ch.clone()) {
                ordered.push(ch);
            }
        }
    }
    let level = v["supercharge"]["level"].as_u64().unwrap_or(0) as u32;
    Some(Server {
        id,
        name: s(v, "name"),
        level,
        icon: file_id(&v["icon"]),
        channels: ordered,
        owner: s(v, "owner"),
        default_permissions: bits(&v["default_permissions"]).unwrap_or(perms::DEFAULT_PERMISSION),
        roles: parse_roles(&v["roles"]),
        categories: parse_categories(&categories_value(v)),
    })
}

fn parse_participant(v: &Value) -> Option<Participant> {
    Some(Participant {
        id: v["id"].as_str()?.to_string(),
        joined_at: v["joined_at"].as_i64().unwrap_or(0),
        publishing: v["is_publishing"].as_bool().unwrap_or(false),
        receiving: v["is_receiving"].as_bool().unwrap_or(true),
        sharing: v["screensharing"].as_bool().unwrap_or(false),
    })
}

/// What an event changed, for the caller to act on.
#[derive(Debug, PartialEq)]
pub enum Change {
    None,
    Refresh,
    /// The server moved us to another channel; `token` is the new voice token.
    Moved { node: String, to: String, token: String },
    /// We were taken out of the call we are in (kicked, or joined elsewhere).
    LeftCall { channel: String },
}

impl Model {
    pub fn user_name(&self, id: &str) -> String {
        self.users.get(id).map(|u| u.name.clone()).unwrap_or_else(|| "Someone".into())
    }

    /// The name shown for a DM or group call.
    pub fn call_name(&self, ch: &Channel) -> String {
        match &ch.kind {
            ChannelKind::DirectMessage { recipients } => recipients
                .iter()
                .find(|r| **r != self.me)
                .map(|r| self.user_name(r))
                .unwrap_or_else(|| "Call".into()),
            ChannelKind::Group { recipients } if ch.name.is_empty() => recipients
                .iter()
                .filter(|r| **r != self.me)
                .take(3)
                .map(|r| self.user_name(r))
                .collect::<Vec<_>>()
                .join(", "),
            _ => ch.name.clone(),
        }
    }

    /// Your permission bits in a voice room (as the server works them out).
    pub fn permissions(&self, channel: &str) -> u64 {
        let Some(ch) = self.channels.get(channel) else { return 0 };
        match &ch.kind {
            ChannelKind::Voice { server, .. } | ChannelKind::Text { server } => {
                let Some(sv) = self.servers.iter().find(|s| s.id == *server) else { return 0 };
                let rules =
                    ServerRules { owner: &sv.owner, default: sv.default_permissions, roles: &sv.roles, categories: &sv.categories };
                // a server in the list is one you are in: no membership
                // record yet (a fresh join) means no roles
                let fallback = Membership::default();
                let member = self.members.get(server).unwrap_or(&fallback);
                perms::room_permissions(&self.me, self.privileged, &rules, Some(member), channel, &ch.rules, perms::now())
            }
            ChannelKind::Group { .. } => {
                if ch.owner.as_deref() == Some(self.me.as_str()) {
                    perms::GRANT_ALL_SAFE
                } else {
                    perms::VIEW_CHANNEL | ch.group_permissions.unwrap_or(perms::DEFAULT_PERMISSION)
                }
            }
            // a call with one person: the server decides (friends, requests)
            ChannelKind::DirectMessage { .. } => perms::GRANT_ALL_SAFE,
            ChannelKind::Other => 0,
        }
    }

    /// Whether you can join a room now, and how.
    pub fn access(&self, channel: &str) -> Access {
        let Some(ch) = self.channels.get(channel) else { return Access::Closed("This room is gone.") };
        let bits = self.permissions(channel);
        if bits & perms::CONNECT == 0 {
            let timed_out = match &ch.kind {
                ChannelKind::Voice { server, .. } => {
                    self.members.get(server).is_some_and(|m| m.timed_out(perms::now()))
                }
                _ => false,
            };
            return Access::Closed(if timed_out {
                "You are timed out on this server."
            } else if ch.rules.temporary.is_some() && ch.rules.locked {
                "This room is locked. Ask its owner to let you in."
            } else {
                "You don't have permission to join this room."
            });
        }
        if let Some(max) = ch.rules.max_users {
            let others = self.voice.get(channel).map(|l| l.iter().filter(|p| p.id != self.me).count()).unwrap_or(0);
            let own_room = ch.rules.temporary.as_deref() == Some(self.me.as_str());
            if others >= max && bits & perms::MOVE_MEMBERS == 0 && !own_room {
                return Access::Full;
            }
        }
        if bits & perms::SPEAK == 0 {
            return Access::ListenOnly;
        }
        Access::Open
    }

    /// The server a channel belongs to, if any.
    pub fn server_of(&self, channel: &str) -> Option<&Server> {
        match &self.channels.get(channel)?.kind {
            ChannelKind::Voice { server, .. } | ChannelKind::Text { server } => self.servers.iter().find(|s| s.id == *server),
            _ => None,
        }
    }

    /// The chat shown beside a call (proposal 0004): the text channel the
    /// server's owner linked to the room, else the room's own messages; in a
    /// DM or group call the conversation itself. The second value is true
    /// when a linked channel is set but not readable for you (gone, another
    /// server's, or hidden from you): the room's own messages are shown.
    pub fn chat_for(&self, call: &str) -> Option<(String, bool)> {
        let ch = self.channels.get(call)?;
        match &ch.kind {
            ChannelKind::Voice { server, .. } => {
                let Some(linked) = &ch.chat else { return Some((call.to_string(), false)) };
                let usable = matches!(
                    self.channels.get(linked).map(|c| &c.kind),
                    Some(ChannelKind::Text { server: s }) if s == server
                ) && self.permissions(linked) & perms::VIEW_CHANNEL != 0;
                Some(if usable { (linked.clone(), false) } else { (call.to_string(), true) })
            }
            ChannelKind::DirectMessage { .. } | ChannelKind::Group { .. } => Some((call.to_string(), false)),
            ChannelKind::Text { .. } | ChannelKind::Other => None,
        }
    }

    /// What you may do in a chat channel: (read its history, send to it)
    pub fn chat_rights(&self, chat: &str) -> (bool, bool) {
        let bits = self.permissions(chat);
        let view = bits & perms::VIEW_CHANNEL != 0;
        (view && bits & perms::READ_HISTORY != 0, view && bits & perms::SEND_MESSAGE != 0)
    }

    fn add_user(&mut self, v: &Value) {
        if let Some(id) = v["_id"].as_str() {
            self.users.insert(
                id.to_string(),
                User {
                    name: user_name(v),
                    avatar: file_id(&v["avatar"]),
                    official: v["official"].as_bool().unwrap_or(false),
                    blocked: v["relationship"].as_str() == Some("Blocked"),
                    bot: v["bot"].is_object(),
                },
            );
        }
    }

    fn set_voice(&mut self, states: &Value) {
        if let Some(list) = states.as_array() {
            for st in list {
                let Some(id) = st["id"].as_str() else { continue };
                let mut people: Vec<Participant> =
                    st["participants"].as_array().into_iter().flatten().filter_map(parse_participant).collect();
                people.sort_by_key(|p| p.joined_at);
                self.voice.insert(id.to_string(), people);
            }
        }
    }

    fn ready(&mut self, v: &Value) {
        self.users.clear();
        self.channels.clear();
        self.voice.clear();
        self.members.clear();
        self.emojis.clear();
        for e in v["emojis"].as_array().into_iter().flatten() {
            if let (Some(id), Some(name)) = (e["_id"].as_str(), e["name"].as_str()) {
                self.emojis.insert(id.to_string(), name.to_string());
            }
        }
        for u in v["users"].as_array().into_iter().flatten() {
            self.add_user(u);
            if u["_id"].as_str() == Some(self.me.as_str()) {
                self.privileged = u["privileged"].as_bool().unwrap_or(false);
            }
        }
        // Ready also carries people in calls: keep only yours
        for m in v["members"].as_array().into_iter().flatten() {
            if m["_id"]["user"].as_str() == Some(self.me.as_str()) {
                if let Some(server) = m["_id"]["server"].as_str() {
                    self.members.insert(server.to_string(), parse_membership(m));
                }
            }
        }
        self.servers = v["servers"].as_array().into_iter().flatten().filter_map(parse_server).collect();
        for c in v["channels"].as_array().into_iter().flatten() {
            if let Some(ch) = parse_channel(c) {
                self.channels.insert(ch.id.clone(), ch);
            }
        }
        self.set_voice(&v["voice_states"]);
    }

    /// Apply one event from the socket. `in_call` is the channel we are in.
    pub fn apply(&mut self, v: &Value, in_call: Option<&str>) -> Change {
        let kind = v["type"].as_str().unwrap_or_default();
        match kind {
            "Ready" => {
                self.ready(v);
                Change::Refresh
            }
            "EmojiCreate" => {
                if let (Some(id), Some(name)) = (v["_id"].as_str(), v["name"].as_str()) {
                    self.emojis.insert(id.to_string(), name.to_string());
                }
                Change::None
            }
            "EmojiDelete" => {
                self.emojis.remove(v["id"].as_str().unwrap_or_default());
                Change::None
            }
            "Bulk" => {
                let mut out = Change::None;
                for e in v["v"].as_array().into_iter().flatten() {
                    match self.apply(e, in_call) {
                        Change::None => {}
                        Change::Refresh if out != Change::None => {}
                        c => out = c,
                    }
                }
                out
            }
            "VoiceChannelJoin" => {
                let ch = s(v, "id");
                if let Some(p) = parse_participant(&v["state"]) {
                    let list = self.voice.entry(ch).or_default();
                    list.retain(|x| x.id != p.id);
                    list.push(p);
                }
                Change::Refresh
            }
            "VoiceChannelLeave" => {
                let ch = s(v, "id");
                let user = s(v, "user");
                if let Some(list) = self.voice.get_mut(&ch) {
                    list.retain(|x| x.id != user);
                }
                if user == self.me && in_call == Some(ch.as_str()) {
                    return Change::LeftCall { channel: ch };
                }
                Change::Refresh
            }
            "VoiceChannelMove" => {
                let user = s(v, "user");
                if let Some(list) = self.voice.get_mut(&s(v, "from")) {
                    list.retain(|x| x.id != user);
                }
                if let Some(p) = parse_participant(&v["state"]) {
                    let list = self.voice.entry(s(v, "to")).or_default();
                    list.retain(|x| x.id != p.id);
                    list.push(p);
                }
                Change::Refresh
            }
            "UserVoiceStateUpdate" => {
                let ch = s(v, "channel_id");
                let id = s(v, "id");
                if let Some(p) = self.voice.get_mut(&ch).and_then(|l| l.iter_mut().find(|p| p.id == id)) {
                    if let Some(b) = v["data"]["is_publishing"].as_bool() {
                        p.publishing = b;
                    }
                    if let Some(b) = v["data"]["is_receiving"].as_bool() {
                        p.receiving = b;
                    }
                    if let Some(b) = v["data"]["screensharing"].as_bool() {
                        p.sharing = b;
                    }
                }
                Change::Refresh
            }
            "UserMoveVoiceChannel" => Change::Moved { node: s(v, "node"), to: s(v, "to"), token: s(v, "token") },
            "ChannelCreate" => {
                if let Some(ch) = parse_channel(v) {
                    if let ChannelKind::Voice { server, .. } = &ch.kind {
                        if let Some(sv) = self.servers.iter_mut().find(|x| x.id == *server) {
                            if !sv.channels.contains(&ch.id) {
                                sv.channels.push(ch.id.clone());
                            }
                        }
                    }
                    self.channels.insert(ch.id.clone(), ch);
                }
                Change::Refresh
            }
            "ChannelUpdate" => {
                if let Some(ch) = self.channels.get_mut(&s(v, "id")) {
                    let d = &v["data"];
                    if let Some(name) = d["name"].as_str() {
                        ch.name = name.to_string();
                    }
                    if let Some(o) = Override::parse(&d["default_permissions"]) {
                        ch.rules.default = Some(o);
                    } else if cleared(v, "DefaultPermissions") {
                        ch.rules.default = None;
                    }
                    if d["role_permissions"].is_object() {
                        ch.rules.roles = Override::parse_map(&d["role_permissions"]);
                    }
                    if d["member_permissions"].is_object() {
                        ch.rules.members = Override::parse_map(&d["member_permissions"]);
                    }
                    if let Some(b) = d["permissions_synced"].as_bool() {
                        ch.rules.synced = b;
                    }
                    if d["voice"].is_object() || cleared(v, "Voice") {
                        let fresh = RoomRules::parse(&serde_json::json!({ "voice": d["voice"] }));
                        let r = &mut ch.rules;
                        r.max_users = fresh.max_users;
                        r.temporary = fresh.temporary;
                        r.locked = fresh.locked;
                        r.hidden = fresh.hidden;
                        r.stage = fresh.stage;
                        ch.chat = voice_chat(&d["voice"]);
                    }
                    if let Some(o) = d["owner"].as_str() {
                        ch.owner = Some(o.to_string());
                    }
                    if let Some(p) = bits(&d["permissions"]) {
                        ch.group_permissions = Some(p);
                    }
                    if let Some(r) = d["recipients"].as_array() {
                        let list: Vec<String> = r.iter().filter_map(|x| x.as_str().map(str::to_string)).collect();
                        match &mut ch.kind {
                            ChannelKind::Group { recipients } | ChannelKind::DirectMessage { recipients } => {
                                *recipients = list
                            }
                            _ => {}
                        }
                    }
                }
                Change::Refresh
            }
            "ChannelDelete" => {
                let id = s(v, "id");
                self.channels.remove(&id);
                self.voice.remove(&id);
                for sv in &mut self.servers {
                    sv.channels.retain(|c| *c != id);
                }
                Change::Refresh
            }
            "ChannelGroupLeave" if s(v, "user") == self.me => {
                self.channels.remove(&s(v, "id"));
                Change::Refresh
            }
            "ServerCreate" => {
                if let Some(sv) = parse_server(&v["server"]) {
                    self.servers.retain(|x| x.id != sv.id);
                    self.servers.push(sv);
                }
                for c in v["channels"].as_array().into_iter().flatten() {
                    if let Some(ch) = parse_channel(c) {
                        self.channels.insert(ch.id.clone(), ch);
                    }
                }
                self.set_voice(&v["voice_states"]);
                Change::Refresh
            }
            "ServerUpdate" => {
                let id = s(v, "id");
                if let Some(sv) = self.servers.iter_mut().find(|x| x.id == id) {
                    if let Some(name) = v["data"]["name"].as_str() {
                        sv.name = name.to_string();
                    }
                    if let Some(level) = v["data"]["supercharge"]["level"].as_u64() {
                        sv.level = level as u32;
                    }
                    if let Some(icon) = file_id(&v["data"]["icon"]) {
                        sv.icon = Some(icon);
                    } else if cleared(v, "Icon") {
                        sv.icon = None;
                    }
                    if let Some(p) = bits(&v["data"]["default_permissions"]) {
                        sv.default_permissions = p;
                    }
                    if let Some(o) = v["data"]["owner"].as_str() {
                        sv.owner = o.to_string();
                    }
                    if v["data"]["roles"].is_object() {
                        sv.roles = parse_roles(&v["data"]["roles"]);
                    }
                    if v["data"]["categories"].is_array() {
                        sv.categories = parse_categories(&v["data"]["categories"]);
                    } else if cleared(v, "Categories") {
                        sv.categories.clear();
                    }
                    if v["data"]["categories"].is_array() || v["data"]["channels"].is_array() {
                        let mut merged = serde_json::json!({ "_id": id, "name": sv.name });
                        merged["channels"] = if v["data"]["channels"].is_array() {
                            v["data"]["channels"].clone()
                        } else {
                            serde_json::json!(sv.channels)
                        };
                        merged["categories"] = v["data"]["categories"].clone();
                        if let Some(fresh) = parse_server(&merged) {
                            sv.channels = fresh.channels;
                        }
                    }
                }
                Change::Refresh
            }
            "ServerRoleUpdate" => {
                let id = s(v, "id");
                if let Some(sv) = self.servers.iter_mut().find(|x| x.id == id) {
                    let role = sv.roles.entry(s(v, "role_id")).or_insert(Role { rank: i64::MAX, permissions: Override::default(), name: String::new(), colour: None });
                    if let Some(o) = Override::parse(&v["data"]["permissions"]) {
                        role.permissions = o;
                    }
                    if let Some(rank) = v["data"]["rank"].as_i64() {
                        role.rank = rank;
                    }
                    if let Some(name) = v["data"]["name"].as_str() {
                        role.name = name.to_string();
                    }
                    if let Some(colour) = v["data"]["colour"].as_str() {
                        role.colour = crate::format::hex_colour(colour);
                    }
                    if v["clear"].as_array().is_some_and(|c| c.iter().any(|f| f == "Colour")) {
                        role.colour = None;
                    }
                }
                Change::Refresh
            }
            "ServerRoleDelete" => {
                let id = s(v, "id");
                let role = s(v, "role_id");
                if let Some(sv) = self.servers.iter_mut().find(|x| x.id == id) {
                    sv.roles.remove(&role);
                }
                if let Some(m) = self.members.get_mut(&id) {
                    m.roles.retain(|r| *r != role);
                }
                Change::Refresh
            }
            "ServerRoleRanksUpdate" => {
                let id = s(v, "id");
                if let Some(sv) = self.servers.iter_mut().find(|x| x.id == id) {
                    for (rank, role) in string_list(&v["ranks"]).iter().enumerate() {
                        if let Some(r) = sv.roles.get_mut(role) {
                            r.rank = rank as i64;
                        }
                    }
                }
                Change::Refresh
            }
            "ServerMemberJoin" if v["member"]["_id"]["user"].as_str().unwrap_or(&s(v, "user")) == self.me => {
                self.members.insert(s(v, "id"), parse_membership(&v["member"]));
                Change::Refresh
            }
            "ServerMemberUpdate" if v["id"]["user"].as_str() == Some(self.me.as_str()) => {
                let server = v["id"]["server"].as_str().unwrap_or_default().to_string();
                let m = self.members.entry(server).or_default();
                let d = &v["data"];
                if d["roles"].is_array() {
                    m.roles = string_list(&d["roles"]);
                } else if cleared(v, "Roles") {
                    m.roles.clear();
                }
                if let Some(t) = d["timeout"].as_str() {
                    m.timeout_until = perms::parse_time(t);
                } else if cleared(v, "Timeout") {
                    m.timeout_until = None;
                }
                if let Some(b) = d["can_publish"].as_bool() {
                    m.can_publish = b;
                } else if cleared(v, "CanPublish") {
                    m.can_publish = true;
                }
                if let Some(b) = d["can_receive"].as_bool() {
                    m.can_receive = b;
                } else if cleared(v, "CanReceive") {
                    m.can_receive = true;
                }
                Change::Refresh
            }
            "ServerDelete" => {
                let id = s(v, "id");
                self.servers.retain(|x| x.id != id);
                Change::Refresh
            }
            "ServerMemberLeave" if s(v, "user") == self.me => {
                let id = s(v, "id");
                self.servers.retain(|x| x.id != id);
                self.members.remove(&id);
                Change::Refresh
            }
            "UserUpdate" => {
                let id = s(v, "id");
                if let Some(u) = self.users.get_mut(&id) {
                    if let Some(n) = v["data"]["display_name"].as_str() {
                        u.name = n.to_string();
                    } else if cleared(v, "DisplayName") {
                        if let Some(n) = v["data"]["username"].as_str() {
                            u.name = n.to_string();
                        }
                    }
                    if let Some(a) = file_id(&v["data"]["avatar"]) {
                        u.avatar = Some(a);
                    } else if cleared(v, "Avatar") {
                        u.avatar = None;
                    }
                    return Change::Refresh;
                }
                Change::None
            }
            // blocked or unblocked: their messages hide or show in the chat
            // (`id` is you; `user` the other person, with the new relationship)
            "UserRelationship" => {
                let id = v["user"]["_id"].as_str().unwrap_or_default();
                match self.users.get_mut(id) {
                    Some(u) => {
                        u.blocked = v["user"]["relationship"].as_str() == Some("Blocked");
                        Change::Refresh
                    }
                    None => Change::None,
                }
            }
            _ => Change::None,
        }
    }

    /// Names for people we have not seen yet (they joined a call while
    /// unknown to us). The caller fetches them.
    pub fn unknown_users(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .voice
            .values()
            .flatten()
            .map(|p| p.id.clone())
            .filter(|id| !self.users.contains_key(id))
            .collect();
        out.sort();
        out.dedup();
        out
    }

    pub fn add_fetched_user(&mut self, v: &Value) {
        self.add_user(v);
    }
}

/// Sample servers, calls and people (Arabic and Latin names) to look at
/// the design without an account: `ZRZUR_DEMO=main|call|ptt|login`.
pub fn demo() -> Model {
    let mut m = Model { me: "u1".into(), ..Default::default() };
    m.apply(
        &serde_json::json!({
            "type": "Ready",
            "users": [
                {"_id": "u1", "username": "maher", "display_name": "ماهر"},
                {"_id": "u2", "username": "samer", "display_name": "سامر"},
                {"_id": "u3", "username": "layla", "display_name": "ليلى"},
                {"_id": "u4", "username": "karim", "display_name": "Karim"},
                {"_id": "u5", "username": "nour", "display_name": "نور"},
                {"_id": "u6", "username": "alex", "display_name": "Alex"},
                {"_id": "b1", "username": "haris", "display_name": "Haris", "bot": {"owner": "u1"}}
            ],
            "servers": [
                {"_id": "s1", "name": "سيرفر زرزور الرسمي", "owner": "u9", "default_permissions": 76477890560u64, "channels": ["t1", "t2", "t3", "v1", "v2", "v3", "v6"],
                    "categories": [{"id": "c1", "title": "Chat", "channels": ["t1", "t2", "t3"]}, {"id": "c2", "title": "Voice", "channels": ["v1", "v2", "v3", "v6"]}],
                    "roles": {"r1": {"name": "Mods", "colour": "#55DCC8", "rank": 0, "permissions": {"a": 0, "d": 0}},
                              "r2": {"name": "Streamers", "colour": "#F3B96B", "rank": 1, "permissions": {"a": 0, "d": 0}}}},
                {"_id": "s2", "name": "Squad Night", "owner": "u9", "default_permissions": 76477890560u64, "channels": ["v4", "v5", "v7"]}
            ],
            "channels": [
                {"_id": "t1", "channel_type": "TextChannel", "server": "s1", "name": "general"},
                {"_id": "t2", "channel_type": "TextChannel", "server": "s1", "name": "clips"},
                {"_id": "t3", "channel_type": "TextChannel", "server": "s1", "name": "looking-for-group"},
                {"_id": "v1", "channel_type": "TextChannel", "server": "s1", "name": "ألعاب · غرفة 1", "voice": {"chat": "t1"}},
                {"_id": "v2", "channel_type": "TextChannel", "server": "s1", "name": "سهرة", "voice": {"max_users": 2}},
                {"_id": "v3", "channel_type": "TextChannel", "server": "s1", "name": "Create a room", "voice": {"maker": true}},
                {"_id": "v4", "channel_type": "TextChannel", "server": "s2", "name": "Lobby", "voice": {}},
                {"_id": "v5", "channel_type": "TextChannel", "server": "s2", "name": "Ranked", "voice": {}},
                {"_id": "v6", "channel_type": "TextChannel", "server": "s1", "name": "الإدارة", "voice": {}, "default_permissions": {"a": 0, "d": 1073741824}},
                {"_id": "v7", "channel_type": "TextChannel", "server": "s2", "name": "Tournament stage", "voice": {}, "default_permissions": {"a": 0, "d": 2147483648u64}},
                {"_id": "d1", "channel_type": "DirectMessage", "recipients": ["u1", "u5"]}
            ],
            "voice_states": [
                {"id": "v1", "participants": [
                    {"id": "u1", "joined_at": 1, "is_publishing": true, "is_receiving": true},
                    {"id": "u2", "joined_at": 2, "is_publishing": true, "is_receiving": true},
                    {"id": "u3", "joined_at": 3, "is_publishing": false, "is_receiving": true},
                    {"id": "u4", "joined_at": 4, "is_publishing": false, "is_receiving": false}
                ]},
                {"id": "v4", "participants": [
                    {"id": "u6", "joined_at": 1, "is_publishing": true, "is_receiving": true}
                ]},
                {"id": "v2", "participants": [
                    {"id": "u5", "joined_at": 1, "is_publishing": true, "is_receiving": true},
                    {"id": "u6", "joined_at": 2, "is_publishing": true, "is_receiving": true}
                ]},
                {"id": "d1", "participants": [
                    {"id": "u5", "joined_at": 1, "is_publishing": true, "is_receiving": true}
                ]}
            ]
        }),
        None,
    );
    m
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn model() -> Model {
        let mut m = Model { me: "me".into(), ..Default::default() };
        m.apply(
            &json!({
                "type": "Ready",
                "users": [{"_id": "me", "username": "maher"}, {"_id": "a", "username": "sam", "display_name": "Sam"}],
                "servers": [{"_id": "s1", "name": "Zrzur", "channels": ["t", "v1", "v2"],
                    "categories": [{"id": "c", "title": "Voice", "channels": ["v2", "v1"]}]}],
                "channels": [
                    {"_id": "t", "channel_type": "TextChannel", "server": "s1", "name": "general"},
                    {"_id": "v1", "channel_type": "TextChannel", "server": "s1", "name": "Games", "voice": {}},
                    {"_id": "v2", "channel_type": "TextChannel", "server": "s1", "name": "Make a room", "voice": {"maker": true}},
                    {"_id": "dm", "channel_type": "DirectMessage", "active": true, "recipients": ["me", "a"]}
                ],
                "voice_states": [{"id": "v1", "participants": [
                    {"id": "a", "joined_at": 2, "is_receiving": true, "is_publishing": true, "screensharing": false, "camera": false}
                ]}]
            }),
            None,
        );
        m
    }

    #[test]
    fn ready_orders_channels_and_reads_voice() {
        let m = model();
        assert_eq!(m.servers[0].channels, vec!["t", "v2", "v1"]);
        assert_eq!(m.channels["v2"].kind, ChannelKind::Voice { server: "s1".into(), maker: true });
        assert_eq!(m.channels["t"].kind, ChannelKind::Text { server: "s1".into() });
        assert_eq!(m.voice["v1"].len(), 1);
        assert_eq!(m.call_name(&m.channels["dm"]), "Sam");
    }

    #[test]
    fn join_move_leave() {
        let mut m = model();
        m.apply(&json!({"type": "VoiceChannelJoin", "id": "v1", "state": {"id": "me", "joined_at": 3, "is_receiving": true, "is_publishing": false}}), None);
        assert_eq!(m.voice["v1"].len(), 2);
        m.apply(&json!({"type": "UserVoiceStateUpdate", "id": "me", "channel_id": "v1", "data": {"is_publishing": true}}), Some("v1"));
        assert!(m.voice["v1"][1].publishing);
        // a screen share starts and stops (the LIVE badge)
        assert!(!m.voice["v1"][1].sharing);
        m.apply(&json!({"type": "UserVoiceStateUpdate", "id": "me", "channel_id": "v1", "data": {"screensharing": true}}), Some("v1"));
        assert!(m.voice["v1"][1].sharing && m.voice["v1"][1].publishing);
        m.apply(&json!({"type": "UserVoiceStateUpdate", "id": "me", "channel_id": "v1", "data": {"screensharing": false}}), Some("v1"));
        assert!(!m.voice["v1"][1].sharing);
        m.apply(&json!({"type": "VoiceChannelMove", "user": "a", "from": "v1", "to": "v2", "state": {"id": "a", "joined_at": 4}}), Some("v1"));
        assert_eq!(m.voice["v2"].len(), 1);
        let c = m.apply(&json!({"type": "VoiceChannelLeave", "id": "v1", "user": "me"}), Some("v1"));
        assert_eq!(c, Change::LeftCall { channel: "v1".into() });
        assert!(m.voice["v1"].is_empty());
    }

    #[test]
    fn bulk_and_unknown_users() {
        let mut m = model();
        m.apply(&json!({"type": "Bulk", "v": [
            {"type": "VoiceChannelJoin", "id": "dm", "state": {"id": "zz", "joined_at": 1}}
        ]}), None);
        assert_eq!(m.unknown_users(), vec!["zz"]);
    }

    fn rooms() -> Model {
        let mut m = Model { me: "me".into(), ..Default::default() };
        m.apply(
            &json!({
                "type": "Ready",
                "users": [{"_id": "me", "username": "maher"}],
                "servers": [{"_id": "s1", "name": "Zrzur", "owner": "boss", "default_permissions": 76477890560u64,
                    "channels": ["open", "staff", "full", "stage"],
                    "roles": {"staff": {"name": "Staff", "rank": 1, "permissions": {"a": 0, "d": 0}}}}],
                "channels": [
                    {"_id": "open", "channel_type": "TextChannel", "server": "s1", "name": "Open", "voice": {}},
                    {"_id": "staff", "channel_type": "TextChannel", "server": "s1", "name": "Staff", "voice": {},
                        "default_permissions": {"a": 0, "d": 1073741824},
                        "role_permissions": {"staff": {"a": 1073741824, "d": 0}}},
                    {"_id": "full", "channel_type": "TextChannel", "server": "s1", "name": "Duo", "voice": {"max_users": 1}},
                    {"_id": "stage", "channel_type": "TextChannel", "server": "s1", "name": "Stage", "voice": {},
                        "default_permissions": {"a": 0, "d": 2147483648u64}}
                ],
                "members": [
                    {"_id": {"server": "s1", "user": "me"}, "joined_at": "2026-01-01T00:00:00Z"},
                    {"_id": {"server": "s1", "user": "other"}, "joined_at": "2026-01-01T00:00:00Z", "roles": ["staff"]}
                ],
                "voice_states": [{"id": "full", "participants": [{"id": "other", "joined_at": 1}]}]
            }),
            None,
        );
        m
    }

    #[test]
    fn rooms_follow_permissions() {
        let m = rooms();
        assert_eq!(m.access("open"), Access::Open);
        assert!(matches!(m.access("staff"), Access::Closed(_)));
        assert_eq!(m.access("full"), Access::Full);
        assert_eq!(m.access("stage"), Access::ListenOnly);
    }

    #[test]
    fn live_changes_open_and_close_rooms() {
        let mut m = rooms();
        // given the Staff role: the staff room opens
        m.apply(&json!({"type": "ServerMemberUpdate", "id": {"server": "s1", "user": "me"}, "data": {"roles": ["staff"]}, "clear": []}), None);
        assert_eq!(m.access("staff"), Access::Open);
        // the role loses it in this room
        m.apply(&json!({"type": "ChannelUpdate", "id": "staff", "data": {"role_permissions": {}}, "clear": []}), None);
        assert!(matches!(m.access("staff"), Access::Closed(_)));
        // server mute: listen only everywhere
        m.apply(&json!({"type": "ServerMemberUpdate", "id": {"server": "s1", "user": "me"}, "data": {"can_publish": false}, "clear": []}), None);
        assert_eq!(m.access("open"), Access::ListenOnly);
        m.apply(&json!({"type": "ServerMemberUpdate", "id": {"server": "s1", "user": "me"}, "data": {}, "clear": ["CanPublish"]}), None);
        assert_eq!(m.access("open"), Access::Open);
        // a timeout closes every room, with the reason
        m.apply(&json!({"type": "ServerMemberUpdate", "id": {"server": "s1", "user": "me"}, "data": {"timeout": "2999-01-01T00:00:00Z"}, "clear": []}), None);
        assert_eq!(m.access("open"), Access::Closed("You are timed out on this server."));
        m.apply(&json!({"type": "ServerMemberUpdate", "id": {"server": "s1", "user": "me"}, "data": {}, "clear": ["Timeout"]}), None);
        assert_eq!(m.access("open"), Access::Open);
        // the server takes Connect from everyone
        m.apply(&json!({"type": "ServerUpdate", "id": "s1", "data": {"default_permissions": 1048576}, "clear": []}), None);
        assert!(matches!(m.access("open"), Access::Closed(_)));
        // a role made to give it back
        m.apply(&json!({"type": "ServerRoleUpdate", "id": "s1", "role_id": "staff", "data": {"permissions": {"a": 1073741824, "d": 0}}, "clear": []}), None);
        m.apply(&json!({"type": "ServerMemberUpdate", "id": {"server": "s1", "user": "me"}, "data": {"roles": ["staff"]}, "clear": []}), None);
        assert_ne!(m.access("open"), Access::Open); // no Speak from the default now
        assert_eq!(m.access("open"), Access::ListenOnly);
        m.apply(&json!({"type": "ServerRoleDelete", "id": "s1", "role_id": "staff"}), None);
        assert!(matches!(m.access("open"), Access::Closed(_)));
    }

    #[test]
    fn the_owner_and_staff_accounts_get_in_everywhere() {
        let mut m = rooms();
        m.servers[0].owner = "me".into();
        assert_eq!(m.access("staff"), Access::Open);
        assert_eq!(m.access("stage"), Access::Open);
        // the limit does not hold for those who may move people
        assert_eq!(m.access("full"), Access::Open);
    }

    #[test]
    fn the_owner_picks_the_rooms_chat() {
        let mut m = rooms();
        m.apply(&json!({"type": "ChannelCreate", "_id": "ids", "channel_type": "TextChannel", "server": "s1", "name": "game-ids"}), None);
        m.apply(&json!({"type": "ChannelCreate", "_id": "secret", "channel_type": "TextChannel", "server": "s1", "name": "staff-only",
            "default_permissions": {"a": 0, "d": 1048576}}), None);
        m.apply(&json!({"type": "ChannelCreate", "_id": "far", "channel_type": "TextChannel", "server": "s2", "name": "elsewhere"}), None);
        m.apply(&json!({"type": "ChannelCreate", "_id": "dm", "channel_type": "DirectMessage", "recipients": ["me", "other"]}), None);
        // no link: the room's own messages
        assert_eq!(m.chat_for("open"), Some(("open".into(), false)));
        // the owner links #game-ids
        m.apply(&json!({"type": "ChannelUpdate", "id": "open", "data": {"voice": {"chat": "ids"}}, "clear": []}), None);
        assert_eq!(m.channels["open"].chat.as_deref(), Some("ids"));
        assert_eq!(m.chat_for("open"), Some(("ids".into(), false)));
        assert_eq!(m.chat_rights("ids"), (true, true));
        // a link you may not see, one in another server, one that is gone: back to the room, and say so
        for target in ["secret", "far", "gone", "open"] {
            m.apply(&json!({"type": "ChannelUpdate", "id": "open", "data": {"voice": {"chat": target}}, "clear": []}), None);
            assert_eq!(m.chat_for("open"), Some(("open".into(), true)), "{target}");
        }
        assert_eq!(m.chat_rights("secret"), (false, false));
        // cleared again
        m.apply(&json!({"type": "ChannelUpdate", "id": "open", "data": {"voice": {"chat": ""}}, "clear": []}), None);
        assert_eq!(m.chat_for("open"), Some(("open".into(), false)));
        // DM calls chat in the DM; a text channel is no call
        assert_eq!(m.chat_for("dm"), Some(("dm".into(), false)));
        assert_eq!(m.chat_for("ids"), None);
    }

    #[test]
    fn blocking_someone_is_followed() {
        let mut m = model();
        assert!(!m.users["a"].blocked);
        m.apply(&json!({"type": "UserRelationship", "id": "me", "user": {"_id": "a", "username": "sam", "relationship": "Blocked"}}), None);
        assert!(m.users["a"].blocked);
        m.apply(&json!({"type": "UserRelationship", "id": "me", "user": {"_id": "a", "username": "sam", "relationship": "None"}}), None);
        assert!(!m.users["a"].blocked);
    }
}
