//! Messages as the Zrzur app shows them: its markdown turned into what
//! Slint's StyledText draws (bold, italic, underline, strike, code, links,
//! coloured mentions), times ("Today at 17:45"), file sizes and system
//! messages in words.
//!
//! What StyledText cannot draw (headings, quotes, code blocks, pictures,
//! HTML) is turned into what it can here, so a message never fails to
//! show; if it still does, the plain text is shown (see `styled`).

use chrono::{Datelike, Local, TimeZone};

/// Mentions and channel links, as in the web app (`--z-mention-text`)
pub const MENTION: &str = "#FFADD4";
/// Quotes and other quieter text (`fg-secondary`, `fg-muted`)
const SECONDARY: &str = "#A1A5B8";
const MUTED: &str = "#979BB1";

/// Names for the ids a message refers to
pub struct Names<'a> {
    pub user: &'a dyn Fn(&str) -> Option<String>,
    pub channel: &'a dyn Fn(&str) -> Option<String>,
    /// A role's name and colour (`#rrggbb`)
    pub role: &'a dyn Fn(&str) -> Option<(String, Option<String>)>,
    /// A server emoji's name
    pub emoji: &'a dyn Fn(&str) -> Option<String>,
}

/// A link that reveals the message's spoilers (handled by the app, never
/// opened)
pub const SPOILER_LINK: &str = "zrzur-spoiler:";

