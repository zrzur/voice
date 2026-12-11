//! Zrzur REST API: the same routes the web app uses for sign-in and voice.

use anyhow::{anyhow, bail, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const API_URL: &str = "https://api.zrzur.com";
/// The largest picture read (avatars, icons, previews; 12 MB)
const PICTURE_MAX: usize = 12 * 1024 * 1024;

/// A signed-in session, as kept on this computer (see session.rs).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Session {
    pub token: String,
    pub user_id: String,
}

#[derive(Clone, Debug)]
pub struct VoiceNode {
    pub name: String,
    pub url: String,
}

#[derive(Clone, Debug)]
pub struct ServerConfig {
    pub ws: String,
    /// The file server (avatars, server icons, files in messages)
    pub files: String,
    /// Zrzur's link proxy: pictures of link previews come through it, never
    /// from the other site (which would see your address)
    pub proxy: Option<String>,
    pub nodes: Vec<VoiceNode>,
}

/// "Continue with Zrzur": a sign-in request the Zrzur app (or the website)
/// allows. `code` goes in the link; `secret` never leaves this app.
#[derive(Clone, Debug)]
pub struct Handoff {
    pub code: String,
    pub secret: String,
    pub expires_in: u64,
}

pub enum Claim {
    Waiting,
    Done(Session),
}

pub enum LoginResult {
    Ok(Session),
    /// Two-factor needed: a ticket and the methods the account allows.
    Mfa { ticket: String, methods: Vec<String> },
}

#[derive(Clone)]
pub struct Api {
    http: reqwest::Client,
    token: Option<String>,
}

/// The error's kind from the server's body: `{ "type": "InvalidCredentials", ... }`
fn error_kind(body: &str) -> Option<String> {
    serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| v.get("type").and_then(|t| t.as_str()).map(str::to_string))
}

/// Errors of reading or writing in the chat, where the same kinds mean
/// something else than for joining a room
fn chat_error_text(status: reqwest::StatusCode, body: &str) -> anyhow::Error {
    match error_kind(body).as_deref() {
        Some("MissingPermission") => anyhow!("You can't send messages in this chat."),
        Some("InSlowmode") => anyhow!("Slow mode is on here. Wait a moment before the next message."),
        Some("PayloadTooLarge") => anyhow!("That message is too long."),
        Some("EmptyMessage") => anyhow!("Write something first."),
        Some("AutoModBlocked") => anyhow!("This server's filter blocked that message."),
        Some("BlockedLink") => {
            let domain = serde_json::from_str::<Value>(body).ok().and_then(|v| v["domain"].as_str().map(str::to_string));
            match domain {
                Some(d) => anyhow!("Zrzur Shield blocked that message: {d} is a known scam site."),
                None => anyhow!("Zrzur Shield blocked a link in that message."),
            }
        }
        Some("Blocked") | Some("BlockedByOther") => anyhow!("You can't message this person."),
        Some("DirectMessagesRestricted") => anyhow!("Their privacy settings don't allow your messages."),
        Some("DirectMessagesPaused") => anyhow!("Messages between members who aren't friends are paused on a server you share."),
        Some("NotFound") | Some("UnknownChannel") => anyhow!("This chat is gone."),
        Some("RateLimited") => anyhow!("Too many messages. Wait a moment."),
        _ => error_text(status, body),
    }
}

/// Why a bot command could not run, in the Zrzur app's words
fn interaction_error_text(status: reqwest::StatusCode, body: &str) -> anyhow::Error {
    let v: Value = serde_json::from_str(body).unwrap_or_default();
    match v["type"].as_str() {
        Some("ApplicationOffline") => anyhow!("The bot is offline right now."),
        Some("ApplicationNotInstalled") => anyhow!("This bot is not available in this channel."),
        Some("UnknownCommand") => anyhow!("This command no longer exists."),
        Some("MissingPermission") => anyhow!("You are not allowed to do this."),
        Some("FailedValidation") => match v["error"].as_str() {
            Some(why) if !why.is_empty() => anyhow!("{why}"),
            _ => anyhow!("Some of the values are not valid."),
        },
        Some("InteractionExpired") => anyhow!("This has expired."),
        Some("TooManyRequests") | Some("RateLimited") => anyhow!("Slow down a little and try again."),
        Some("Blocked") => anyhow!("You stopped this bot."),
        Some("UnknownChannel") | Some("InvalidOperation") => anyhow!("Commands can't be used in this chat."),
        _ => chat_error_text(status, body),
    }
}

