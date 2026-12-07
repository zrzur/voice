//! What bots put under their messages, as the Zrzur app shows it: rows of
//! buttons, select menus, text and cards (`components` of a message), and
//! the forms a bot can open (`InteractionModal`). Using one goes to the bot
//! through `POST /interactions/`; its answer comes through the events socket.

use serde_json::{json, Value};

/// A button: `style` 0 primary, 1 secondary, 2 success, 3 danger, 4 link
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Button {
    pub id: String,
    pub label: String,
    pub style: i32,
    pub url: String,
    pub disabled: bool,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct SelectOption {
    pub value: String,
    pub label: String,
    pub description: String,
    pub default: bool,
}

/// A select menu: `kind` "StringSelect", "UserSelect", "RoleSelect",
/// "ChannelSelect" or "MentionableSelect"
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Select {
    pub id: String,
    pub kind: String,
    pub placeholder: String,
    pub options: Vec<SelectOption>,
    pub defaults: Vec<String>,
    pub min: usize,
    pub max: usize,
    pub disabled: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Part {
    Buttons(Vec<Button>),
    Select(Select),
    /// Markdown
    Text(String),
    Line,
}

/// One piece under a message; `boxed`: inside a card (with its accent)
#[derive(Clone, Debug, PartialEq)]
pub struct Block {
    pub part: Part,
    pub boxed: bool,
    pub accent: Option<String>,
}

fn text(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_string()
}

fn style(v: &Value) -> i32 {
    match v.as_str() {
        Some("Primary") => 0,
        Some("Success") => 2,
        Some("Danger") => 3,
        Some("Link") => 4,
        _ => 1,
    }
}

fn button(v: &Value) -> Option<Button> {
    if v["type"].as_str() != Some("Button") {
        return None;
    }
    let emoji = v["emoji"].as_str().filter(|e| !crate::chat::is_id(e)).unwrap_or_default();
    let label = match (emoji, v["label"].as_str().unwrap_or_default()) {
        ("", l) => l.to_string(),
        (e, "") => e.to_string(),
        (e, l) => format!("{e} {l}"),
    };
    Some(Button {
        id: text(&v["custom_id"]),
        label: if label.is_empty() { "·".into() } else { label },
        style: style(&v["style"]),
        url: text(&v["url"]),
        disabled: v["disabled"].as_bool().unwrap_or(false),
    })
}

fn select(v: &Value) -> Option<Select> {
    let kind = v["type"].as_str()?;
    if !kind.ends_with("Select") {
        return None;
    }
    let options: Vec<SelectOption> = v["options"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|o| {
            let emoji = o["emoji"].as_str().filter(|e| !crate::chat::is_id(e)).unwrap_or_default();
            let label = o["label"].as_str()?;
            Some(SelectOption {
                value: o["value"].as_str().unwrap_or(label).to_string(),
                label: if emoji.is_empty() { label.to_string() } else { format!("{emoji} {label}") },
                description: text(&o["description"]),
                default: o["default"].as_bool().unwrap_or(false),
            })
        })
        .collect();
    let defaults = v["default_values"].as_array().into_iter().flatten().filter_map(|d| d.as_str().map(str::to_string)).collect();
    let min = v["min_values"].as_u64().unwrap_or(1) as usize;
    let max = (v["max_values"].as_u64().unwrap_or(1) as usize).max(1);
    Some(Select {
        id: text(&v["custom_id"]),
        kind: kind.to_string(),
        placeholder: text(&v["placeholder"]),
        options,
        defaults,
        min: min.min(max),
        max,
        disabled: v["disabled"].as_bool().unwrap_or(false),
    })
}

fn blocks_into(list: &Value, boxed: bool, accent: &Option<String>, out: &mut Vec<Block>) {
    let place = |part: Part, out: &mut Vec<Block>| out.push(Block { part, boxed, accent: accent.clone() });
    for b in list.as_array().into_iter().flatten() {
        match b["type"].as_str() {
            Some("ActionRow") => {
                let items = b["components"].as_array().cloned().unwrap_or_default();
                let buttons: Vec<Button> = items.iter().filter_map(button).collect();
                if !buttons.is_empty() {
                    place(Part::Buttons(buttons), out);
                }
                for s in items.iter().filter_map(select) {
                    place(Part::Select(s), out);
                }
            }
            Some("Text") => place(Part::Text(text(&b["content"])), out),
            Some("Section") => {
                let words: Vec<String> = b["text"].as_array().into_iter().flatten().filter_map(|t| t.as_str().map(str::to_string)).collect();
                if !words.is_empty() {
                    place(Part::Text(words.join("\n")), out);
                }
                if let Some(btn) = button(&b["button"]) {
                    place(Part::Buttons(vec![btn]), out);
                }
            }
            Some("Separator") => {
                if b["divider"].as_bool().unwrap_or(true) {
                    place(Part::Line, out)
                }
            }
            Some("Container") if !boxed => {
                let accent = b["accent"].as_str().map(str::to_string);
                blocks_into(&b["components"], true, &accent, out);
            }
            // pictures and files inside components: the Zrzur app shows them
            _ => {}
        }
    }
}

/// The pieces under a message, in order
pub fn parse(components: &Value) -> Vec<Block> {
    let mut out = Vec::new();
    blocks_into(components, false, &None, &mut out);
    out
}

/// The select menu with this id, anywhere in the message's components
pub fn find_select(components: &Value, id: &str) -> Option<Select> {
    parse(components).into_iter().find_map(|b| match b.part {
        Part::Select(s) if s.id == id => Some(s),
        _ => None,
    })
}

/// A button was pressed or values were chosen
pub fn use_body(channel: &str, message: &str, custom_id: &str, values: Option<Vec<String>>, nonce: &str) -> Value {
    let mut body = json!({
        "type": "Component",
        "channel_id": channel,
        "message_id": message,
        "custom_id": custom_id,
        "nonce": nonce,
        "locale": "en",
    });
    if let Some(values) = values {
        body["values"] = json!(values);
    }
    body
}

/// A field of a bot's form: `kind` 0 one line, 1 several lines, 2 a tick
/// box, 3 a choice (one of `options`), 4 something only the Zrzur app shows
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Field {
    pub id: String,
    pub label: String,
    pub description: String,
    pub kind: i32,
    pub placeholder: String,
    pub required: bool,
    pub min: usize,
    pub max: usize,
    pub value: String,
    pub checked: bool,
    pub options: Vec<SelectOption>,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Modal {
    /// The interaction that opened it
    pub parent: String,
    pub id: String,
    pub title: String,
    pub fields: Vec<Field>,
}

fn field(c: &Value, label: Option<&str>, description: &str) -> Option<Field> {
    let kind = c["type"].as_str()?;
    let id = c["custom_id"].as_str()?.to_string();
    let required = c["required"].as_bool().unwrap_or(kind != "Checkbox");
    let label = label
        .map(str::to_string)
        .or_else(|| c["label"].as_str().map(str::to_string))
        .or_else(|| c["placeholder"].as_str().map(str::to_string))
        .unwrap_or_else(|| id.clone());
    let mut f = Field { id, label, description: description.to_string(), required, ..Default::default() };
    match kind {
        "TextInput" => {
            f.kind = if c["style"].as_str() == Some("Paragraph") { 1 } else { 0 };
            f.placeholder = text(&c["placeholder"]);
            f.min = c["min_length"].as_u64().unwrap_or(0) as usize;
            f.max = c["max_length"].as_u64().unwrap_or(4000) as usize;
            f.value = text(&c["value"]);
        }
        "Checkbox" => {
            f.kind = 2;
            f.required = false;
            f.checked = c["default"].as_bool().unwrap_or(false);
        }
        "RadioGroup" | "StringSelect" => {
            f.kind = 3;
            f.options = select(&json!({"type": "StringSelect", "options": c["options"]})).map(|s| s.options).unwrap_or_default();
            f.value = f.options.iter().find(|o| o.default).map(|o| o.value.clone()).unwrap_or_default();
        }
        _ => f.kind = 4,
    }
    Some(f)
}

/// `InteractionModal`: the form a bot asks you to fill
pub fn parse_modal(v: &Value) -> Option<Modal> {
    let m = &v["modal"];
    let mut fields = Vec::new();
    for b in m["components"].as_array().into_iter().flatten() {
        match b["type"].as_str() {
            Some("Field") => {
                if let Some(f) = field(&b["component"], b["label"].as_str(), b["description"].as_str().unwrap_or_default()) {
                    fields.push(f);
                }
            }
            Some("ActionRow") => {
                if let Some(f) = b["components"].as_array().and_then(|c| c.first()).and_then(|c| field(c, None, "")) {
                    fields.push(f);
                }
            }
            _ => {}
        }
    }
    Some(Modal {
        parent: v["id"].as_str()?.to_string(),
        id: m["custom_id"].as_str()?.to_string(),
        title: text(&m["title"]),
        fields,
    })
}

/// What is wrong with the form as filled, if anything
pub fn check(m: &Modal) -> Option<String> {
    for f in &m.fields {
        let len = f.value.chars().count();
        match f.kind {
            0 | 1 if f.required && f.value.trim().is_empty() => return Some(format!("Fill in \"{}\".", f.label)),
            0 | 1 if len > 0 && len < f.min => return Some(format!("\"{}\" needs at least {} characters.", f.label, f.min)),
            0 | 1 if len > f.max => return Some(format!("\"{}\" can have up to {} characters.", f.label, f.max)),
            3 if f.required && f.value.is_empty() => return Some(format!("Pick one for \"{}\".", f.label)),
            4 if f.required => return Some("This form needs the Zrzur app.".into()),
            _ => {}
        }
    }
    None
}

/// The filled form for the bot
pub fn submit_body(m: &Modal, channel: &str, nonce: &str) -> Value {
    let fields: Vec<Value> = m
        .fields
        .iter()
        .filter_map(|f| match f.kind {
            0 | 1 => Some(json!({"custom_id": f.id, "value": f.value})),
            2 => Some(json!({"custom_id": f.id, "checked": f.checked})),
            3 if !f.value.is_empty() => Some(json!({"custom_id": f.id, "value": f.value})),
            _ => None,
        })
        .collect();
    json!({
        "type": "ModalSubmit",
        "channel_id": channel,
        "parent_id": m.parent,
        "custom_id": m.id,
        "fields": fields,
        "nonce": nonce,
        "locale": "en",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_cards_and_menus() {
        let v = json!([
            {"type": "Container", "accent": "#55DCC8", "components": [
                {"type": "Text", "content": "**Match ready**"},
                {"type": "Separator"},
                {"type": "ActionRow", "components": [
                    {"type": "Button", "style": "Success", "label": "Join", "custom_id": "join"},
                    {"type": "Button", "style": "Link", "label": "Site", "url": "https://zrzur.com"}]}]},
            {"type": "ActionRow", "components": [
                {"type": "StringSelect", "custom_id": "map", "placeholder": "Pick a map", "max_values": 2,
                 "options": [{"label": "Dust", "value": "dust"}, {"label": "Nuke", "value": "nuke", "default": true}]}]},
            {"type": "Gallery", "items": []}
        ]);
        let b = parse(&v);
        assert_eq!(b.len(), 4);
        assert!(b[0].boxed && b[0].accent.as_deref() == Some("#55DCC8"));
        assert!(matches!(&b[2].part, Part::Buttons(x) if x[0].style == 2 && x[1].style == 4 && x[1].url == "https://zrzur.com"));
        let s = find_select(&v, "map").unwrap();
        assert_eq!((s.min, s.max, s.options[1].default), (1, 2, true));
        let body = use_body("C", "M", "map", Some(vec!["dust".into()]), "n");
        assert_eq!(body["values"][0], "dust");
        assert!(use_body("C", "M", "join", None, "n").get("values").is_none());
    }

    #[test]
    fn a_bots_form() {
        let v = json!({"type": "InteractionModal", "id": "I1", "channel_id": "C", "modal": {
            "custom_id": "report", "title": "Report", "components": [
                {"type": "Field", "label": "Why", "component": {"type": "TextInput", "custom_id": "why", "style": "Paragraph", "max_length": 10}},
                {"type": "ActionRow", "components": [{"type": "TextInput", "custom_id": "who", "label": "Who", "required": false}]},
                {"type": "Field", "label": "Agree", "component": {"type": "Checkbox", "custom_id": "ok"}}]}});
        let mut m = parse_modal(&v).unwrap();
        assert_eq!((m.parent.as_str(), m.fields.len(), m.fields[0].kind, m.fields[2].kind), ("I1", 3, 1, 2));
        assert!(check(&m).unwrap().contains("Why"));
        m.fields[0].value = "spam".into();
        m.fields[2].checked = true;
        assert!(check(&m).is_none());
        let body = submit_body(&m, "C", "n");
        assert_eq!(body["fields"][0], json!({"custom_id": "why", "value": "spam"}));
        assert_eq!(body["fields"][2], json!({"custom_id": "ok", "checked": true}));
        m.fields[0].value = "far too long text".into();
        assert!(check(&m).is_some());
    }
}