/// Text as written, safe inside markdown: every sign that means something
/// there is escaped
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    for c in text.chars() {
        if matches!(c, '\\' | '`' | '*' | '_' | '[' | ']' | '(' | ')' | '<' | '>' | '#' | '~' | '|' | '!' | '&' | '-' | '+' | '.' | '=') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

fn font(colour: &str, inner: &str) -> String {
    format!("<font color=\"{colour}\">{inner}</font>")
}

/// A plain `#rrggbb` colour from what a role or embed carries (it may be
/// any CSS colour or a gradient: the first plain hex colour in it is used)
pub fn hex_colour(css: &str) -> Option<String> {
    let at = css.find('#')?;
    let hex: String = css[at + 1..].chars().take_while(|c| c.is_ascii_hexdigit()).collect();
    match hex.len() {
        6 => Some(format!("#{}", hex.to_ascii_uppercase())),
        3 => Some(format!("#{}", hex.chars().flat_map(|c| [c, c]).collect::<String>().to_ascii_uppercase())),
        _ => None,
    }
}

/// `<t:1700000000:R>`: a time written for everyone in their own zone
fn timestamp(inner: &str) -> Option<String> {
    let mut parts = inner.splitn(2, ':');
    let secs: i64 = parts.next()?.parse().ok()?;
    let style = parts.next().unwrap_or("f");
    let t = Local.timestamp_opt(secs, 0).single()?;
    Some(match style {
        "t" => t.format("%H:%M").to_string(),
        "T" => t.format("%H:%M:%S").to_string(),
        "d" => t.format("%d/%m/%Y").to_string(),
        "D" => t.format("%-d %B %Y").to_string(),
        "F" => t.format("%A, %-d %B %Y %H:%M").to_string(),
        "s" => t.format("%d/%m/%Y %H:%M").to_string(),
        "S" => t.format("%d/%m/%Y %H:%M:%S").to_string(),
        "R" => relative(secs * 1000, now_ms()),
        _ => t.format("%-d %B %Y %H:%M").to_string(),
    })
}

/// "in 5 minutes", "3 hours ago"
pub fn relative(at_ms: i64, now: i64) -> String {
    let secs = (at_ms - now) / 1000;
    let (n, unit) = match secs.unsigned_abs() {
        0..=44 => return "now".into(),
        45..=2_699 => ((secs.unsigned_abs() + 30) / 60, "minute"),
        2_700..=79_199 => ((secs.unsigned_abs() + 1_800) / 3_600, "hour"),
        79_200..=2_591_999 => ((secs.unsigned_abs() + 43_200) / 86_400, "day"),
        2_592_000..=31_535_999 => ((secs.unsigned_abs() + 1_296_000) / 2_592_000, "month"),
        _ => ((secs.unsigned_abs() + 15_768_000) / 31_536_000, "year"),
    };
    let unit = if n == 1 { unit.to_string() } else { format!("{unit}s") };
    if secs > 0 {
        format!("in {n} {unit}")
    } else {
        format!("{n} {unit} ago")
    }
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// Where a link-like word ends: at a space, or a sign that closes it
fn url_end(s: &str) -> usize {
    let mut end = s.find(|c: char| c.is_whitespace() || c == '<' || c == '>').unwrap_or(s.len());
    // a sentence's end is not part of the link
    while end > 0 && s[..end].ends_with(['.', ',', ':', ';', '!', '?', '\'', '"']) {
        end -= 1;
    }
    // a closing bracket only belongs to the link when it opened one
    while end > 0 && s[..end].ends_with(')') && s[..end].matches('(').count() < s[..end].matches(')').count() {
        end -= 1;
    }
    end
}

fn link(url: &str) -> String {
    format!("[{}](<{}>)", escape(url), url.replace(['<', '>'], ""))
}

/// One line of text (outside code), with its marks kept and everything
/// Zrzur-specific turned into what StyledText draws
fn inline(text: &str, names: &Names, spoilers: bool) -> String {
    let mut out = String::with_capacity(text.len() + 16);
    let mut rest = text;
    let mut underline_open = false;
    // `__` pairs: underline in Zrzur (bold in plain markdown); an odd one
    // stays as written
    let underlines = text.matches("__").count();
    let mut underline_left = underlines - underlines % 2;
    while let Some(c) = rest.chars().next() {
        let len = c.len_utf8();
        if rest.starts_with("__") && (underline_open || underline_left >= 2) {
            out.push_str(if underline_open { "</u>" } else { "<u>" });
            underline_open = !underline_open;
            underline_left -= 1;
            rest = &rest[2..];
            continue;
        }
        if rest.starts_with("||") {
            if let Some(end) = rest[2..].find("||") {
                let inner = &rest[2..2 + end];
                if spoilers {
                    out.push_str(&inline(inner, names, true));
                } else {
                    // hidden until clicked, like the web app's spoiler
                    let dots = "▒".repeat(inner.chars().count().clamp(3, 12));
                    out.push_str(&format!("[{dots}]({SPOILER_LINK})"));
                }
                rest = &rest[2 + end + 2..];
                continue;
            }
        }
        if c == '<' {
            if let Some(end) = rest.find('>') {
                let inner = &rest[1..end];
                let piece = if let Some(id) = inner.strip_prefix("@&").or_else(|| inner.strip_prefix('%')) {
                    crate::chat::is_id(id).then(|| match (names.role)(id) {
                        Some((name, colour)) => font(colour.as_deref().unwrap_or(MENTION), &format!("**@{}**", escape(&name))),
                        None => font(MENTION, "**@role**"),
                    })
                } else if let Some(id) = inner.strip_prefix('@') {
                    crate::chat::is_id(id).then(|| {
                        let name = (names.user)(id).unwrap_or_else(|| "Unknown user".into());
                        font(MENTION, &format!("**@{}**", escape(&name)))
                    })
                } else if let Some(id) = inner.strip_prefix('#') {
                    crate::chat::is_id(id).then(|| {
                        let name = (names.channel)(id).unwrap_or_else(|| "Private channel".into());
                        font(MENTION, &format!("**#{}**", escape(&name)))
                    })
                } else if let Some(t) = inner.strip_prefix("t:") {
                    timestamp(t).map(|t| format!("`{t}`"))
                } else if inner.starts_with("http://") || inner.starts_with("https://") {
                    (!inner.contains(char::is_whitespace)).then(|| link(inner))
                } else {
                    None
                };
                if let Some(piece) = piece {
                    out.push_str(&piece);
                    rest = &rest[end + 1..];
                    continue;
                }
            }
            out.push_str("\\<");
            rest = &rest[1..];
            continue;
        }
        if c == ':' {
            // a server emoji: `:01ABC…:`
            let tail = &rest[1..];
            if tail.len() > 26 && tail.as_bytes()[26] == b':' && crate::chat::is_id(&tail[..26]) {
                let name = (names.emoji)(&tail[..26]).unwrap_or_else(|| "emoji".into());
                out.push_str(&format!(":{}:", escape(&name)));
                rest = &tail[27..];
                continue;
            }
        }
        if c == '@' {
            for word in ["@everyone", "@here", "@online"] {
                if rest.starts_with(word) {
                    out.push_str(&font(MENTION, &format!("**\\{word}**")));
                    rest = &rest[word.len()..];
                    break;
                }
            }
            if !rest.starts_with('@') {
                continue;
            }
        }
        // a plain address: a link
        if (rest.starts_with("http://") || rest.starts_with("https://")) && !out.ends_with("](") && !out.ends_with("](<") {
            let end = url_end(rest);
            if end > 8 {
                out.push_str(&link(&rest[..end]));
                rest = &rest[end..];
                continue;
            }
        }
        // a written `[text](link)`: kept (StyledText draws it); the address
        // part is not linked again
        if c == ']' && rest[1..].starts_with('(') {
            if let Some(close) = rest.find(')') {
                out.push_str(&rest[..=close].replace('<', "").replace('>', ""));
                rest = &rest[close + 1..];
                continue;
            }
        }
        if c == '!' && rest[1..].starts_with('[') {
            // a picture in markdown: shown as its link
            out.push_str("\\!");
            rest = &rest[1..];
            continue;
        }
        if c == '&' {
            out.push_str("\\&");
            rest = &rest[1..];
            continue;
        }
        out.push(c);
        rest = &rest[len..];
    }
    if underline_open {
        out.push_str("</u>");
    }
    out
}

/// Code spans (`` `x` ``) kept as they are, the rest through `inline`
fn line_with_code(line: &str, names: &Names, spoilers: bool) -> String {
    let mut out = String::new();
    let mut rest = line;
    while let Some(start) = rest.find('`') {
        let ticks = rest[start..].chars().take_while(|c| *c == '`').count();
        let fence = &rest[start..start + ticks];
        let after = &rest[start + ticks..];
        match after.find(fence) {
            Some(end) => {
                out.push_str(&inline(&rest[..start], names, spoilers));
                let code = &after[..end];
                out.push_str(&code_span(code));
                rest = &after[end + ticks..];
            }
            None => {
                out.push_str(&inline(&rest[..start], names, spoilers));
                out.push_str(&"\\`".repeat(ticks));
                rest = after;
            }
        }
    }
    out.push_str(&inline(rest, names, spoilers));
    out
}

/// Text shown as code, whatever backticks it holds
fn code_span(code: &str) -> String {
    if code.trim().is_empty() {
        return String::new();
    }
    let longest = code.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest + 1);
    let pad = if code.starts_with('`') || code.ends_with('`') { " " } else { "" };
    format!("{fence}{pad}{code}{pad}{fence}")
}

/// A line made only of `-`, `*`, `_` or `=` would be a rule or a heading's
/// underline in markdown (StyledText draws neither): shown as written
fn is_rule_like(line: &str) -> bool {
    let t = line.trim();
    t.len() >= 2 && t.chars().all(|c| matches!(c, '-' | '*' | '_' | '=' | ' '))
}

/// A message's text as StyledText markdown. `spoilers`: show them.
pub fn to_markdown(content: &str, names: &Names, spoilers: bool) -> String {
    let mut lines = Vec::new();
    let mut in_code = false;
    for raw in content.lines() {
        if raw.trim_start().starts_with("```") {
            in_code = !in_code;
            continue;
        }
        if in_code {
            // a code block: each line as code (StyledText has no blocks)
            lines.push(if raw.trim().is_empty() { "\u{a0}".to_string() } else { code_span(raw) });
            continue;
        }
        // more than three spaces would make a code block
        let spaces = raw.len() - raw.trim_start_matches(' ').len();
        let line = &raw[spaces.saturating_sub(spaces.min(3))..];
        let line = if spaces > 3 { &raw[spaces - 3..] } else { line };
        let trimmed = line.trim_start();
        let out = if trimmed.is_empty() {
            // an empty line between paragraphs
            "\u{a0}".to_string()
        } else if is_rule_like(trimmed) {
            escape(trimmed)
        } else if let Some(small) = trimmed.strip_prefix("-# ") {
            font(MUTED, &line_with_code(small, names, spoilers))
        } else if trimmed.starts_with('#') && trimmed.trim_start_matches('#').starts_with(' ') && trimmed.len() - trimmed.trim_start_matches('#').len() <= 6 {
            format!("**{}**", line_with_code(trimmed.trim_start_matches('#').trim(), names, spoilers))
        } else if let Some(quote) = trimmed.strip_prefix('>') {
            let quote = quote.trim_start_matches('>').trim_start();
            let body = if quote.is_empty() { "\u{a0}".to_string() } else { line_with_code(quote, names, spoilers) };
            font(SECONDARY, &format!("┃ {body}"))
        } else {
            line_with_code(line, names, spoilers)
        };
        lines.push(out);
    }
    // drop empty lines at the start and end
    while lines.first().is_some_and(|l| l == "\u{a0}") {
        lines.remove(0);
    }
    while lines.last().is_some_and(|l| l == "\u{a0}") {
        lines.pop();
    }
    lines.join("\n")
}

/// The message as StyledText; the plain words when the markdown can't be
/// drawn (it should always can: this is the safety net)
pub fn styled(content: &str, names: &Names, spoilers: bool) -> slint::StyledText {
    let md = to_markdown(content, names, spoilers);
    match slint::StyledText::from_markdown(&md) {
        Ok(t) => t,
        Err(e) => {
            log::debug!("message markdown not drawn ({e}); plain text shown");
            slint::StyledText::from_plain_text(&plain(content, names))
        }
    }
}

/// The message's words without marks, ids by name (reply lines, copying,
/// the screen reader)
pub fn plain(content: &str, names: &Names) -> String {
    let mut out = String::with_capacity(content.len());
    let mut rest = content;
    while let Some(start) = rest.find('<') {
        out.push_str(&rest[..start]);
        let tail = &rest[start..];
        let Some(end) = tail.find('>') else {
            out.push_str(tail);
            rest = "";
            break;
        };
        let inner = &tail[1..end];
        let named = if let Some(id) = inner.strip_prefix("@&").or_else(|| inner.strip_prefix('%')) {
            crate::chat::is_id(id).then(|| format!("@{}", (names.role)(id).map(|r| r.0).unwrap_or_else(|| "role".into())))
        } else if let Some(id) = inner.strip_prefix('@') {
            crate::chat::is_id(id).then(|| format!("@{}", (names.user)(id).unwrap_or_else(|| "Unknown user".into())))
        } else if let Some(id) = inner.strip_prefix('#') {
            crate::chat::is_id(id).then(|| format!("#{}", (names.channel)(id).unwrap_or_else(|| "channel".into())))
        } else if let Some(t) = inner.strip_prefix("t:") {
            timestamp(t)
        } else {
            None
        };
        match named {
            Some(n) => out.push_str(&n),
            None => out.push_str(&tail[..=end]),
        }
        rest = &tail[end + 1..];
    }
    out.push_str(rest);
    // server emoji by name, spoilers hidden, marks dropped
    let mut s = String::with_capacity(out.len());
    let mut r = out.as_str();
    while let Some(start) = r.find(':') {
        let tail = &r[start + 1..];
        if tail.len() > 26 && tail.as_bytes()[26] == b':' && crate::chat::is_id(&tail[..26]) {
            s.push_str(&r[..start]);
            s.push_str(&format!(":{}:", (names.emoji)(&tail[..26]).unwrap_or_else(|| "emoji".into())));
            r = &tail[27..];
        } else {
            s.push_str(&r[..=start]);
            r = tail;
        }
    }
    s.push_str(r);
    let mut hidden = String::new();
    for (i, part) in s.split("||").enumerate() {
        hidden.push_str(if i % 2 == 1 && s.matches("||").count() >= 2 * i.div_ceil(2) { "▒▒▒" } else { part });
    }
    hidden.replace("**", "").replace("__", "").replace("~~", "").replace("```", "")
}

/// One line for a reply: no line breaks, at most 128 characters (as the web)
pub fn one_line(text: &str) -> String {
    let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() > 128 {
        format!("{}…", flat.chars().take(128).collect::<String>())
    } else {
        flat
    }
}

/// "Today at 17:45", "Yesterday at 09:02", "Last Monday at 21:10",
/// "06/12/2026" (the web app's calendar time, British English)
pub fn calendar(ms: i64, now: i64) -> String {
    let (Some(t), Some(n)) = (Local.timestamp_millis_opt(ms).single(), Local.timestamp_millis_opt(now).single()) else {
        return String::new();
    };
    let days = n.date_naive().signed_duration_since(t.date_naive()).num_days();
    let clock = t.format("%H:%M");
    match days {
        0 => format!("Today at {clock}"),
        1 => format!("Yesterday at {clock}"),
        2..=6 => format!("Last {} at {clock}", t.format("%A")),
        -1 => format!("Tomorrow at {clock}"),
        _ => t.format("%d/%m/%Y").to_string(),
    }
}

/// "17:45"
pub fn clock(ms: i64) -> String {
    Local.timestamp_millis_opt(ms).single().map(|t| t.format("%H:%M").to_string()).unwrap_or_default()
}

/// "6 December 2026" (the line between days)
pub fn day(ms: i64) -> String {
    Local.timestamp_millis_opt(ms).single().map(|t| t.format("%-d %B %Y").to_string()).unwrap_or_default()
}

/// The same calendar day here
pub fn same_day(a: i64, b: i64) -> bool {
    match (Local.timestamp_millis_opt(a).single(), Local.timestamp_millis_opt(b).single()) {
        (Some(a), Some(b)) => (a.year(), a.ordinal()) == (b.year(), b.ordinal()),
        _ => true,
    }
}

/// "52.73 KB", "1.2 MB" (as the web app: up to two decimals)
pub fn file_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut size = bytes as f64;
    let mut unit = 0;
    while size >= 1000.0 && unit < UNITS.len() - 1 {
        size /= 1000.0;
        unit += 1;
    }
    let text = format!("{size:.2}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    format!("{text} {}", UNITS[unit])
}

/// What a system message shows: which icon (see app.slint `SystemIcon`),
/// whether it is a "bad" one (red), and the words
pub struct System {
    pub icon: i32,
    pub tone: i32,
    pub text: String,
}

/// Icons for system messages
pub mod icon {
    pub const PLUS: i32 = 0;
    pub const MINUS: i32 = 1;
    pub const ARROW_IN: i32 = 2;
    pub const ARROW_OUT: i32 = 3;
    pub const CROSS: i32 = 4;
    pub const BAN: i32 = 5;
    pub const HASH: i32 = 6;
    pub const PIN: i32 = 7;
    pub const PHONE: i32 = 8;
    pub const PHONE_MISSED: i32 = 9;
    pub const KEY: i32 = 10;
    pub const CHAT: i32 = 11;
    pub const SHIELD: i32 = 12;
    pub const CALENDAR: i32 = 13;
}

/// Tones: 0 accent, 1 red, 2 warning, 3 teal, 4 muted
pub fn system(s: &serde_json::Value, name: impl Fn(&str) -> String, in_server: bool) -> Option<System> {
    use icon::*;
    let who = |key: &str| name(s[key].as_str().unwrap_or_default());
    let (icon, tone, text) = match s["type"].as_str()? {
        "text" => (CHAT, 4, s["content"].as_str()?.to_string()),
        "user_added" => (PLUS, 0, format!("{} has been added by {}", who("id"), who("by"))),
        "user_remove" => (CROSS, 0, format!("{} has been removed by {}", who("id"), who("by"))),
        "user_joined" => (ARROW_IN, 0, format!("{} joined the server", who("id"))),
        "user_left" if in_server => (ARROW_OUT, 1, format!("{} left the server", who("id"))),
        "user_left" => (MINUS, 1, format!("{} left the group", who("id"))),
        "user_kicked" => (CROSS, 1, format!("{} has been kicked from the server", who("id"))),
        "user_banned" => (BAN, 1, format!("{} has been banned from the server", who("id"))),
        "channel_renamed" => (HASH, 0, format!("{} updated the group name to {}", who("by"), s["name"].as_str().unwrap_or_default())),
        "channel_description_changed" => (HASH, 0, format!("{} updated the group description", who("by"))),
        "channel_icon_changed" => (HASH, 0, format!("{} updated the group icon", who("by"))),
        "channel_ownership_changed" => (KEY, 0, format!("{} transferred group ownership to {}", who("from"), who("to"))),
        "message_pinned" => (PIN, 0, format!("{} pinned a message", who("by"))),
        "message_unpinned" => (PIN, 0, format!("{} unpinned a message", who("by"))),
        "call_started" if s["missed"].as_bool() == Some(true) => (PHONE_MISSED, 0, format!("Missed call from {}", who("by"))),
        "call_started" => match s["duration_secs"].as_u64().or_else(|| s["duration"].as_u64()) {
            Some(secs) => (PHONE, 0, format!("{} started a call that lasted {}", who("by"), duration(secs))),
            None => (PHONE, 0, format!("{} started a call", who("by"))),
        },
        "event_started" => (CALENDAR, 3, format!("The event {} has started.", s["title"].as_str().unwrap_or("event"))),
        "automod_alert" => (SHIELD, 2, format!("AutoMod flagged {}", who("user"))),
        "raid_alert" => (SHIELD, 2, "Possible raid: many people joined at once".to_string()),
        _ => return None,
    };
    Some(System { icon, tone, text })
}

fn duration(secs: u64) -> String {
    match secs {
        0..=59 => format!("{secs}s"),
        60..=3599 => format!("{}m {}s", secs / 60, secs % 60),
        _ => format!("{}h {}m", secs / 3600, secs % 3600 / 60),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names<'a>(
        user: &'a dyn Fn(&str) -> Option<String>,
        channel: &'a dyn Fn(&str) -> Option<String>,
    ) -> Names<'a> {
        Names { user, channel, role: &|_| Some(("Mods".into(), Some("#00FF00".into()))), emoji: &|_| Some("party".into()) }
    }

    const U: &str = "01HZZZZZZZZZZZZZZZZZZZZZZA";
    const C: &str = "01HYYYYYYYYYYYYYYYYYYYYYYB";

    fn md(text: &str) -> String {
        let user = |id: &str| (id == U).then(|| "Maher".to_string());
        let channel = |id: &str| (id == C).then(|| "game-ids".to_string());
        to_markdown(text, &names(&user, &channel), false)
    }

    /// Every message must parse in StyledText: no error, whatever it holds
    fn draws(text: &str) {
        let m = md(text);
        assert!(slint::StyledText::from_markdown(&m).is_ok(), "{text:?} -> {m:?}");
    }

    #[test]
    fn mentions_and_channels_are_coloured_names() {
        assert_eq!(md(&format!("hi <@{U}>")), "hi <font color=\"#FFADD4\">**@Maher**</font>");
        assert_eq!(md(&format!("see <#{C}>")), "see <font color=\"#FFADD4\">**#game\\-ids**</font>");
        assert_eq!(md("<%01HQQQQQQQQQQQQQQQQQQQQQQQ>"), "<font color=\"#00FF00\">**@Mods**</font>");
        assert!(md("ping @everyone").contains("**\\@everyone**"));
    }

    #[test]
    fn zrzur_marks_become_styled_text() {
        assert_eq!(md("__under__"), "<u>under</u>");
        assert_eq!(md("a__b"), "a__b");
        assert_eq!(md("# Title"), "**Title**");
        assert_eq!(md("> said"), "<font color=\"#A1A5B8\">┃ said</font>");
        assert_eq!(md("-# small"), "<font color=\"#979BB1\">small</font>");
        assert_eq!(md("a < b & c"), "a \\< b \\& c");
        assert_eq!(md("go https://zrzur.com/x."), "go [https://zrzur\\.com/x](<https://zrzur.com/x>).");
        assert_eq!(md("||secret||"), "[▒▒▒▒▒▒](zrzur-spoiler:)");
        assert_eq!(md("gg :01HQQQQQQQQQQQQQQQQQQQQQQQ:"), "gg :party:");
        assert_eq!(md("```\nlet a = `b`;\n```"), "``let a = `b`;``");
    }

    #[test]
    fn anything_people_write_is_drawn() {
        for text in [
            "plain", "**bold** *it* ~~strike~~ `code`", "# heading\n## two", "> quote\n>> nested", "---", "===",
            "    indented code", "```rust\nfn main() {}\n```", "<div>html</div>", "<b>bold</b>", "![pic](https://x/y.png)",
            "[link](https://zrzur.com)", "| a | b |\n|---|---|", "1. one\n2. two\n- dot", "a\n\n\nb", "<t:1796000000:R>",
            "<t:bad>", "* * *", "\\", "`", "``", "***", "__a", "||open", "<@", "<https://zrzur.com/a?b=(c)>",
            "مرحبا **بالجميع** <https://zrzur.com>", "&amp; &lt;", "a_b_c snake_case", "1) x", "+ plus",
            "<font color=\"red\">x</font>", "line one\nline two", "[x](javascript:alert(1))",
        ] {
            draws(text);
        }
    }

    #[test]
    fn plain_text_for_replies() {
        let user = |id: &str| (id == U).then(|| "Maher".to_string());
        let channel = |_: &str| None;
        let n = names(&user, &channel);
        assert_eq!(plain(&format!("**hi** <@{U}> ||x||"), &n), "hi @Maher ▒▒▒");
        assert_eq!(one_line("a\n\nb   c"), "a b c");
        assert_eq!(one_line(&"x".repeat(200)).chars().count(), 129);
    }

    #[test]
    fn times_sizes_colours() {
        let now = Local.with_ymd_and_hms(2026, 12, 6, 18, 0, 0).unwrap().timestamp_millis();
        let at = |d: u32, h: u32, m: u32| Local.with_ymd_and_hms(2026, 12, d, h, m, 0).unwrap().timestamp_millis();
        assert_eq!(calendar(at(6, 17, 45), now), "Today at 17:45");
        assert_eq!(calendar(at(5, 9, 2), now), "Yesterday at 09:02");
        assert_eq!(calendar(at(1, 21, 10), now), "Last Tuesday at 21:10");
        assert_eq!(calendar(at(1, 21, 10) - 86_400_000 * 30, now), "01/11/2026");
        assert!(same_day(at(6, 0, 1), at(6, 23, 59)));
        assert!(!same_day(at(5, 23, 59), at(6, 0, 1)));
        assert_eq!(day(at(6, 1, 0)), "6 December 2026");
        assert_eq!(file_size(52_730), "52.73 KB");
        assert_eq!(file_size(2_000_000), "2 MB");
        assert_eq!(file_size(512), "512 B");
        assert_eq!(hex_colour("#ff0"), Some("#FFFF00".into()));
        assert_eq!(hex_colour("linear-gradient(30deg, #e0195f, #fff)"), Some("#E0195F".into()));
        assert_eq!(hex_colour("red"), None);
        assert_eq!(relative(now + 5 * 60_000, now), "in 5 minutes");
        assert_eq!(relative(now - 3 * 3_600_000, now), "3 hours ago");
    }

    #[test]
    fn system_messages_in_words() {
        let name = |id: &str| if id == "a" { "Sara".to_string() } else { "Omar".to_string() };
        let s = |v: serde_json::Value| system(&v, name, true).map(|s| s.text);
        assert_eq!(s(serde_json::json!({"type": "user_joined", "id": "a"})).as_deref(), Some("Sara joined the server"));
        assert_eq!(s(serde_json::json!({"type": "call_started", "by": "b", "missed": true})).as_deref(), Some("Missed call from Omar"));
        assert_eq!(s(serde_json::json!({"type": "unknown_kind"})), None);
    }
}
