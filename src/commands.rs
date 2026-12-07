//! Bot commands in the chat, as the Zrzur app offers them: typing `/` lists
//! what the server's bots (or the bot of a direct message) can do, plus the
//! app's own `/shrug`, `/me` and `/spoiler`. Sending `/name opt:value …`
//! runs the command through `POST /interactions/`; the answer comes as a
//! message (or one only you see, see chat_page.rs).
//!
//! Options are written `name:value`; a value with spaces in quotes
//! (`reason:"too loud"`); values without a name fill the options in order.
//! People as `<@id>` or a bare id, roles `<%id>`, channels `<#id>`.

use serde_json::{json, Value};

/// One option of a command (or a sub-command, with its own options)
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Opt {
    pub name: String,
    /// "String", "Integer", "Number", "Boolean", "User", "Role", "Channel",
    /// "Mentionable", "Attachment", "SubCommand", "SubCommandGroup"
    pub kind: String,
    pub description: String,
    pub required: bool,
    /// (shown name, value)
    pub choices: Vec<(String, Value)>,
    pub options: Vec<Opt>,
    /// The bot offers values while you write (`autocomplete`)
    pub autocomplete: bool,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Command {
    pub id: String,
    pub app: String,
    /// The bot's name, shown beside the command
    pub app_name: String,
    pub version: String,
    pub name: String,
    pub description: String,
    pub options: Vec<Opt>,
    /// One of the app's own (`/shrug`): rewritten here, sent as a message
    pub builtin: bool,
}

fn parse_opt(v: &Value) -> Option<Opt> {
    Some(Opt {
        name: v["name"].as_str()?.to_string(),
        kind: v["type"].as_str().unwrap_or("String").to_string(),
        description: v["description"].as_str().unwrap_or_default().to_string(),
        required: v["required"].as_bool().unwrap_or(false),
        choices: v["choices"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|c| Some((c["name"].as_str()?.to_string(), c["value"].clone())))
            .collect(),
        options: v["options"].as_array().into_iter().flatten().filter_map(parse_opt).collect(),
        autocomplete: v["autocomplete"].as_bool().unwrap_or(false),
    })
}

/// `{ applications, commands }` from the server (or `[commands]` of one bot)
pub fn parse_list(v: &Value, bot_name: Option<&str>) -> Vec<Command> {
    let apps = v["applications"].as_array().cloned().unwrap_or_default();
    let name_of = |app: &str| -> String {
        apps.iter()
            .find(|a| a["_id"].as_str() == Some(app))
            .and_then(|a| a["display_name"].as_str().or_else(|| a["username"].as_str()))
            .map(str::to_string)
            .or_else(|| bot_name.map(str::to_string))
            .unwrap_or_else(|| "Bot".into())
    };
    let list = v["commands"].as_array().or_else(|| v.as_array()).cloned().unwrap_or_default();
    let mut out: Vec<Command> = list
        .iter()
        // only the ones typed in the chat (not the message or user menus)
        .filter(|c| c["type"].as_str().is_none_or(|t| t == "ChatInput"))
        .filter_map(|c| {
            let app = c["application_id"].as_str()?.to_string();
            Some(Command {
                id: c["_id"].as_str()?.to_string(),
                app_name: name_of(&app),
                app,
                version: match &c["version"] {
                    Value::String(s) => s.clone(),
                    Value::Null => String::new(),
                    other => other.to_string(),
                },
                name: c["name"].as_str()?.to_string(),
                description: c["description"].as_str().unwrap_or_default().to_string(),
                options: c["options"].as_array().into_iter().flatten().filter_map(parse_opt).collect(),
                builtin: false,
            })
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// The app's own commands (they only change the words), as the Zrzur app
pub fn builtins() -> Vec<Command> {
    let one = |name: &str, description: &str| Command {
        name: name.into(),
        description: description.into(),
        app_name: "Zrzur".into(),
        builtin: true,
        options: vec![Opt { name: "text".into(), kind: "String".into(), ..Default::default() }],
        ..Default::default()
    };
    vec![
        one("shrug", "Adds a shrug to your message"),
        one("tableflip", "Adds a table flip to your message"),
        one("unflip", "Puts the table back"),
        one("me", "Writes your message in italics"),
        one("spoiler", "Hides your message until clicked"),
    ]
}

/// What `/shrug text` and friends become
pub fn builtin_text(name: &str, rest: &str) -> String {
    let rest = rest.trim();
    let with = |face: &str| if rest.is_empty() { face.to_string() } else { format!("{rest} {face}") };
    match name {
        "shrug" => with("¯\\\\\\_(ツ)\\_/¯"),
        "tableflip" => with("(╯°□°)╯︵ ┻━┻"),
        "unflip" => with("┬─┬ノ( º \\_ ºノ)"),
        "me" if !rest.is_empty() => format!("_{rest}_"),
        "spoiler" if !rest.is_empty() => format!("||{rest}||"),
        _ => rest.to_string(),
    }
}

fn is_sub(o: &Opt) -> bool {
    o.kind == "SubCommand" || o.kind == "SubCommandGroup"
}

/// How to write a command: `/ban user reason?`
pub fn usage(c: &Command) -> String {
    let mut s = format!("/{}", c.name);
    if c.options.iter().any(is_sub) {
        s.push(' ');
        s.push_str(&c.options.iter().filter(|o| is_sub(o)).map(|o| o.name.as_str()).collect::<Vec<_>>().join("|"));
        return s;
    }
    for o in &c.options {
        s.push(' ');
        s.push_str(&o.name);
        if !o.required {
            s.push('?');
        }
    }
    s
}

/// The commands for what is typed after `/`, as the Zrzur app: names that
/// start with it first, then the ones that contain it; six at most (the
/// window is small: typing more narrows the list)
pub fn matching<'a>(all: &'a [Command], typed: &str) -> Vec<&'a Command> {
    let typed = typed.to_lowercase();
    let mut first: Vec<&Command> = all.iter().filter(|c| c.name.to_lowercase().starts_with(&typed)).collect();
    let mut then: Vec<&Command> =
        all.iter().filter(|c| !c.name.to_lowercase().starts_with(&typed) && c.name.to_lowercase().contains(&typed)).collect();
    // the bots' first, the app's own after them (as the Zrzur app)
    first.sort_by_key(|c| c.builtin);
    then.sort_by_key(|c| c.builtin);
    first.append(&mut then);
    first.truncate(6);
    first
}

/// What picking a command writes: `/name ` and its first needed option
pub fn start(cmd: &Command, path: &[&str]) -> String {
    let mut s = format!("/{}", cmd.name);
    let mut opts = &cmd.options;
    for p in path {
        s.push(' ');
        s.push_str(p);
        if let Some(o) = opts.iter().find(|o| o.name == *p) {
            opts = &o.options;
        }
    }
    s.push(' ');
    if !opts.iter().any(is_sub) {
        if let Some(o) = opts.iter().find(|o| o.required) {
            s.push_str(&o.name);
            s.push(':');
        }
    }
    s
}

/// Words, keeping "quoted parts" together
fn words(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    for ch in text.chars() {
        match ch {
            '"' => quoted = !quoted,
            c if c.is_whitespace() && !quoted => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// An id out of `<@id>`, `<%id>`, `<#id>`, `@id` or a bare id
fn id_of(text: &str) -> String {
    text.trim_start_matches('<').trim_end_matches('>').trim_start_matches(['@', '%', '#']).to_string()
}

/// Looks like an id (26 letters and digits) or a mention
fn looks_like_id(raw: &str) -> bool {
    let id = id_of(raw);
    raw.starts_with('<') || (id.len() == 26 && id.chars().all(|c| c.is_ascii_alphanumeric()))
}

/// Finds a person, role or channel by name: (kind, name) to its id
pub type Resolve<'r> = &'r dyn Fn(&str, &str) -> Option<String>;

fn value_for(opt: &Opt, raw: &str, resolve: Resolve) -> Result<Value, String> {
    let raw = raw.trim();
    // "in quotes" is fine too (not needed: a value runs to the next name)
    let raw = raw.strip_prefix('"').and_then(|r| r.strip_suffix('"')).unwrap_or(raw);
    if !opt.choices.is_empty() {
        let low = raw.to_lowercase();
        return opt
            .choices
            .iter()
            .find(|(name, value)| {
                name.to_lowercase() == low || value.as_str().is_some_and(|v| v.to_lowercase() == low) || value.to_string() == raw
            })
            .map(|(_, v)| v.clone())
            .ok_or_else(|| {
                let names: Vec<&str> = opt.choices.iter().map(|(n, _)| n.as_str()).collect();
                format!("\"{}\" must be one of: {}", opt.name, names.join(", "))
            });
    }
    match opt.kind.as_str() {
        "Integer" => raw.parse::<i64>().map(Value::from).map_err(|_| format!("\"{}\" must be a whole number", opt.name)),
        "Number" => raw
            .replace(',', ".")
            .parse::<f64>()
            .map(|n| json!(n))
            .map_err(|_| format!("\"{}\" must be a number", opt.name)),
        "Boolean" => match raw.to_lowercase().as_str() {
            "true" | "yes" | "on" | "1" => Ok(Value::Bool(true)),
            "false" | "no" | "off" | "0" => Ok(Value::Bool(false)),
            _ => Err(format!("\"{}\" must be Yes or No", opt.name)),
        },
        "User" | "Role" | "Channel" | "Mentionable" => {
            if looks_like_id(raw) {
                return Ok(Value::String(id_of(raw)));
            }
            let name = raw.trim_start_matches(['@', '#']);
            resolve(&opt.kind, name).map(Value::String).ok_or_else(|| format!("No \"{name}\" found for \"{}\"", opt.name))
        }
        "Attachment" => Err("Files can't be sent from Zrzur Voice yet.".into()),
        _ => Ok(Value::String(raw.to_string())),
    }
}

/// The sub-commands typed so far: the options of the level reached, the
/// names on the way, and where in `rest` the options start. `complete`:
/// only words followed by a space count (while typing, the last word may
/// still change)
fn level<'a>(cmd: &'a Command, rest: &str, complete: bool) -> (&'a [Opt], Vec<&'a str>, usize) {
    let mut opts: &[Opt] = &cmd.options;
    let mut path = Vec::new();
    let mut pos = 0;
    while opts.iter().any(is_sub) {
        let tail = &rest[pos..];
        let skip = tail.len() - tail.trim_start().len();
        let word_start = pos + skip;
        let word_len = rest[word_start..].find(char::is_whitespace).unwrap_or(rest.len() - word_start);
        if word_len == 0 {
            break;
        }
        let word = &rest[word_start..word_start + word_len];
        let ended = word_start + word_len < rest.len();
        if complete && !ended {
            break;
        }
        let Some(sub) = opts.iter().find(|o| is_sub(o) && o.name.eq_ignore_ascii_case(word)) else { break };
        path.push(sub.name.as_str());
        opts = &sub.options;
        pos = word_start + word_len;
    }
    (opts, path, pos)
}

/// `name:value` parts of one level, as the Zrzur app reads them: a name
/// and `:` at the start or after a space; the value runs to the next one
/// (spaces and all). Returns the words before the first name, and each
/// (option index, value start in `text`, value)
fn named(opts: &[Opt], text: &str) -> (String, Vec<(usize, usize, String)>) {
    let mut by_len: Vec<usize> = (0..opts.len()).filter(|i| !is_sub(&opts[*i])).collect();
    by_len.sort_by_key(|i| std::cmp::Reverse(opts[*i].name.len()));
    let mut marks: Vec<(usize, usize, usize)> = Vec::new(); // (start, value start, option)
    let mut prev_space = true;
    for (i, ch) in text.char_indices() {
        if prev_space {
            for &o in &by_len {
                let n = &opts[o].name;
                let end = i + n.len();
                if text.get(i..end).is_some_and(|s| s.eq_ignore_ascii_case(n)) && text[end..].starts_with(':') {
                    marks.push((i, end + 1, o));
                    break;
                }
            }
        }
        prev_space = ch.is_whitespace();
    }
    let loose = text[..marks.first().map(|m| m.0).unwrap_or(text.len())].trim().to_string();
    let mut out: Vec<(usize, usize, String)> = Vec::new();
    for (k, &(_, from, o)) in marks.iter().enumerate() {
        let to = marks.get(k + 1).map(|m| m.0).unwrap_or(text.len());
        // a name given twice: the first counts
        if out.iter().any(|(x, _, _)| *x == o) {
            continue;
        }
        out.push((o, from, text[from..to].to_string()));
    }
    (loose, out)
}

/// The options of one level, from what is written
fn fill(opts: &[Opt], text: &str, resolve: Resolve) -> Result<Vec<Value>, String> {
    let (loose, given_raw) = named(opts, text);
    let mut given: Vec<(String, Value)> = Vec::new();
    for (o, _, raw) in &given_raw {
        let opt = &opts[*o];
        if raw.trim().is_empty() {
            continue;
        }
        given.push((opt.name.clone(), value_for(opt, raw, resolve)?));
    }
    // words without a name: the options not given yet, in order; the last
    // text option takes the rest of the words
    let loose = words(&loose);
    let free: Vec<&Opt> = opts.iter().filter(|o| !given.iter().any(|(n, _)| *n == o.name)).collect();
    let mut i = 0;
    for (k, opt) in free.iter().enumerate() {
        if i >= loose.len() {
            break;
        }
        let last = k == free.len() - 1;
        let raw = if last && opt.kind == "String" && opt.choices.is_empty() {
            let rest = loose[i..].join(" ");
            i = loose.len();
            rest
        } else {
            i += 1;
            loose[i - 1].clone()
        };
        given.push((opt.name.clone(), value_for(opt, &raw, resolve)?));
    }
    if i < loose.len() {
        return Err("there are words it can't place: write them as name:value".into());
    }
    if let Some(missing) = opts.iter().find(|o| o.required && !given.iter().any(|(n, _)| *n == o.name)) {
        return Err(format!("fill in \"{}\"", missing.name));
    }
    Ok(opts
        .iter()
        .filter_map(|o| given.iter().find(|(n, _)| *n == o.name).map(|(_, v)| json!({ "name": o.name, "type": o.kind, "value": v })))
        .collect())
}

/// What a message starting with `/` is: a command and its options, or
/// nothing (no such command: it goes out as words)
pub enum Typed<'a> {
    Run(&'a Command, Vec<Value>),
    Wrong(String),
    NotACommand,
}

pub fn read<'a>(all: &'a [Command], resolve: Resolve, text: &str) -> Typed<'a> {
    let Some(body) = text.strip_prefix('/') else { return Typed::NotACommand };
    let (name, rest) = body.split_once(char::is_whitespace).unwrap_or((body, ""));
    // a bot's command wins over the app's own of the same name
    let Some(cmd) = all
        .iter()
        .find(|c| !c.builtin && c.name.eq_ignore_ascii_case(name))
        .or_else(|| all.iter().find(|c| c.name.eq_ignore_ascii_case(name)))
    else {
        return Typed::NotACommand;
    };
    if cmd.builtin {
        return Typed::Run(cmd, vec![Value::String(rest.to_string())]);
    }
    let (opts, path, pos) = level(cmd, rest, false);
    if opts.iter().any(is_sub) {
        let names: Vec<&str> = opts.iter().filter(|o| is_sub(o)).map(|o| o.name.as_str()).collect();
        return Typed::Wrong(format!("/{}: pick one of {}", cmd.name, names.join(", ")));
    }
    match fill(opts, &rest[pos..], resolve) {
        Ok(mut options) => {
            // the leaf options inside the sub-commands chosen
            let mut walk: &[Opt] = &cmd.options;
            let mut kinds = Vec::new();
            for p in &path {
                if let Some(o) = walk.iter().find(|o| o.name == *p) {
                    kinds.push(o.kind.clone());
                    walk = &o.options;
                }
            }
            for (p, kind) in path.iter().zip(kinds).rev() {
                options = vec![json!({ "name": p, "type": kind, "options": options })];
            }
            Typed::Run(cmd, options)
        }
        Err(e) => Typed::Wrong(format!("/{}: {e}.", cmd.name)),
    }
}

/// The body of `POST /interactions/`
pub fn interaction(cmd: &Command, channel: &str, options: Vec<Value>, nonce: &str) -> Value {
    json!({
        "type": "Command",
        "application_id": cmd.app,
        "channel_id": channel,
        "command_id": cmd.id,
        "command_version": cmd.version,
        "options": options,
        "nonce": nonce,
        "locale": "en",
    })
}

/// One row of the list over the composer
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Hint {
    /// "/warn", "reason", "Fast"
    pub title: String,
    pub detail: String,
    /// On the right: the bot, "required" / "optional"
    pub side: String,
    /// The composer's whole text once this row is taken
    pub insert: String,
}

/// The list over the composer and what Enter does with it
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Hints {
    pub title: String,
    pub list: Vec<Hint>,
    /// Enter takes the row (commands, values); otherwise Enter runs the
    /// command and Tab takes the row (options)
    pub enter_takes: bool,
    /// The bar over the composer (set by the chat page)
    pub bar: Option<Bar>,
}

/// Values to offer for an option: (shown, written)
pub type Suggest<'r> = &'r dyn Fn(&Opt) -> Vec<(String, String)>;

fn kind_word(kind: &str) -> &'static str {
    match kind {
        "Integer" => "whole number",
        "Number" => "number",
        "Boolean" => "yes or no",
        "User" => "person",
        "Role" => "role",
        "Channel" => "channel",
        "Mentionable" => "person or role",
        "Attachment" => "file",
        _ => "text",
    }
}

/// What to offer for the composer's words, as the Zrzur app: the commands
/// while `/name` is typed; then the sub-commands, the options still to
/// fill, or the values of the option being written
pub fn hints(all: &[Command], text: &str, suggest: Suggest) -> Hints {
    let Some(body) = text.strip_prefix('/') else { return Hints::default() };
    if text.contains('\n') {
        return Hints::default();
    }
    let Some((name, rest)) = body.split_once(char::is_whitespace) else {
        let list: Vec<Hint> = matching(all, body)
            .into_iter()
            .map(|c| Hint {
                title: format!("/{}", c.name),
                detail: c.description.clone(),
                side: c.app_name.clone(),
                insert: start(c, &[]),
            })
            .collect();
        let title = if list.is_empty() { String::new() } else { "COMMANDS".into() };
        return Hints { title, list, enter_takes: true, bar: None };
    };
    let Some(cmd) = all
        .iter()
        .find(|c| !c.builtin && c.name.eq_ignore_ascii_case(name))
        .or_else(|| all.iter().find(|c| c.name.eq_ignore_ascii_case(name)))
    else {
        return Hints::default();
    };
    if cmd.builtin {
        return Hints::default();
    }
    let head = &text[..text.len() - rest.len()];
    let (opts, path, pos) = level(cmd, rest, true);
    // a sub-command to pick
    if opts.iter().any(is_sub) {
        let typed = rest[pos..].trim_start();
        let low = typed.to_lowercase();
        let list = opts
            .iter()
            .filter(|o| is_sub(o) && o.name.to_lowercase().starts_with(&low))
            .map(|o| {
                let mut p = path.clone();
                p.push(o.name.as_str());
                Hint { title: o.name.clone(), detail: o.description.clone(), side: String::new(), insert: start(cmd, &p) }
            })
            .collect();
        return Hints { title: format!("/{} {}", cmd.name, path.join(" ")).trim_end().to_string(), list, enter_takes: true, bar: None };
    }
    let tail = &rest[pos..];
    let base = head.len() + pos;
    let (_, given) = named(opts, tail);
    let at_end = text.ends_with(char::is_whitespace);
    // writing the value of the last option named
    if let Some((o, from, value)) = given.last().filter(|_| !at_end) {
        let opt = &opts[*o];
        let typed = value.trim().to_lowercase();
        let mut offer: Vec<(String, String)> = if !opt.choices.is_empty() {
            opt.choices.iter().map(|(n, _)| (n.clone(), n.clone())).collect()
        } else if opt.kind == "Boolean" {
            vec![("Yes".into(), "yes".into()), ("No".into(), "no".into())]
        } else {
            suggest(opt)
        };
        // the bot's own suggestions are already for what is typed
        if !opt.autocomplete {
            offer.retain(|(shown, written)| typed.is_empty() || shown.to_lowercase().contains(&typed) || written.to_lowercase() == typed);
        }
        let exact = offer.iter().any(|(_, w)| w.to_lowercase() == typed);
        let prefix = &text[..base + from];
        let title = format!("{} · {}", opt.name, if opt.description.is_empty() { kind_word(&opt.kind) } else { &opt.description });
        if !offer.is_empty() && !exact {
            offer.truncate(6);
            let list = offer
                .into_iter()
                .map(|(shown, written)| Hint { title: shown, detail: String::new(), side: String::new(), insert: format!("{prefix}{written} ") })
                .collect();
            return Hints { title, list, enter_takes: true, bar: None };
        }
        if typed.is_empty() {
            // nothing to pick from: what to write here
            let side = if opt.required { "required" } else { "optional" };
            let list = vec![Hint {
                title: format!("{}: {}", opt.name, kind_word(&opt.kind)),
                detail: opt.description.clone(),
                side: side.into(),
                insert: text.to_string(),
            }];
            return Hints { title, list, enter_takes: false, bar: None };
        }
    }
    // the options still to fill: needed ones first
    let mut left: Vec<&Opt> = opts.iter().filter(|o| !given.iter().any(|(g, _, v)| opts[*g].name == o.name && !v.trim().is_empty())).collect();
    left.sort_by_key(|o| !o.required);
    if left.is_empty() {
        return Hints::default();
    }
    let sep = if at_end { "" } else { " " };
    let list = left
        .into_iter()
        .map(|o| Hint {
            title: o.name.clone(),
            detail: if o.description.is_empty() { kind_word(&o.kind).to_string() } else { o.description.clone() },
            side: if o.required { "required".into() } else { "optional".into() },
            insert: format!("{text}{sep}{}:", o.name),
        })
        .collect();
    Hints { title: format!("{} · Tab adds, Enter runs", usage(cmd)), list, enter_takes: false, bar: None }
}

/// An option of the command being written, in the bar over the composer
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Chip {
    pub name: String,
    pub required: bool,
    /// It has a value
    pub filled: bool,
    /// Its value is being written
    pub active: bool,
    /// The composer's text once it is clicked (` name:` added)
    pub insert: String,
}

/// The bar over the composer while a bot's command is written, as in the
/// Zrzur app: `/play`, its bot, the options (needed ones first) and what
/// the one being written is for
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Bar {
    pub command: String,
    pub bot: String,
    pub info: String,
    pub chips: Vec<Chip>,
}

fn find<'a>(all: &'a [Command], name: &str) -> Option<&'a Command> {
    all.iter()
        .find(|c| !c.builtin && c.name.eq_ignore_ascii_case(name))
        .or_else(|| all.iter().find(|c| c.name.eq_ignore_ascii_case(name)))
}

