//! Zrzur REST API: the same routes the web app uses for sign-in and voice.

use anyhow::{anyhow, bail, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const API_URL: &str = "https://api.zrzur.com";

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
    /// The file server (avatars, server icons)
    pub files: String,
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

/// The server's error body: `{ "type": "InvalidCredentials", ... }`
fn error_text(status: reqwest::StatusCode, body: &str) -> anyhow::Error {
    let kind = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| v.get("type").and_then(|t| t.as_str()).map(str::to_string));
    match kind.as_deref() {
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
        let mut req = self.http.request(method, format!("{API_URL}{path}"));
        if let Some(token) = &self.token {
            req = req.header("X-Session-Token", token);
        }
        if let Some(body) = body {
            req = req.json(&body);
        }
        let res = req.send().await?;
        let status = res.status();
        let text = res.text().await?;
        if !status.is_success() {
            return Err(error_text(status, &text));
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
        Ok(ServerConfig { ws, files, nodes })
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

    /// LiveKit URL and token for a voice channel or call.
    pub async fn join_call(&self, channel: &str, node: &str) -> Result<(String, String)> {
        let v = self
            .send(
                reqwest::Method::POST,
                &format!("/channels/{channel}/join_call"),
                Some(json!({ "node": node, "force_disconnect": true })),
            )
            .await?;
        let url = v["url"].as_str().ok_or_else(|| anyhow!("no voice url"))?.to_string();
        let token = v["token"].as_str().ok_or_else(|| anyhow!("no voice token"))?.to_string();
        Ok((url, token))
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
        if url.starts_with(API_URL) {
            if let Some(token) = &self.token {
                req = req.header("X-Session-Token", token);
            }
        }
        let res = req.send().await?.error_for_status()?;
        Ok(res.bytes().await?.to_vec())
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
}
