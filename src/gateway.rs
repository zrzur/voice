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
/// `send`: frames for the server (typing); dropped while offline.
pub async fn run(
    ws: String,
    token: String,
    out: mpsc::UnboundedSender<GatewayEvent>,
    mut send: mpsc::UnboundedReceiver<Value>,
) {
    let url = format!(
        "{ws}/?version=1&format=json&ready=users&ready=servers&ready=channels&ready=members&ready=voice_states"
    );
    let mut attempt = 0u32;
    let mut refused = 0u32;
    loop {
        let mut was_ready = false;
        match once(&url, &token, &out, &mut send, &mut was_ready).await {
            // one refusal may come from a restarting server; two in a row is real
            Ok(Stop::SignedOut) => {
                refused += 1;
                if refused >= 2 {
                    let _ = out.send(GatewayEvent::SignedOut);
                    return;
                }
            }
            Ok(Stop::Closed) => {
                refused = 0;
                if out.is_closed() {
                    return;
                }
            }
            Err(error) => log::warn!("events socket: {error:#}"),
        }
        if out.send(GatewayEvent::Offline).is_err() {
            return;
        }
        // a connection that worked starts the waits over: one drop after
        // hours online is retried in 1 s, not in the longest wait
        if was_ready {
            attempt = 0;
        }
        attempt = attempt.saturating_add(1);
        let wait = backoff(attempt);
        tokio::time::sleep(wait).await;
        if out.is_closed() {
            return;
        }
    }
}

/// The wait before connecting again: 1, 4, 9, 16, then 25 s
fn backoff(attempt: u32) -> Duration {
    Duration::from_secs(u64::from(attempt.min(5)).pow(2).clamp(1, 30))
}

/// The longest connecting (TCP, TLS, upgrade) may take
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

enum Stop {
    Closed,
    SignedOut,
}

async fn once(
    url: &str,
    token: &str,
    out: &mpsc::UnboundedSender<GatewayEvent>,
    send: &mut mpsc::UnboundedReceiver<Value>,
    was_ready: &mut bool,
) -> anyhow::Result<Stop> {
    let (socket, _) = tokio::time::timeout(CONNECT_TIMEOUT, tokio_tungstenite::connect_async(url))
        .await
        .map_err(|_| anyhow::anyhow!("connecting timed out"))??;
    let (mut tx, mut rx) = socket.split();
    tx.send(Message::text(json!({ "type": "Authenticate", "token": token }).to_string())).await?;

    let mut ping = tokio::time::interval(Duration::from_secs(20));
    ping.tick().await;
    let mut last_answer = tokio::time::Instant::now();
    // what piled up while offline is old news ("typing" from a minute ago)
    while send.try_recv().is_ok() {}
    loop {
        tokio::select! {
            // (no more senders: this branch just stops; the rest goes on)
            Some(frame) = send.recv() => {
                tx.send(Message::text(frame.to_string())).await?;
            }
            // signed out or the account changed: nobody listens any more,
            // so this socket closes at once (it would stay open otherwise)
            _ = out.closed() => return Ok(Stop::Closed),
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
                        *was_ready = true;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_grows_then_stays() {
        let secs: Vec<u64> = (1..=8).map(|a| backoff(a).as_secs()).collect();
        assert_eq!(secs, [1, 4, 9, 16, 25, 25, 25, 25]);
        assert_eq!(backoff(0).as_secs(), 1);
    }
}
