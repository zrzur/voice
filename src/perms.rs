//! Who may do what in a voice room: the same calculation as the Zrzur
//! server (crates/core/permissions/src/impl.rs, calculate_channel_permissions),
//! so the app shows a room as open only when the server will let you in,
//! and never asks the server for something it will refuse.
//!
//! The server stays the judge: it checks again on every join, and the voice
//! token it gives decides whether your microphone may be heard.

use serde_json::Value;
use std::collections::HashMap;

// Bits as on the Zrzur server (models/channel.rs). They differ from upstream.
pub const VIEW_CHANNEL: u64 = 1 << 20;
pub const READ_HISTORY: u64 = 1 << 21;
pub const SEND_MESSAGE: u64 = 1 << 22;
pub const MANAGE_MESSAGES: u64 = 1 << 23;
pub const REACT: u64 = 1 << 29;
pub const INVITE_OTHERS: u64 = 1 << 25;
pub const SEND_EMBEDS: u64 = 1 << 26;
pub const UPLOAD_FILES: u64 = 1 << 27;
pub const CONNECT: u64 = 1 << 30;
pub const SPEAK: u64 = 1 << 31;
pub const VIDEO: u64 = 1 << 32;
pub const MOVE_MEMBERS: u64 = 1 << 35;
pub const LISTEN: u64 = 1 << 36;
pub const ADMINISTRATOR: u64 = 1 << 46;
pub const GRANT_ALL_SAFE: u64 = 0x000F_FFFF_FFFF_FFFF;

/// What stays in a timeout: looking, nothing else.
const ALLOW_IN_TIMEOUT: u64 = VIEW_CHANNEL | READ_HISTORY;

/// The server's default for a server without its own (never missing in
/// practice; a missing field must not lock every room).
pub const DEFAULT_PERMISSION: u64 =
    VIEW_CHANNEL | READ_HISTORY | SEND_MESSAGE | INVITE_OTHERS | SEND_EMBEDS | UPLOAD_FILES | CONNECT | SPEAK | LISTEN | VIDEO;

/// Allow these, then deny those (`{ "a": .., "d": .. }` on the wire).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Override {
    pub allow: u64,
    pub deny: u64,
}

impl Override {
    pub fn parse(v: &Value) -> Option<Self> {
        if !v.is_object() {
            return None;
        }
        let bits = |x: &Value| x.as_u64().or_else(|| x.as_i64().map(|n| n as u64)).unwrap_or(0);
        Some(Self { allow: bits(&v["a"]), deny: bits(&v["d"]) })
    }

    pub fn parse_map(v: &Value) -> HashMap<String, Override> {
        v.as_object()
            .map(|m| m.iter().filter_map(|(k, o)| Some((k.clone(), Override::parse(o)?))).collect())
            .unwrap_or_default()
    }
}

fn apply(bits: &mut u64, o: Override) {
    *bits |= o.allow;
    *bits &= !o.deny;
}

#[derive(Clone, Debug)]
pub struct Role {
    /// 0 is the highest role; a higher rank is applied first and loses
    pub rank: i64,
    pub permissions: Override,
    /// Its name and colour (names of its members in the chat)
    pub name: String,
    pub colour: Option<String>,
}

/// A category's overrides, used by the channels that follow it.
#[derive(Clone, Debug, Default)]
pub struct Category {
    /// Its name, as a heading in the server's channel list
    pub title: String,
    pub channels: Vec<String>,
    pub default: Option<Override>,
    pub roles: HashMap<String, Override>,
}

/// What the server knows about you in one server.
#[derive(Clone, Debug)]
pub struct Membership {
    pub roles: Vec<String>,
    /// Timed out until this time (Unix seconds)
    pub timeout_until: Option<i64>,
    /// Server mute / server deafen: false = a moderator turned it off
    pub can_publish: bool,
    pub can_receive: bool,
}

impl Default for Membership {
    fn default() -> Self {
        Self { roles: Vec::new(), timeout_until: None, can_publish: true, can_receive: true }
    }
}

impl Membership {
    pub fn timed_out(&self, now: i64) -> bool {
        self.timeout_until.is_some_and(|t| t > now)
    }
}

