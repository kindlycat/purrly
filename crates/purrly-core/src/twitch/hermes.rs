//! The "Hermes" WebSocket that twitch.tv itself uses, without signing in: it
//! says what happens in any channel. It is not documented, so it may stop working
//! at any time. The user's token must never be sent to it.

use std::collections::BTreeMap;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use async_channel::{Receiver, Sender};
use serde_json::{Value, json};

use super::gql::WEB_CLIENT_ID;
use crate::net::ws;

const HERMES_URL: &str = "wss://hermes.twitch.tv/v1";

/// How long to wait for a subscription before loading the current state. What is
/// loaded earlier has to be loaded again after it.
pub(super) const SUBSCRIBE_TIMEOUT: Duration = Duration::from_secs(3);

/// What Hermes says about a topic.
pub(super) enum Message {
    /// From here on no event is missed: what was loaded before may be outdated.
    /// Comes again after a lost connection.
    Subscribed,
    Event(Value),
}

/// The interest in a topic; dropping it ends it.
pub(super) struct Watch<T> {
    id: u64,
    commands: Sender<Command>,
    pub(super) signals: Receiver<T>,
}

impl<T> Drop for Watch<T> {
    fn drop(&mut self) {
        let _ = self.commands.try_send(Command::Leave(self.id));
    }
}

enum Command {
    Watch(Watcher),
    /// Ends the interest with this id.
    Leave(u64),
}

struct Watcher {
    id: u64,
    topic: String,
    deliver: Box<dyn Fn(&Message) + Send>,
}

/// Follows a topic, such as `pinned-chat-updates-v1.<channel id>`, over one
/// connection shared by all. `read` picks what matters from its messages.
pub(super) fn watch<T: Send + 'static>(
    topic: String,
    read: impl Fn(&Message) -> Option<T> + Send + 'static,
) -> Watch<T> {
    static COMMANDS: OnceLock<Sender<Command>> = OnceLock::new();
    static NEXT_ID: AtomicU64 = AtomicU64::new(0);
    let commands = COMMANDS.get_or_init(|| {
        let (tx, rx) = async_channel::unbounded();
        smol::spawn(keep_connected(rx)).detach();
        tx
    });
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let (tx, signals) = async_channel::unbounded();
    let _ = commands.try_send(Command::Watch(Watcher {
        id,
        topic,
        deliver: Box::new(move |message| {
            if let Some(signal) = read(message) {
                // Fails only for a watch that is just ending.
                let _ = tx.try_send(signal);
            }
        }),
    }));
    Watch {
        id,
        commands: commands.clone(),
        signals,
    }
}

#[derive(Default)]
struct Watchers(Vec<Watcher>);

impl Watchers {
    fn apply(&mut self, command: Command) {
        match command {
            Command::Watch(watcher) => self.0.push(watcher),
            Command::Leave(id) => self.0.retain(|watcher| watcher.id != id),
        }
    }

    fn deliver(&self, topic: &str, message: &Message) {
        for watcher in self.0.iter().filter(|w| w.topic == topic) {
            (watcher.deliver)(message);
        }
    }
}

/// Keeps a connection open while there is a topic to follow.
async fn keep_connected(commands: Receiver<Command>) {
    let mut watchers = Watchers::default();
    let mut backoff = ws::Backoff::new();
    loop {
        while watchers.0.is_empty() {
            let Ok(command) = commands.recv().await else {
                return;
            };
            watchers.apply(command);
        }
        let started = Instant::now();
        run_session(&mut watchers, &commands).await;
        if !watchers.0.is_empty() {
            backoff.wait(started).await;
        }
    }
}

/// The topics subscribed to in a session, with the ids of the subscriptions.
#[derive(Default)]
struct Subscriptions {
    ids: BTreeMap<String, String>,
    created: u64,
}

impl Subscriptions {
    /// What to send to follow the topics of `watchers` and no others.
    fn update(&mut self, watchers: &Watchers) -> Vec<Value> {
        let wanted = |topic: &str| watchers.0.iter().any(|w| w.topic == topic);
        let mut messages = Vec::new();
        self.ids.retain(|topic, id| {
            let keep = wanted(topic);
            if !keep {
                messages.push(request("unsubscribe", json!({ "id": id })));
            }
            keep
        });
        for watcher in &watchers.0 {
            let topic = &watcher.topic;
            if self.ids.contains_key(topic) {
                continue;
            }
            self.created += 1;
            let id = format!("sub{:018}", self.created);
            let subscription = json!({ "id": id, "type": "pubsub", "pubsub": { "topic": topic } });
            messages.push(request("subscribe", subscription));
            self.ids.insert(topic.clone(), id);
        }
        messages
    }