pub fn bar(all: &[Command], text: &str) -> Option<Bar> {
    let body = text.strip_prefix('/')?;
    if text.contains('\n') {
        return None;
    }
    let (name, rest) = body.split_once(char::is_whitespace)?;
    let cmd = find(all, name).filter(|c| !c.builtin)?;
    let (opts, path, pos) = level(cmd, rest, true);
    let command = format!("/{} {}", cmd.name, path.join(" ")).trim_end().to_string();
    if opts.iter().any(is_sub) {
        return Some(Bar { command, bot: cmd.app_name.clone(), info: cmd.description.clone(), chips: Vec::new() });
    }
    let (_, given) = named(opts, &rest[pos..]);
    let at_end = text.ends_with(char::is_whitespace);
    let active = given.last().filter(|_| !at_end).map(|(o, _, _)| *o);
    let sep = if at_end { "" } else { " " };
    let mut chips: Vec<Chip> = opts
        .iter()
        .enumerate()
        .map(|(i, o)| Chip {
            name: o.name.clone(),
            required: o.required,
            filled: given.iter().any(|(g, _, v)| *g == i && !v.trim().is_empty()),
            active: active == Some(i),
            insert: if given.iter().any(|(g, _, _)| *g == i) { text.to_string() } else { format!("{text}{sep}{}:", o.name) },
        })
        .collect();
    chips.sort_by_key(|c| !c.required);
    let info = match active.map(|i| &opts[i]) {
        Some(o) => format!("{}: {}", o.name, if o.description.is_empty() { kind_word(&o.kind) } else { &o.description }),
        None => cmd.description.clone(),
    };
    Some(Bar { command, bot: cmd.app_name.clone(), info, chips })
}