/// The words of a command's error (already plain)
pub fn interaction_error(e: &anyhow::Error) -> String {
    format!("{e:#}")
}

fn error_text(status: reqwest::StatusCode, body: &str) -> anyhow::Error {
    match error_kind(body).as_deref() {
        Some("InvalidCredentials") => anyhow!("Wrong email or password."),
        Some("InvalidToken") => anyhow!("That code is not right."),
        Some("CaptchaFailed") | Some("CaptchaRequired") => {
            anyhow!("Too many tries. Wait a few minutes, or sign in on zrzur.com first.")
        }
        Some("UnverifiedAccount") => anyhow!("Please verify your email first."),
        Some("RateLimited") => anyhow!("Too many tries. Wait a moment."),
        Some("NotConnected") => anyhow!("You are not in this call."),
        Some("AlreadyConnected") => anyhow!("You are already in this call."),
        Some("CannotJoinCall") => anyhow!("This room is full."),
        Some("MissingPermission") => anyhow!("You don't have permission to join this room."),
        Some("NotFriends") => anyhow!("They have not accepted your message request yet."),
        Some("NotAVoiceChannel") => anyhow!("This is not a voice room."),
        Some("RulesNotAccepted") => anyhow!("Accept this server's rules in the Zrzur app first."),
        Some("VerificationRequired") => anyhow!("This server asks new members to wait or verify before talking. Open it in the Zrzur app."),
        Some("AgeRestricted") | Some("AgeRequirementNotMet") => anyhow!("This room is for adults only."),
        Some("UnknownNode") => anyhow!("The voice server is not available. Try again."),
        Some("LiveKitUnavailable") => anyhow!("The voice server is busy. Try again."),
        Some(other) => anyhow!("{other}"),
        None => anyhow!("Request failed ({status})"),
    }
}

impl Api {
    pub fn new() -> Self {
        let http = reqwest::Client::builder()
            .user_agent(concat!("ZrzurVoice/", env!("CARGO_PKG_VERSION")))
            .timeout(std::time::Duration::from_secs(20))
            .build()
            .expect("http client");
        Self { http, token: None }
    }

    pub fn with_token(&self, token: Option<String>) -> Self {
        Self { http: self.http.clone(), token }
    }

    async fn send(&self, method: reqwest::Method, path: &str, body: Option<Value>) -> Result<Value> {
        self.request(method, path, body, None, error_text).await
    }

    async fn request(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<Value>,
        idempotency_key: Option<&str>,
        errors: fn(reqwest::StatusCode, &str) -> anyhow::Error,
    ) -> Result<Value> {
        let mut req = self.http.request(method, format!("{API_URL}{path}"));
        if let Some(token) = &self.token {
            req = req.header("X-Session-Token", token);
        }
        if let Some(key) = idempotency_key {
            req = req.header("Idempotency-Key", key);
        }
        if let Some(body) = body {
            req = req.json(&body);
        }
        let res = req.send().await?;
        let status = res.status();
        let text = res.text().await?;
        if !status.is_success() {
            return Err(errors(status, &text));
        }
        if text.is_empty() {
            return Ok(Value::Null);
        }
        Ok(serde_json::from_str(&text)?)
    }