    /// The topic a message of the server is about, and what it says.
    fn read(&self, message: &Value) -> Option<(&str, Message)> {
        let (subscription, content) = match message["type"].as_str()? {
            "subscribeResponse" => {
                let response = &message["subscribeResponse"];
                (response["result"] == "ok").then_some(())?;
                (&response["subscription"], Message::Subscribed)
            }
            "notification" => {
                let notification = &message["notification"];
                let event = serde_json::from_str(notification["pubsub"].as_str()?).ok()?;
                (&notification["subscription"], Message::Event(event))
            }
            _ => return None,
        };
        let id = subscription["id"].as_str()?;
        let (topic, _) = self.ids.iter().find(|(_, known)| *known == id)?;
        Some((topic, content))
    }
}

fn request(kind: &str, content: Value) -> Value {
    json!({
        "type": kind,
        "id": format!("{kind}-{}", content["id"].as_str().unwrap_or_default()),
        kind: content,
        "timestamp": jiff::Timestamp::now().to_string(),
    })
}

/// Follows the topics until the connection is lost or nobody is left.
async fn run_session(watchers: &mut Watchers, commands: &Receiver<Command>) {
    let url = format!("{HERMES_URL}?clientId={WEB_CLIENT_ID}");
    let Some(mut ws) = ws::connect(&url).await else {
        return;
    };
    let Some(welcome) = ws.read_json().await.filter(|v| v["type"] == "welcome") else {
        return;
    };
    // The server sends something at least this often.
    let keepalive = welcome["welcome"]["keepaliveSec"].as_u64().unwrap_or(15);
    ws.set_silence_limit(Duration::from_secs(keepalive.max(1) * 2));

    let mut subscriptions = Subscriptions::default();
    loop {
        while let Ok(command) = commands.try_recv() {
            watchers.apply(command);
        }
        if watchers.0.is_empty() {
            return;
        }
        for message in subscriptions.update(watchers) {
            if !ws.send_json(&message).await {
                return;
            }
        }
        let message = smol::future::or(async { Ok(ws.read_json().await) }, async {
            Err(commands.recv().await)
        })
        .await;
        match message {
            Ok(Some(message)) => {
                if message["type"] == "reconnect" {
                    return;
                }
                if let Some((topic, message)) = subscriptions.read(&message) {
                    watchers.deliver(topic, &message);
                }
            }
            Err(Ok(command)) => watchers.apply(command),
            Ok(None) | Err(Err(_)) => return,
        }
    }
}

/// Checks that the server takes a subscription to `topic`. Needs the network.
#[cfg(test)]
pub(super) async fn assert_subscribes(topic: String) {
    let watch = watch(topic, |message| {
        Some(matches!(message, Message::Subscribed))
    });
    let answer = smol::future::or(async { watch.signals.recv().await.ok() }, async {
        smol::Timer::after(Duration::from_secs(20)).await;
        None
    });
    assert_eq!(answer.await, Some(true));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn watchers_share_subscriptions() {
        let mut watchers = Watchers::default();
        let mut signals = Vec::new();
        for (id, topic) in [(1, "pins.10"), (2, "pins.10"), (3, "predictions.10")] {
            let (tx, rx) = async_channel::unbounded();
            signals.push(rx);
            watchers.apply(Command::Watch(Watcher {
                id,
                topic: topic.into(),
                deliver: Box::new(move |message| {
                    let event = match message {
                        Message::Subscribed => Value::Null,
                        Message::Event(event) => event.clone(),
                    };
                    tx.try_send(event).unwrap();
                }),
            }));
        }
        let mut subscriptions = Subscriptions::default();
        let sent = subscriptions.update(&watchers);
        let topics: Vec<_> = sent
            .iter()
            .map(|message| message["subscribe"]["pubsub"]["topic"].as_str().unwrap())
            .collect();
        assert_eq!(topics, ["pins.10", "predictions.10"]);
        assert!(subscriptions.update(&watchers).is_empty());

        let first = sent[0]["subscribe"]["id"].clone();
        let event = json!({ "type": "unpin-message" });
        for message in [
            json!({ "type": "subscribeResponse", "subscribeResponse": {
                "subscription": { "id": first }, "result": "ok",
            } }),
            json!({ "type": "notification", "notification": {
                "subscription": { "id": first }, "pubsub": event.to_string(),
            } }),
        ] {
            let (topic, message) = subscriptions.read(&message).unwrap();
            assert_eq!(topic, "pins.10");
            watchers.deliver(topic, &message);
        }
        for signals in &signals[..2] {
            assert_eq!(signals.try_recv().unwrap(), Value::Null);
            assert_eq!(signals.try_recv().unwrap(), event);
        }
        assert!(signals[2].is_empty());
        let refused = json!({ "type": "subscribeResponse", "subscribeResponse": {
            "subscription": { "id": first }, "result": "error",
        } });
        assert!(subscriptions.read(&refused).is_none());
        assert!(
            subscriptions
                .read(&json!({ "type": "keepalive" }))
                .is_none()
        );

        // Only when the last one leaves.
        watchers.apply(Command::Leave(1));
        assert!(subscriptions.update(&watchers).is_empty());
        watchers.apply(Command::Leave(2));
        let sent = subscriptions.update(&watchers);
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0]["unsubscribe"]["id"], first);
    }
}
