//! The events socket (`wss://events.zrzur.com`): a trimmed Ready (servers,
//! channels, users and voice states only; no members, emojis or messages),
//! then live events. Reconnects by itself with a growing wait.

use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

#[derive(Debug)]
pub enum GatewayEvent {
    Event(Value),
    Online,
    Offline,
    /// The session was ended elsewhere (signed out in Settings → Sessions).
    SignedOut,
}

/// Runs until the receiver side is dropped or the session is refused.
pub async fn run(ws: String, token: String, out: mpsc::UnboundedSender<GatewayEvent>) {
    let url = format!(
        "{ws}/?version=1&format=json&ready=users&ready=servers&ready=channels&ready=members&ready=voice_states"
    );
    let mut attempt = 0u32;
    let mut refused = 0u32;
    loop {
        match once(&url, &token, &out).await {
            // one refusal may come from a restarting server; two in a row is real
            Ok(Stop::SignedOut) => {
                refused += 1;
                if refused >= 2 {
                    let _ = out.send(GatewayEvent::SignedOut);
                    return;
                }
            }
            Ok(Stop::Closed) => refused = 0,
            Err(error) => log::warn!("events socket: {error:#}"),
        }
        if out.send(GatewayEvent::Offline).is_err() {
            return;
        }
        attempt = attempt.saturating_add(1);
        let wait = Duration::from_secs(u64::from(attempt.min(5)).pow(2).max(1).min(30));
        tokio::time::sleep(wait).await;
        if out.is_closed() {
            return;
        }
    }
}

enum Stop {
    Closed,
    SignedOut,
}

async fn once(url: &str, token: &str, out: &mpsc::UnboundedSender<GatewayEvent>) -> anyhow::Result<Stop> {
    let (socket, _) = tokio_tungstenite::connect_async(url).await?;
    let (mut tx, mut rx) = socket.split();
    tx.send(Message::text(json!({ "type": "Authenticate", "token": token }).to_string())).await?;

    let mut ping = tokio::time::interval(Duration::from_secs(20));
    ping.tick().await;
    let mut last_answer = tokio::time::Instant::now();
    loop {
        tokio::select! {
            _ = ping.tick() => {
                if last_answer.elapsed() > Duration::from_secs(60) {
                    anyhow::bail!("no answer from the events server");
                }
                let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis() as u64;
                tx.send(Message::text(json!({ "type": "Ping", "data": now }).to_string())).await?;
            }
            msg = rx.next() => {
                let Some(msg) = msg else { return Ok(Stop::Closed) };
                let text = match msg? {
                    Message::Text(t) => t.to_string(),
                    Message::Binary(b) => String::from_utf8_lossy(&b).to_string(),
                    Message::Close(_) => return Ok(Stop::Closed),
                    _ => continue,
                };
                last_answer = tokio::time::Instant::now();
                let value: Value = match serde_json::from_str(&text) {
                    Ok(v) => v,
                    Err(_) => continue,
                };
                match value["type"].as_str() {
                    Some("Pong") | Some("Authenticated") => continue,
                    Some("Error") => {
                        let kind = value["data"]["type"].as_str().unwrap_or_default();
                        if kind == "InvalidSession" {
                            return Ok(Stop::SignedOut);
                        }
                        anyhow::bail!("events server error: {kind}");
                    }
                    Some("Logout") => return Ok(Stop::SignedOut),
                    Some("Ready") => {
                        let _ = out.send(GatewayEvent::Online);
                    }
                    _ => {}
                }
                if out.send(GatewayEvent::Event(value)).is_err() {
                    return Ok(Stop::Closed);
                }
            }
        }
    }
}