/// A question to the bot for values of the option being written
/// (autocomplete): the body (without the channel), and what it is for
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Ask {
    pub key: String,
    pub option: String,
    pub body: Value,
}

/// Options inside the sub-commands chosen
fn wrap(cmd: &Command, path: &[&str], mut options: Vec<Value>) -> Vec<Value> {
    let mut walk: &[Opt] = &cmd.options;
    let mut kinds = Vec::new();
    for p in path {
        if let Some(o) = walk.iter().find(|o| o.name == *p) {
            kinds.push(o.kind.clone());
            walk = &o.options;
        }
    }
    for (p, kind) in path.iter().zip(kinds).rev() {
        options = vec![json!({ "name": p, "type": kind, "options": options })];
    }
    options
}

pub fn ask(all: &[Command], text: &str) -> Option<Ask> {
    let body = text.strip_prefix('/')?;
    if text.contains('\n') {
        return None;
    }
    let (name, rest) = body.split_once(char::is_whitespace)?;
    let cmd = find(all, name).filter(|c| !c.builtin)?;
    let (opts, path, pos) = level(cmd, rest, true);
    if opts.iter().any(is_sub) {
        return None;
    }
    let (_, given) = named(opts, &rest[pos..]);
    let (o, _, typed) = given.last()?;
    let opt = &opts[*o];
    if !opt.autocomplete {
        return None;
    }
    let no_names = |_: &str, _: &str| -> Option<String> { None };
    let mut options: Vec<Value> = given
        .iter()
        .filter(|(g, _, v)| g != o && !v.trim().is_empty())
        .filter_map(|(g, _, v)| {
            let other = &opts[*g];
            let value = value_for(other, v, &no_names).ok()?;
            Some(json!({ "name": other.name, "type": other.kind, "value": value }))
        })
        .collect();
    options.push(json!({ "name": opt.name, "type": opt.kind, "value": typed.trim(), "focused": true }));
    Some(Ask {
        key: format!("{}\u{1}{}", cmd.id, text.trim_end()),
        option: opt.name.clone(),
        body: json!({
            "type": "Autocomplete",
            "application_id": cmd.app,
            "command_id": cmd.id,
            "command_version": cmd.version,
            "options": wrap(cmd, &path, options),
            "locale": "en",
        }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bar_and_the_bots_suggestions() {
        let all = parse_list(
            &json!({"commands": [{"_id": "P", "application_id": "A", "name": "play", "version": "2", "description": "Play a song",
                "options": [{"type": "String", "name": "query", "required": true, "autocomplete": true, "description": "Song"},
                            {"type": "String", "name": "source", "choices": [{"name": "YouTube", "value": "yt"}]}]}]}),
            Some("Music"),
        );
        let b = bar(&all, "/play query:hel").unwrap();
        assert_eq!((b.command.as_str(), b.chips.len()), ("/play", 2));
        assert!(b.chips[0].active && b.chips[0].filled && !b.chips[1].filled);
        assert_eq!(b.chips[1].insert, "/play query:hel source:");
        assert!(b.info.starts_with("query: Song"));
        let a = ask(&all, "/play source:YouTube query:hel").unwrap();
        assert_eq!(a.option, "query");
        assert_eq!(a.body["options"][0], json!({"name": "source", "type": "String", "value": "yt"}));
        assert_eq!(a.body["options"][1]["focused"], true);
        assert!(ask(&all, "/play source:yt").is_none());
        assert!(bar(&all, "hello").is_none());
    }

    fn none(_: &str, name: &str) -> Option<String> {
        (name == "Sara").then(|| "01HSARA0000000000000000000".to_string())
    }

    fn list() -> Vec<Command> {
        parse_list(
            &json!({
                "applications": [{"_id": "A1", "username": "haris", "display_name": "Haris"}],
                "commands": [
                    {"_id": "C1", "application_id": "A1", "type": "ChatInput", "name": "warn", "version": "3",
                     "description": "Warn someone",
                     "options": [
                        {"type": "User", "name": "user", "description": "who", "required": true},
                        {"type": "String", "name": "reason", "description": "why"}]},
                    {"_id": "C2", "application_id": "A1", "type": "ChatInput", "name": "music", "version": "1",
                     "options": [
                        {"type": "SubCommand", "name": "play", "options": [{"type": "String", "name": "song", "required": true}]},
                        {"type": "SubCommand", "name": "volume", "options": [
                            {"type": "Integer", "name": "level", "required": true}]}]},
                    {"_id": "C3", "application_id": "A1", "type": "Message", "name": "report"},
                    {"_id": "C4", "application_id": "A1", "name": "mode", "version": "1",
                     "options": [{"type": "String", "name": "pick", "required": true,
                        "choices": [{"name": "Fast", "value": "fast"}, {"name": "Slow", "value": "slow"}]}]}
                ]
            }),
            None,
        )
    }

    #[test]
    fn commands_are_read_with_their_bot() {
        let all = list();
        let names: Vec<&str> = all.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["mode", "music", "warn"]);
        assert_eq!(all[2].app_name, "Haris");
        assert_eq!(usage(&all[2]), "/warn user reason?");
        assert_eq!(usage(&all[1]), "/music play|volume");
        assert_eq!(matching(&all, "mu").len(), 1);
    }

    #[test]
    fn options_by_name_by_order_and_with_quotes() {
        let all = list();
        let Typed::Run(c, opts) = read(&all, &none, "/warn <@U1> spamming the chat") else { panic!() };
        assert_eq!(c.id, "C1");
        assert_eq!(opts[0], json!({"name": "user", "type": "User", "value": "U1"}));
        assert_eq!(opts[1]["value"], "spamming the chat");
        let Typed::Run(_, opts) = read(&all, &none, "/warn reason:\"too loud\" user:<@U2>") else { panic!() };
        assert_eq!((opts[0]["value"].as_str(), opts[1]["value"].as_str()), (Some("U2"), Some("too loud")));
        assert!(matches!(read(&all, &none, "/warn"), Typed::Wrong(e) if e.contains("fill in \"user\"")));
    }

    #[test]
    fn sub_commands_numbers_and_choices() {
        let all = list();
        let Typed::Run(_, opts) = read(&all, &none, "/music volume 40") else { panic!() };
        assert_eq!(opts[0]["name"], "volume");
        assert_eq!(opts[0]["options"][0]["value"], 40);
        assert!(matches!(read(&all, &none, "/music volume loud"), Typed::Wrong(_)));
        let Typed::Run(_, opts) = read(&all, &none, "/mode fast") else { panic!() };
        assert_eq!(opts[0]["value"], "fast");
        assert!(matches!(read(&all, &none, "/mode medium"), Typed::Wrong(e) if e.contains("Fast, Slow")));
        // not a command: sent as words
        assert!(matches!(read(&all, &none, "/nothing here"), Typed::NotACommand));
        assert!(matches!(read(&all, &none, "hello"), Typed::NotACommand));
    }

    #[test]
    fn values_with_spaces_as_the_zrzur_app() {
        let all = list();
        let Typed::Run(_, opts) = read(&all, &none, "/warn user:<@U1> reason:too loud tonight") else { panic!() };
        assert_eq!(opts[1]["value"], "too loud tonight");
        let Typed::Run(_, opts) = read(&all, &none, "/warn reason:spam user:@Sara") else { panic!() };
        assert_eq!(opts[0]["value"], "01HSARA0000000000000000000");
        let Typed::Run(_, opts) = read(&all, &none, "/music play song:Blue in Green") else { panic!() };
        assert_eq!(opts[0]["options"][0]["value"], "Blue in Green");
    }

    #[test]
    fn the_list_over_the_composer() {
        let all = list();
        let no = |_: &Opt| Vec::new();
        let h = hints(&all, "/wa", &no);
        assert_eq!(h.list[0].title, "/warn");
        assert_eq!(h.list[0].insert, "/warn user:");
        assert!(h.enter_takes);
        // the options left, needed first; Enter runs
        let h = hints(&all, "/warn user:<@U1> ", &no);
        assert_eq!(h.list.len(), 1);
        assert_eq!(h.list[0].insert, "/warn user:<@U1> reason:");
        assert!(!h.enter_takes);
        // sub-commands
        let h = hints(&all, "/music ", &no);
        assert_eq!(h.list.iter().map(|x| x.title.as_str()).collect::<Vec<_>>(), ["play", "volume"]);
        assert_eq!(h.list[0].insert, "/music play song:");
        // choices of the option being written
        let h = hints(&all, "/mode pick:f", &no);
        assert_eq!(h.list.len(), 1);
        assert_eq!(h.list[0].insert, "/mode pick:Fast ");
        // a person: from the chat
        let people = |o: &Opt| if o.kind == "User" { vec![("Sara".to_string(), "<@S1>".to_string())] } else { Vec::new() };
        let h = hints(&all, "/warn user:sa", &people);
        assert_eq!(h.list[0].insert, "/warn user:<@S1> ");
    }

    #[test]
    fn the_apps_own_commands() {
        assert_eq!(builtin_text("me", " waves "), "_waves_");
        assert_eq!(builtin_text("spoiler", "the end"), "||the end||");
        assert!(builtin_text("shrug", "ok").starts_with("ok "));
        assert_eq!(builtin_text("me", ""), "");
        let b = builtins();
        assert!(matches!(read(&b, &none, "/me hi"), Typed::Run(c, _) if c.builtin));
    }
}
