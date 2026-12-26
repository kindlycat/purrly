//! Twitch EventSub over WebSocket, for AutoMod-held messages: Twitch tells
//! moderators about them only here, not over IRC. Whispers come from here too.
//!
//! The connection announces its session id (`Event::Session`) so the app can
//! create the `automod.message.hold` / `automod.message.update` subscriptions
//! through Helix for each open channel that the user moderates, and
//! the one for whispers.

use std::time::Duration;

use crate::net::ws;

const EVENTS_URL: &str = "wss://eventsub.wss.twitch.tv/ws";

/// An event type to subscribe to, with its version.
pub type Topic = (&'static str, &'static str);

/// What the app listens to in the channels the user moderates (Twitch answers
/// 403 elsewhere). Version 2 carries the reason of a hold.
///
/// Not `stream.online`/`stream.offline`: in channels that have not authorised
/// the app they cost 1 each, out of 10 for all subscriptions.
pub const MODERATOR_TOPICS: &[Topic] = &[
    ("automod.message.hold", "2"),
    ("automod.message.update", "2"),
];

/// The whispers the signed-in user receives (user:manage:whispers).
pub const WHISPER_TOPIC: Topic = ("user.whisper.message", "1");

/// The condition of a subscription to `topic` for the user with the id
/// `user_id`, in the channel `broadcaster_id` if it is about a channel.
pub fn condition(topic: Topic, broadcaster_id: &str, user_id: &str) -> serde_json::Value {
    if topic == WHISPER_TOPIC {
        return serde_json::json!({ "user_id": user_id });
    }
    serde_json::json!({
        "broadcaster_user_id": broadcaster_id,
        "moderator_user_id": user_id,
    })
}

/// A whisper sent to the signed-in user.
#[derive(Debug, Clone, PartialEq)]
pub struct Whisper {
    pub id: String,
    /// Who sent it.
    pub user_id: String,
    pub login: String,
    pub name: String,
    pub text: String,
}

impl Whisper {
    fn parse(event: &serde_json::Value) -> Option<Self> {
        let text = |value: &serde_json::Value| {
            let text = value.as_str().filter(|text| !text.is_empty());
            text.map(str::to_string)
        };
        let login = text(&event["from_user_login"])?;
        Some(Self {
            id: text(&event["whisper_id"])?,
            user_id: text(&event["from_user_id"])?,
            name: text(&event["from_user_name"]).unwrap_or_else(|| login.clone()),
            login,
            text: text(&event["whisper"]["text"])?,
        })
    }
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
    /// The user received a whisper.
    Whisper(Whisper),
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
                    "user.whisper.message" => {
                        if let Some(whisper) = Whisper::parse(event)
                            && tx.send(Event::Whisper(whisper)).await.is_err()
                        {
                            return SessionOutcome::Closed;
                        }
                    }
                    _ => {}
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
    fn a_whisper_names_its_sender() {
        let event = |name: &str, text: &str| {
            json!({
                "from_user_id": "1", "from_user_login": "bob", "from_user_name": name,
                "to_user_id": "2", "to_user_login": "amy", "to_user_name": "Amy",
                "whisper_id": "w", "whisper": { "text": text },
            })
        };
        let whisper = Whisper::parse(&event("Bob", "a secret")).unwrap();
        assert_eq!((&*whisper.id, &*whisper.user_id), ("w", "1"));
        assert_eq!((&*whisper.login, &*whisper.name), ("bob", "Bob"));
        assert_eq!(whisper.text, "a secret");
        assert_eq!(Whisper::parse(&event("", "hi")).unwrap().name, "bob");
        assert_eq!(Whisper::parse(&event("Bob", "")), None);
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
}