/// The rules of one server voice room.
#[derive(Clone, Debug, Default)]
pub struct RoomRules {
    pub default: Option<Override>,
    pub roles: HashMap<String, Override>,
    /// Per-person overrides; they win over every role
    pub members: HashMap<String, Override>,
    /// Follows its category's permissions
    pub synced: bool,
    pub max_users: Option<usize>,
    /// A temporary room, made for this person
    pub temporary: Option<String>,
    pub locked: bool,
    pub hidden: bool,
    pub stage: bool,
}

impl RoomRules {
    pub fn parse(v: &Value) -> Self {
        let voice = &v["voice"];
        Self {
            default: Override::parse(&v["default_permissions"]),
            roles: Override::parse_map(&v["role_permissions"]),
            members: Override::parse_map(&v["member_permissions"]),
            synced: v["permissions_synced"].as_bool().unwrap_or(false),
            max_users: voice["max_users"].as_u64().map(|n| n as usize),
            temporary: voice["temporary"].as_str().map(str::to_string),
            locked: voice["locked"].as_bool().unwrap_or(false),
            hidden: voice["hidden"].as_bool().unwrap_or(false),
            stage: voice["stage"].as_bool().unwrap_or(false),
        }
    }

    /// A locked or hidden temporary room is closed to everyone it was not
    /// opened to (they get in through their own override).
    fn closed(&self) -> u64 {
        if self.temporary.is_none() {
            return 0;
        }
        let mut closed = 0;
        if self.locked {
            closed |= CONNECT;
        }
        if self.hidden {
            closed |= VIEW_CHANNEL | CONNECT;
        }
        closed
    }
}

/// Everything about one server that permissions need.
pub struct ServerRules<'a> {
    pub owner: &'a str,
    pub default: u64,
    pub roles: &'a HashMap<String, Role>,
    pub categories: &'a [Category],
}

impl ServerRules<'_> {
    /// Your roles' overrides, lowest first (the highest role applies last).
    fn ordered<'b>(&self, member: &Membership, overrides: impl Fn(&str) -> Option<&'b Override>) -> Vec<Override> {
        let mut list: Vec<(i64, Override)> = member
            .roles
            .iter()
            .filter_map(|id| Some((self.roles.get(id)?.rank, *overrides(id)?)))
            .collect();
        list.sort_by_key(|a| std::cmp::Reverse(a.0));
        list.into_iter().map(|(_, o)| o).collect()
    }

    fn server_roles(&self, member: &Membership) -> Vec<Override> {
        let mut list: Vec<(i64, Override)> = member
            .roles
            .iter()
            .filter_map(|id| self.roles.get(id).map(|r| (r.rank, r.permissions)))
            .collect();
        list.sort_by_key(|a| std::cmp::Reverse(a.0));
        list.into_iter().map(|(_, o)| o).collect()
    }

    fn in_server(&self, member: &Membership) -> u64 {
        let mut bits = self.default;
        for o in self.server_roles(member) {
            apply(&mut bits, o);
        }
        bits
    }
}

/// Your permissions in one server voice room (as calculate_channel_permissions).
pub fn room_permissions(
    me: &str,
    privileged: bool,
    server: &ServerRules,
    member: Option<&Membership>,
    channel_id: &str,
    room: &RoomRules,
    now: i64,
) -> u64 {
    if privileged || server.owner == me {
        return GRANT_ALL_SAFE;
    }
    let Some(member) = member else { return 0 };

    let administrator = server.in_server(member) & ADMINISTRATOR != 0;
    let mut bits = if administrator { GRANT_ALL_SAFE } else { granted_in_channel(me, server, member, channel_id, room) };

    // server mute is the microphone; server deafen is hearing
    if !member.can_publish {
        bits &= !SPEAK;
    }
    if !member.can_receive {
        bits &= !LISTEN;
    }
    if !administrator && member.timed_out(now) {
        bits &= ALLOW_IN_TIMEOUT;
    }
    if bits & VIEW_CHANNEL == 0 {
        return 0;
    }
    bits
}

