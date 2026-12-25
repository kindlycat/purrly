//! Twitch EventSub over WebSocket, for AutoMod-held messages (Twitch only
//! tells moderators about held messages through EventSub, not IRC) and for
//! announcements (`channel.chat.notification` carries the announcement
//! notice type and its colour).
//!
//! The connection announces its session id (`Event::Session`) so the app can
//! create the `automod.message.hold` / `automod.message.update` and
//! `channel.chat.notification` subscriptions through Helix for each open
//! channel.

use std::time::Duration;

use crate::net::ws;

const EVENTS_URL: &str = "wss://eventsub.wss.twitch.tv/ws";

/// An event type to subscribe to, with its version.
pub type Topic = (&'static str, &'static str);

/// What the app listens to in every open channel.
pub const CHANNEL_TOPICS: &[Topic] = &[
    // Announcements, with their colour.
    ("channel.chat.notification", "1"),
    // Not `stream.online`/`stream.offline`: in channels that have not
    // authorised the app they cost 1 each, out of 10 for all subscriptions.
];

/// What the app listens to in the channels the user moderates (Twitch answers
/// 403 elsewhere). Version 2 carries the reason of a hold.
pub const MODERATOR_TOPICS: &[Topic] = &[
    ("automod.message.hold", "2"),
    ("automod.message.update", "2"),
];

/// The condition of a subscription to `topic` in a channel, for `user_id`.
pub fn condition(topic: &str, broadcaster_id: &str, user_id: &str) -> serde_json::Value {
    let mut condition = serde_json::json!({ "broadcaster_user_id": broadcaster_id });
    if topic.starts_with("automod.") {
        condition["moderator_user_id"] = user_id.into();
    } else if topic == "channel.chat.notification" {
        condition["user_id"] = user_id.into();
    }
    condition
}

/// A message held by AutoMod for review.
#[derive(Debug, Clone)]
pub struct AutoModHold {
    pub broadcaster_login: String,
    pub user_id: String,
    pub user_login: String,
    pub user_name: String,
    pub message_id: String,
    pub text: String,
    /// Why it was held: `automod`, `blocked_term`, `blocked_link`, `unknown`.
    pub reason: String,
    /// The blocked terms (or links) found in the message (v2 events).
    pub blocked_terms: Vec<String>,
}

/// The resolution of a held message (approved or denied, by a moderator or
/// the broadcaster).
#[derive(Debug, Clone)]
pub struct AutoModUpdate {
    pub broadcaster_login: String,
    pub message_id: String,
    /// `approved` or `denied`.
    pub status: String,
}

/// An announcement shown in chat (`channel.chat.notification` with
/// `notice_type` `announcement` / `shared_chat_announcement`).
#[derive(Debug, Clone)]
pub struct ChatAnnouncement {
    pub broadcaster_login: String,
    pub message_id: String,
    pub user_id: String,
    pub user_login: String,
    pub user_name: String,
    /// The announcement text (`message.text`).
    pub text: String,
    /// Unix ms from the event's `message` / receive time when absent.
    pub ts: u64,
    /// `PRIMARY`, `BLUE`, `GREEN`, `ORANGE` or `PURPLE`.
    pub color: String,
}

/// What the EventSub connection reports to the app.
#[derive(Debug, Clone)]
pub enum Event {
    /// A new WebSocket session is ready; the app creates the subscriptions
    /// for its open channels against this session id.
    Session(String),
    /// The session goes on over a new connection, with its subscriptions. Holds
    /// its id there.
    Moved(String),
    /// A message was held by AutoMod.
    AutoModHold(AutoModHold),
    /// A held message was approved or denied, or nobody reviewed it in time.
    AutoModUpdate(AutoModUpdate),
    /// An announcement was shown in chat (carries its colour).
    Announcement(ChatAnnouncement),
}

/// Connects to EventSub in the background and returns the receiver of its
/// events. Reconnects (with backoff) until the receiver is dropped.
pub fn connect_events() -> async_channel::Receiver<Event> {
    let (tx, rx) = async_channel::unbounded();
    smol::spawn(keep_connected(EVENTS_URL.to_string(), tx)).detach();
    rx
}