    pub async fn config(&self) -> Result<ServerConfig> {
        let v = self.send(reqwest::Method::GET, "/", None).await?;
        let ws = v["ws"].as_str().unwrap_or("wss://events.zrzur.com").to_string();
        let nodes = v["features"]["livekit"]["nodes"]
            .as_array()
            .map(|nodes| {
                nodes
                    .iter()
                    .filter_map(|n| {
                        Some(VoiceNode {
                            name: n["name"].as_str()?.to_string(),
                            url: n["public_url"].as_str()?.to_string(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let files = v["features"]["autumn"]["url"].as_str().unwrap_or("https://cdn.zrzur.com").to_string();
        let proxy = (v["features"]["january"]["enabled"].as_bool() != Some(false))
            .then(|| v["features"]["january"]["url"].as_str().map(|u| u.trim_end_matches('/').to_string()))
            .flatten()
            .filter(|u| !u.is_empty());
        Ok(ServerConfig { ws, files, proxy, nodes })
    }

    fn device_name() -> String {
        let os = if cfg!(target_os = "macos") {
            "macOS"
        } else if cfg!(target_os = "windows") {
            "Windows"
        } else {
            "Linux"
        };
        format!("Zrzur Voice on {os}")
    }

    fn login_result(v: Value) -> Result<LoginResult> {
        match v["result"].as_str() {
            Some("Success") => Ok(LoginResult::Ok(Session {
                token: v["token"].as_str().ok_or_else(|| anyhow!("no token"))?.to_string(),
                user_id: v["user_id"].as_str().ok_or_else(|| anyhow!("no user"))?.to_string(),
            })),
            Some("MFA") => Ok(LoginResult::Mfa {
                ticket: v["ticket"].as_str().unwrap_or_default().to_string(),
                methods: v["allowed_methods"]
                    .as_array()
                    .map(|m| m.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
                    .unwrap_or_default(),
            }),
            Some("Disabled") => bail!("This account is disabled."),
            _ => bail!("Unexpected answer from the server."),
        }
    }

    pub async fn login(&self, email: &str, password: &str) -> Result<LoginResult> {
        let v = self
            .send(
                reqwest::Method::POST,
                "/auth/session/login",
                Some(json!({ "email": email, "password": password, "friendly_name": Self::device_name() })),
            )
            .await?;
        Self::login_result(v)
    }

    /// Second step: an authenticator code, or a recovery code.
    pub async fn login_mfa(&self, ticket: &str, code: &str, recovery: bool) -> Result<LoginResult> {
        let code = code.trim();
        let response = if recovery {
            json!({ "recovery_code": code })
        } else {
            json!({ "totp_code": code.replace(' ', "") })
        };
        let v = self
            .send(
                reqwest::Method::POST,
                "/auth/session/login",
                Some(json!({ "mfa_ticket": ticket, "mfa_response": response, "friendly_name": Self::device_name() })),
            )
            .await?;
        Self::login_result(v)
    }

    /// Ask to be signed in by the Zrzur app or website, where the person is
    /// signed in already: they press Allow there.
    pub async fn handoff_start(&self) -> Result<Handoff> {
        let v = self
            .send(
                reqwest::Method::POST,
                "/auth/session/handoff",
                Some(json!({ "name": Self::device_name() })),
            )
            .await?;
        let text = |k: &str| v[k].as_str().map(str::to_string).ok_or_else(|| anyhow!("Unexpected answer from the server."));
        Ok(Handoff { code: text("code")?, secret: text("secret")?, expires_in: v["expires_in"].as_u64().unwrap_or(300) })
    }

    /// Whether the request was allowed yet; once it was, this app's own session
    pub async fn handoff_claim(&self, handoff: &Handoff) -> Result<Claim> {
        let v = self
            .send(
                reqwest::Method::POST,
                &format!("/auth/session/handoff/{}/claim", handoff.code),
                Some(json!({ "secret": handoff.secret })),
            )
            .await?;
        match v["result"].as_str() {
            Some("Waiting") => Ok(Claim::Waiting),
            Some("Success") => match Self::login_result(v)? {
                LoginResult::Ok(s) => Ok(Claim::Done(s)),
                LoginResult::Mfa { .. } => bail!("Unexpected answer from the server."),
            },
            _ => bail!("Unexpected answer from the server."),
        }
    }

    pub async fn logout(&self) -> Result<()> {
        self.send(reqwest::Method::POST, "/auth/session/logout", None).await?;
        Ok(())
    }

    /// LiveKit URL and token for a voice channel or call. An end-to-end
    /// encrypted call is refused here (see `call_answer`).
    pub async fn join_call(&self, channel: &str, node: &str) -> Result<(String, String)> {
        let v = self
            .send(
                reqwest::Method::POST,
                &format!("/channels/{channel}/join_call"),
                Some(json!({ "node": node, "force_disconnect": true })),
            )
            .await?;
        call_answer(&v)
    }

    /// A "create a room" channel hands out a room of your own.
    pub async fn make_room(&self, channel: &str) -> Result<Value> {
        self.send(reqwest::Method::POST, &format!("/channels/{channel}/rooms"), None).await
    }

    /// Voice bitrate of each supercharge level: (level, bits per second)
    pub async fn voice_levels(&self) -> Result<Vec<(u32, u64)>> {
        let v = self.send(reqwest::Method::GET, "/billing/plans", None).await?;
        Ok(v["levels"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|l| Some((l["level"].as_u64()? as u32, l["voice_bitrate"].as_u64()?)))
            .collect())
    }

    /// A picture (avatar or icon). The session goes only to the API's own
    /// address, never to the file server.
    pub async fn picture(&self, url: &str) -> Result<Vec<u8>> {
        let mut req = self.http.get(url);
        // the API itself, not a look-alike host (api.zrzur.com.example)
        let own = url == API_URL || url.strip_prefix(API_URL).is_some_and(|rest| rest.starts_with('/'));
        if own {
            if let Some(token) = &self.token {
                req = req.header("X-Session-Token", token);
            }
        }
        let mut res = req.send().await?.error_for_status()?;
        // a picture is small: a huge file (a link preview of a video, a
        // broken server) is not read into memory
        if res.content_length().is_some_and(|n| n > PICTURE_MAX as u64) {
            bail!("picture too large");
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = res.chunk().await? {
            if bytes.len() + chunk.len() > PICTURE_MAX {
                bail!("picture too large");
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes)
    }

    pub async fn user(&self, id: &str) -> Result<Value> {
        self.send(reqwest::Method::GET, &format!("/users/{id}"), None).await
    }

    pub async fn voice_state(&self, channel: &str, muted: bool, deafened: bool) -> Result<()> {
        self.send(
            reqwest::Method::PATCH,
            &format!("/channels/{channel}/voice_state"),
            Some(json!({ "muted": muted, "deafened": deafened })),
        )
        .await?;
        Ok(())
    }

    /// The chat's last messages, newest first, with their authors:
    /// `{ messages, users, members }`
    pub async fn messages(&self, channel: &str, limit: u32) -> Result<Value> {
        self.request(
            reqwest::Method::GET,
            &format!("/channels/{channel}/messages?limit={limit}&include_users=true&sort=Latest"),
            None,
            None,
            chat_error_text,
        )
        .await
    }

    /// One message (one that a reply answers, older than the ones loaded)
    pub async fn message(&self, channel: &str, id: &str) -> Result<Value> {
        let path = format!("/channels/{}/messages/{}", path_segment(channel), path_segment(id));
        self.request(reqwest::Method::GET, &path, None, None, chat_error_text).await
    }

    /// Send one message. `nonce` goes as the `Idempotency-Key`: the server
    /// hands it back in the message, and refuses it a second time (a retry
    /// gets a new one).
    /// `reply`: the message this one answers (without pinging its author)
    pub async fn send_message(&self, channel: &str, content: &str, nonce: &str, reply: Option<&str>) -> Result<Value> {
        let mut body = json!({ "content": content });
        if let Some(id) = reply {
            body["replies"] = json!([{ "id": id, "mention": false }]);
        }
        self.request(reqwest::Method::POST, &format!("/channels/{channel}/messages"), Some(body), Some(nonce), chat_error_text)
            .await
    }

    /// Change the words of your own message
    pub async fn edit_message(&self, channel: &str, id: &str, content: &str) -> Result<Value> {
        let path = format!("/channels/{}/messages/{}", path_segment(channel), path_segment(id));
        self.request(reqwest::Method::PATCH, &path, Some(json!({ "content": content })), None, chat_error_text).await
    }

    /// Delete a message (yours, or anyone's with Manage Messages)
    pub async fn delete_message(&self, channel: &str, id: &str) -> Result<()> {
        let path = format!("/channels/{}/messages/{}", path_segment(channel), path_segment(id));
        self.request(reqwest::Method::DELETE, &path, None, None, chat_error_text).await?;
        Ok(())
    }

    /// What your account (and the server's level) allows: screen share size
    /// and frame rate among them
    pub async fn entitlements(&self, server: Option<&str>) -> Result<Value> {
        let path = match server {
            Some(s) => format!("/billing/entitlements?server={}", path_segment(s)),
            None => "/billing/entitlements".to_string(),
        };
        self.send(reqwest::Method::GET, &path, None).await
    }

    /// The bot commands you may use in a server's channel
    pub async fn server_commands(&self, server: &str, channel: &str) -> Result<Value> {
        let path = format!("/servers/{}/commands?channel={}", path_segment(server), path_segment(channel));
        self.send(reqwest::Method::GET, &path, None).await
    }

    /// The commands of a bot (a direct message with it)
    pub async fn bot_commands(&self, bot: &str) -> Result<Value> {
        self.send(reqwest::Method::GET, &format!("/bots/{}/commands", path_segment(bot)), None).await
    }

    /// Run a bot command; the answer comes through the events socket
    pub async fn interaction(&self, body: Value) -> Result<Value> {
        self.request(reqwest::Method::POST, "/interactions", Some(body), None, interaction_error_text).await
    }

    /// Ask a bot for values of the option being written; they come as
    /// `InteractionAutocompleteResult` (or in the answer)
    pub async fn autocomplete(&self, body: Value) -> Result<Value> {
        self.request(reqwest::Method::POST, "/interactions/autocomplete", Some(body), None, interaction_error_text).await
    }

    /// Add (`on`) or take back your reaction
    pub async fn react(&self, channel: &str, message: &str, emoji: &str, on: bool) -> Result<()> {
        let method = if on { reqwest::Method::PUT } else { reqwest::Method::DELETE };
        let path = format!("/channels/{channel}/messages/{message}/reactions/{}", path_segment(emoji));
        self.request(method, &path, None, None, chat_error_text).await?;
        Ok(())
    }
}

/// One part of an address, every byte that is not a letter or digit
/// written as %XX (emoji in the reactions route)
pub fn path_segment(text: &str) -> String {
    text.bytes()
        .map(|b| if b.is_ascii_alphanumeric() || b == b'-' || b == b'_' { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect()
}

/// A query value (the link proxy's `url=`)
pub fn query_value(text: &str) -> String {
    path_segment(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chat_errors_read_as_chat_errors() {
        let bad = reqwest::StatusCode::FORBIDDEN;
        let text = |body: &str| chat_error_text(bad, body).to_string();
        assert_eq!(text(r#"{"type":"MissingPermission","permission":"SendMessage"}"#), "You can't send messages in this chat.");
        assert_eq!(text(r#"{"type":"AutoModBlocked","rule":"no-spam"}"#), "This server's filter blocked that message.");
        assert_eq!(text(r#"{"type":"BlockedLink","domain":"bad.example"}"#), "Zrzur Shield blocked that message: bad.example is a known scam site.");
        // the same kind when joining a room reads as it did
        assert_eq!(error_text(bad, r#"{"type":"MissingPermission"}"#).to_string(), "You don't have permission to join this room.");
        // kinds only the general list knows still read
        assert_eq!(text(r#"{"type":"RulesNotAccepted"}"#), "Accept this server's rules in the Zrzur app first.");
        assert_eq!(text("not json"), "Request failed (403 Forbidden)");
    }

    #[test]
    fn emoji_and_links_go_into_addresses_safely() {
        assert_eq!(path_segment("👍"), "%F0%9F%91%8D");
        assert_eq!(path_segment("01HQQQQQQQQQQQQQQQQQQQQQQQ"), "01HQQQQQQQQQQQQQQQQQQQQQQQ");
        assert_eq!(query_value("https://a.b/c?d=e&f"), "https%3A%2F%2Fa%2Eb%2Fc%3Fd%3De%26f");
    }
}

/// The voice URL and token from a join answer. An end-to-end encrypted call
/// (an encrypted DM or group, proposal 0029) is refused: this app has no
/// chat keys, so it could not hear anyone and would send its own voice in
/// clear. It says where the call can be joined instead.
pub fn call_answer(v: &Value) -> Result<(String, String)> {
    if v["e2ee"].as_bool() == Some(true) {
        return Err(anyhow!("This call is end-to-end encrypted. Join it in Zrzur on the web or desktop."));
    }
    let url = v["url"].as_str().ok_or_else(|| anyhow!("no voice url"))?.to_string();
    let token = v["token"].as_str().ok_or_else(|| anyhow!("no voice token"))?.to_string();
    Ok((url, token))
}

#[cfg(test)]
mod call_answer_tests {
    use super::call_answer;
    use serde_json::json;

    #[test]
    fn a_plain_call_gives_its_url_and_token() {
        let answer = json!({ "url": "wss://voice", "token": "t" });
        assert_eq!(call_answer(&answer).unwrap(), ("wss://voice".to_string(), "t".to_string()));
        let answer = json!({ "url": "wss://voice", "token": "t", "e2ee": false });
        assert!(call_answer(&answer).is_ok());
    }

    #[test]
    fn an_encrypted_call_is_refused_with_where_to_join_it() {
        let answer = json!({ "url": "wss://voice", "token": "t", "e2ee": true });
        let error = call_answer(&answer).unwrap_err().to_string();
        assert!(error.contains("end-to-end encrypted"), "{error}");
        assert!(error.contains("web or desktop"), "{error}");
    }
}