fn granted_in_channel(me: &str, server: &ServerRules, member: &Membership, channel_id: &str, room: &RoomRules) -> u64 {
    // a channel synced with its category uses the category's overrides
    let category = if room.synced {
        server.categories.iter().find(|c| c.channels.iter().any(|id| id == channel_id))
    } else {
        None
    };
    let (default, role_overrides) = match category {
        Some(c) => (c.default, &c.roles),
        None => (room.default, &room.roles),
    };

    // a moderator (Move Members from the server's roles) still gets into a
    // closed room
    let closed = room.closed();
    let moderator = server.in_server(member) & MOVE_MEMBERS != 0;

    let mut bits = server.default;
    let mut channel_default = default.unwrap_or_default();
    if moderator {
        channel_default.deny &= !closed;
    }
    apply(&mut bits, channel_default);
    for o in server.server_roles(member) {
        apply(&mut bits, o);
    }
    for o in server.ordered(member, |id| role_overrides.get(id)) {
        apply(&mut bits, o);
    }
    if closed != 0 && !moderator {
        bits &= !closed;
    }
    if let Some(o) = room.members.get(me) {
        apply(&mut bits, *o);
    }
    bits
}

/// A server time (`2026-12-05T12:30:00.000Z`) as Unix seconds.
pub fn parse_time(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.len() < 19 {
        return None;
    }
    let num = |a: usize, n: usize| -> Option<i64> { std::str::from_utf8(&b[a..a + n]).ok()?.parse().ok() };
    let (y, mo, d) = (num(0, 4)?, num(5, 2)?, num(8, 2)?);
    let (h, mi, sec) = (num(11, 2)?, num(14, 2)?, num(17, 2)?);
    // days from 1970-01-01 (Howard Hinnant's days_from_civil)
    let y2 = if mo <= 2 { y - 1 } else { y };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let doy = (153 * (if mo > 2 { mo - 3 } else { mo + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    // a zone other than Z: +hh:mm after the seconds and fraction
    let rest = &s[19..];
    let rest = rest.trim_start_matches(|c: char| c == '.' || c.is_ascii_digit());
    let offset = match rest.as_bytes().first() {
        Some(b'+') | Some(b'-') if rest.len() >= 6 => {
            let sign = if rest.starts_with('-') { -1 } else { 1 };
            let oh: i64 = rest[1..3].parse().ok()?;
            let om: i64 = rest[4..6].parse().ok()?;
            sign * (oh * 3600 + om * 60)
        }
        _ => 0,
    };
    Some(days * 86_400 + h * 3600 + mi * 60 + sec - offset)
}

pub fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roles() -> HashMap<String, Role> {
        let mut r = HashMap::new();
        // rank 0 = top
        r.insert("mod".into(), Role { rank: 0, permissions: Override { allow: MOVE_MEMBERS, deny: 0 }, name: String::new(), colour: None });
        r.insert("vip".into(), Role { rank: 1, permissions: Override { allow: CONNECT, deny: 0 }, name: String::new(), colour: None });
        r.insert("muted".into(), Role { rank: 2, permissions: Override { allow: 0, deny: SPEAK }, name: String::new(), colour: None });
        r.insert("admin".into(), Role { rank: 3, permissions: Override { allow: ADMINISTRATOR, deny: 0 }, name: String::new(), colour: None });
        r
    }

    fn member(roles: &[&str]) -> Membership {
        Membership { roles: roles.iter().map(|s| s.to_string()).collect(), ..Default::default() }
    }

    fn calc(member: Option<&Membership>, room: &RoomRules, cats: &[Category]) -> u64 {
        let r = roles();
        let server = ServerRules { owner: "boss", default: DEFAULT_PERMISSION, roles: &r, categories: cats };
        room_permissions("me", false, &server, member, "v1", room, 1_000)
    }

    #[test]
    fn everyone_gets_the_default() {
        let p = calc(Some(&member(&[])), &RoomRules::default(), &[]);
        assert!(p & CONNECT != 0 && p & SPEAK != 0 && p & LISTEN != 0);
        // not a member: nothing
        assert_eq!(calc(None, &RoomRules::default(), &[]), 0);
    }

    #[test]
    fn a_room_closed_to_everyone_opens_for_a_role() {
        let room = RoomRules {
            default: Some(Override { allow: 0, deny: CONNECT }),
            roles: [("vip".to_string(), Override { allow: CONNECT, deny: 0 })].into(),
            ..Default::default()
        };
        assert_eq!(calc(Some(&member(&[])), &room, &[]) & CONNECT, 0);
        assert_ne!(calc(Some(&member(&["vip"])), &room, &[]) & CONNECT, 0);
    }

    #[test]
    fn a_hidden_room_is_nothing_at_all() {
        let room = RoomRules { default: Some(Override { allow: 0, deny: VIEW_CHANNEL }), ..Default::default() };
        assert_eq!(calc(Some(&member(&[])), &room, &[]), 0);
    }

    #[test]
    fn the_higher_role_wins_and_a_person_override_wins_over_all() {
        // vip (rank 1) allows Connect after "muted" (rank 2) denied Speak
        let room = RoomRules {
            roles: [
                ("muted".to_string(), Override { allow: 0, deny: CONNECT }),
                ("vip".to_string(), Override { allow: CONNECT, deny: 0 }),
            ]
            .into(),
            ..Default::default()
        };
        let p = calc(Some(&member(&["muted", "vip"])), &room, &[]);
        assert_ne!(p & CONNECT, 0);
        assert_eq!(p & SPEAK, 0); // the server role "muted" denies Speak
        let mut room = room;
        room.members.insert("me".into(), Override { allow: SPEAK, deny: CONNECT });
        let p = calc(Some(&member(&["muted", "vip"])), &room, &[]);
        assert_eq!(p & CONNECT, 0);
        assert_ne!(p & SPEAK, 0);
    }

    #[test]
    fn administrator_and_owner_get_everything() {
        let room = RoomRules { default: Some(Override { allow: 0, deny: VIEW_CHANNEL | CONNECT }), ..Default::default() };
        assert_eq!(calc(Some(&member(&["admin"])), &room, &[]), GRANT_ALL_SAFE);
        let r = roles();
        let server = ServerRules { owner: "me", default: 0, roles: &r, categories: &[] };
        assert_eq!(room_permissions("me", false, &server, None, "v1", &room, 0), GRANT_ALL_SAFE);
    }

    #[test]
    fn server_mute_deafen_and_timeout() {
        let mut m = member(&[]);
        m.can_publish = false;
        m.can_receive = false;
        let p = calc(Some(&m), &RoomRules::default(), &[]);
        assert_eq!(p & (SPEAK | LISTEN), 0);
        assert_ne!(p & CONNECT, 0);
        let mut m = member(&[]);
        m.timeout_until = Some(2_000);
        let p = calc(Some(&m), &RoomRules::default(), &[]);
        assert_eq!(p, VIEW_CHANNEL | READ_HISTORY);
        m.timeout_until = Some(500); // over
        assert_ne!(calc(Some(&m), &RoomRules::default(), &[]) & CONNECT, 0);
    }

    #[test]
    fn a_synced_room_uses_its_category() {
        let cats = vec![Category {
            channels: vec!["v1".into()],
            default: Some(Override { allow: 0, deny: CONNECT }),
            roles: HashMap::new(),
            ..Default::default()
        }];
        let own = RoomRules { synced: true, ..Default::default() };
        assert_eq!(calc(Some(&member(&[])), &own, &cats) & CONNECT, 0);
        let unsynced = RoomRules { synced: false, ..Default::default() };
        assert_ne!(calc(Some(&member(&[])), &unsynced, &cats) & CONNECT, 0);
    }

    #[test]
    fn a_locked_temporary_room() {
        let room = RoomRules { temporary: Some("friend".into()), locked: true, ..Default::default() };
        assert_eq!(calc(Some(&member(&[])), &room, &[]) & CONNECT, 0);
        // a moderator still gets in
        assert_ne!(calc(Some(&member(&["mod"])), &room, &[]) & CONNECT, 0);
        // so does someone it was opened to
        let mut room = room;
        room.members.insert("me".into(), Override { allow: CONNECT | VIEW_CHANNEL, deny: 0 });
        assert_ne!(calc(Some(&member(&[])), &room, &[]) & CONNECT, 0);
    }

    #[test]
    fn reads_server_times() {
        assert_eq!(parse_time("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_time("2026-12-05T12:30:15.123Z"), Some(1_796_473_815));
        assert_eq!(parse_time("2026-12-05T13:30:15+01:00"), Some(1_796_473_815));
        assert_eq!(parse_time("bad"), None);
    }
}