async fn keep_connected(url: String, tx: async_channel::Sender<Event>) {
    let mut backoff = ws::Backoff::new();
    while !tx.is_closed() {
        let started = std::time::Instant::now();
        if let Some((mut ws, id)) = open(&url).await {
            if tx.send(Event::Session(id)).await.is_err() {
                return;
            }
            loop {
                match listen(&mut ws, &tx).await {
                    SessionOutcome::Closed => return,
                    SessionOutcome::Lost => break,
                    SessionOutcome::Reconnect(next) => {
                        // Events keep coming over the old connection until the
                        // new one is welcomed.
                        let moved = smol::future::or(open(&next), async {
                            listen(&mut ws, &tx).await;
                            smol::future::pending().await
                        })
                        .await;
                        // What it received by then.
                        let _ = smol::future::poll_once(listen(&mut ws, &tx)).await;
                        let Some((new, id)) = moved else {
                            break;
                        };
                        ws = new;
                        if tx.send(Event::Moved(id)).await.is_err() {
                            return;
                        }
                    }
                }
            }
        }
        backoff.wait(started).await;
    }
}

enum SessionOutcome {
    Closed,
    Lost,
    /// The server asked us to move to a new URL (session_reconnect).
    Reconnect(String),
}

/// A human-readable reason for an `automod.message.hold` event: version 2's
/// `reason` (`automod`, `blocked_term`, `blocked_link`, `unknown`), with the
/// AutoMod category for `automod` holds and the matched blocked term(s) for
/// `blocked_term` / `blocked_link` holds. Version 1 events only had
/// `category`/`level` directly on the event.
fn describe_hold_reason(event: &serde_json::Value) -> String {
    let reason = event["reason"].as_str().unwrap_or("");
    match reason {
        "automod" => {
            let category = event["automod"]["category"].as_str().unwrap_or("");
            if category.is_empty() {
                "automod".to_string()
            } else {
                format!("automod ({category})")
            }
        }
        "blocked_term" | "blocked_link" => {
            let base = if reason == "blocked_link" {
                "blocked link"
            } else {
                "blocked term"
            };
            let terms = blocked_terms(event);
            if terms.is_empty() {
                base.to_string()
            } else {
                format!(
                    "{base}: {}",
                    terms
                        .iter()
                        .map(|t| format!("\"{t}\""))
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            }
        }
        "unknown" => "unknown".to_string(),
        "" => {
            // v1 payloads have no `reason`, only `category`.
            let category = event["automod"]["category"]
                .as_str()
                .or_else(|| event["category"].as_str())
                .unwrap_or("");
            if category.is_empty() {
                "unknown".to_string()
            } else {
                category.to_string()
            }
        }
        other => other.to_string(),
    }
}

/// The blocked terms (or links) matched in the message, taken from the v2
/// event's `blocked_term.terms_found` boundaries (Unicode code point offsets
/// into the message text).
fn blocked_terms(event: &serde_json::Value) -> Vec<String> {
    let text: Vec<char> = event["message"]["text"]
        .as_str()
        .unwrap_or("")
        .chars()
        .collect();
    let mut out: Vec<String> = Vec::new();
    let Some(found) = event["blocked_term"]["terms_found"].as_array() else {
        return out;
    };
    for term in found {
        let (Some(start), Some(end)) = (
            term["boundary"]["start_pos"].as_u64(),
            term["boundary"]["end_pos"].as_u64(),
        ) else {
            continue;
        };
        let (start, end) = (start as usize, end as usize);
        if start > end || end >= text.len() {
            continue;
        }
        let matched: String = text[start..=end].iter().collect();
        if !matched.is_empty() && !out.contains(&matched) {
            out.push(matched);
        }
    }
    out
}

/// Parses an RFC3339 timestamp (like `2026-01-02T03:04:05.678Z`) to unix ms.
fn parse_rfc3339_ms(s: &str) -> Option<u64> {
    let time: jiff::Timestamp = s.parse().ok()?;
    time.as_millisecond().try_into().ok()
}

/// Connects and waits for the welcome. Returns the connection and the session's
/// id.
async fn open(url: &str) -> Option<(ws::Connection, String)> {
    let mut ws = ws::connect(url).await?;
    // The first message must be session_welcome; it gives the session id and
    // the keepalive interval.
    loop {
        let v = ws.read_json().await?;
        match v["metadata"]["message_type"].as_str() {
            Some("session_welcome") => {
                let session = &v["payload"]["session"];
                let keepalive = session["keepalive_timeout_seconds"].as_u64();
                // The server sends a keepalive at least every `keepalive`
                // seconds; a connection silent for longer is dead.
                ws.set_silence_limit(Duration::from_secs(keepalive.unwrap_or(10).max(1) * 2));
                let id = session["id"].as_str().filter(|id| !id.is_empty())?;
                return Some((ws, id.to_string()));
            }
            Some("session_keepalive") => continue,
            _ => return None,
        }
    }
}

/// Passes the events of a session on until it ends or moves.
async fn listen(ws: &mut ws::Connection, tx: &async_channel::Sender<Event>) -> SessionOutcome {
    loop {
        let Some(v) = ws.read_json().await else {
            return SessionOutcome::Lost;
        };
        match v["metadata"]["message_type"].as_str() {
            Some("session_keepalive") => {}
            Some("session_reconnect") => {
                let next = v["payload"]["session"]["reconnect_url"]
                    .as_str()
                    .unwrap_or(EVENTS_URL)
                    .to_string();
                return SessionOutcome::Reconnect(next);
            }
            Some("notification") => {
                let sub_type = v["metadata"]["subscription_type"].as_str().unwrap_or("");
                let event = &v["payload"]["event"];
                match sub_type {
                    "automod.message.hold" => {
                        let hold = AutoModHold {
                            broadcaster_login: event["broadcaster_user_login"]
                                .as_str()
                                .unwrap_or("")
                                .to_string(),
                            user_id: event["user_id"].as_str().unwrap_or("").to_string(),
                            user_login: event["user_login"].as_str().unwrap_or("").to_string(),
                            user_name: event["user_name"].as_str().unwrap_or("").to_string(),
                            message_id: event["message_id"].as_str().unwrap_or("").to_string(),
                            text: event["message"]["text"].as_str().unwrap_or("").to_string(),
                            reason: describe_hold_reason(event),
                            blocked_terms: blocked_terms(event),
                        };
                        if !hold.message_id.is_empty()
                            && tx.send(Event::AutoModHold(hold)).await.is_err()
                        {
                            return SessionOutcome::Closed;
                        }
                    }
                    "automod.message.update" => {
                        let update = AutoModUpdate {
                            broadcaster_login: event["broadcaster_user_login"]
                                .as_str()
                                .unwrap_or("")
                                .to_string(),
                            message_id: event["message_id"].as_str().unwrap_or("").to_string(),
                            status: event["status"].as_str().unwrap_or("").to_string(),
                        };
                        if !update.message_id.is_empty()
                            && tx.send(Event::AutoModUpdate(update)).await.is_err()
                        {
                            return SessionOutcome::Closed;
                        }
                    }
                    _ => {}
                }
                if sub_type == "channel.chat.notification" {
                    let notice_type = event["notice_type"].as_str().unwrap_or("");
                    if matches!(notice_type, "announcement" | "shared_chat_announcement") {
                        let color = event["announcement"]["color"]
                            .as_str()
                            .filter(|c| !c.is_empty())
                            .unwrap_or("PRIMARY");
                        let ann = ChatAnnouncement {
                            broadcaster_login: event["broadcaster_user_login"]
                                .as_str()
                                .unwrap_or("")
                                .to_string(),
                            message_id: event["message_id"].as_str().unwrap_or("").to_string(),
                            user_id: event["chatter_user_id"].as_str().unwrap_or("").to_string(),
                            user_login: event["chatter_user_login"]
                                .as_str()
                                .unwrap_or("")
                                .to_string(),
                            user_name: event["chatter_user_name"]
                                .as_str()
                                .unwrap_or("")
                                .to_string(),
                            text: event["message"]["text"].as_str().unwrap_or("").to_string(),
                            ts: event["message"]["sent_at"]
                                .as_str()
                                .and_then(parse_rfc3339_ms)
                                .unwrap_or_else(crate::time::now_ms),
                            color: color.to_string(),
                        };
                        if !ann.message_id.is_empty()
                            && tx.send(Event::Announcement(ann)).await.is_err()
                        {
                            return SessionOutcome::Closed;
                        }
                    }
                }
            }
            _ => {}
        }
        if tx.is_closed() {
            return SessionOutcome::Closed;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn moves_to_a_new_connection_without_losing_events() {
        use std::net::{TcpListener, TcpStream};
        type Server = tungstenite::WebSocket<TcpStream>;
        let listen = || {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("ws://{}/", listener.local_addr().unwrap());
            (listener, url)
        };
        let accept = |l: &TcpListener| tungstenite::accept(l.accept().unwrap().0).unwrap();
        let send = |server: &mut Server, value: serde_json::Value| {
            let _ = server.send(tungstenite::Message::text(value.to_string()));
        };
        let welcome = |id: &str| {
            json!({ "metadata": { "message_type": "session_welcome" },
                "payload": { "session": { "id": id, "keepalive_timeout_seconds": 10 } } })
        };
        let update = |id: &str| {
            json!({ "metadata": { "message_type": "notification",
                    "subscription_type": "automod.message.update" },
                "payload": { "event": { "message_id": id, "status": "approved" } } })
        };
        let (old, old_url) = listen();
        let (new, new_url) = listen();
        std::thread::spawn(move || {
            let mut first = accept(&old);
            send(&mut first, welcome("a"));
            send(
                &mut first,
                json!({ "metadata": { "message_type": "session_reconnect" },
                    "payload": { "session": { "reconnect_url": new_url } } }),
            );
            let mut second = accept(&new);
            // The app is connected but not welcomed yet.
            send(&mut first, update("over the old one"));
            std::thread::sleep(Duration::from_millis(200));
            send(&mut second, welcome("b"));
            // The old connection is closed by the app.
            while first.read().is_ok() {}
            send(&mut second, update("over the new one"));
            let _ = second.read();
        });
        let (tx, rx) = async_channel::unbounded();
        let mut seen = Vec::new();
        let watch = async {
            while seen.len() < 4 {
                seen.push(match rx.recv().await.unwrap() {
                    Event::Session(id) => format!("session {id}"),
                    Event::Moved(id) => format!("moved {id}"),
                    Event::AutoModUpdate(update) => update.message_id,
                    other => panic!("unexpected: {other:?}"),
                });
            }
        };
        smol::block_on(smol::future::or(
            watch,
            smol::future::or(keep_connected(old_url, tx), async {
                smol::Timer::after(Duration::from_secs(10)).await;
            }),
        ));
        assert_eq!(
            seen,
            [
                "session a",
                "over the old one",
                "moved b",
                "over the new one"
            ]
        );
    }

    #[test]
    fn describes_hold_reasons() {
        let automod = json!({
            "reason": "automod",
            "automod": { "category": "aggression", "level": 1 },
            "message": { "text": "bad words here" },
        });
        assert_eq!(describe_hold_reason(&automod), "automod (aggression)");

        let blocked = json!({
            "reason": "blocked_term",
            "automod": null,
            "message": { "text": "hello badword world badword" },
            "blocked_term": { "terms_found": [
                { "term_id": "1", "boundary": { "start_pos": 6, "end_pos": 12 } },
                { "term_id": "1", "boundary": { "start_pos": 20, "end_pos": 26 } }
            ] },
        });
        assert_eq!(describe_hold_reason(&blocked), "blocked term: \"badword\"");
        assert_eq!(blocked_terms(&blocked), vec!["badword".to_string()]);

        let link = json!({
            "reason": "blocked_link",
            "message": { "text": "go to bad.example.com now" },
            "blocked_term": { "terms_found": [
                { "boundary": { "start_pos": 6, "end_pos": 20 } }
            ] },
        });
        assert_eq!(
            describe_hold_reason(&link),
            "blocked link: \"bad.example.com\""
        );

        let v1 = json!({ "category": "hate", "level": 2, "message": { "text": "x" } });
        assert_eq!(describe_hold_reason(&v1), "hate");

        let unknown = json!({ "reason": "unknown", "message": { "text": "x" } });
        assert_eq!(describe_hold_reason(&unknown), "unknown");
    }

    #[test]
    fn parses_event_times() {
        assert_eq!(parse_rfc3339_ms("1970-01-02T00:00:01Z"), Some(86_401_000));
        assert_eq!(
            parse_rfc3339_ms("1970-01-01T00:00:01.678912345Z"),
            Some(1_678)
        );
        assert_eq!(parse_rfc3339_ms("yesterday"), None);
    }

    #[test]
    fn conditions_carry_only_what_the_topic_takes() {
        assert_eq!(
            condition("channel.chat.notification", "1", "2"),
            serde_json::json!({ "broadcaster_user_id": "1", "user_id": "2" })
        );
        assert_eq!(
            condition("automod.message.hold", "1", "2"),
            serde_json::json!({ "broadcaster_user_id": "1", "moderator_user_id": "2" })
        );
    }
}
