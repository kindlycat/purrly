//! The message pinned in a channel's chat.
//!
//! The official API tells it only to those who moderate the channel. For
//! everyone else it comes from what twitch.tv itself uses, without signing in:
//! GraphQL has the current pin, and the "Hermes" WebSocket says when it changes.
//! If they stop working, no pin is shown.

use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use async_channel::{Receiver, Sender};
use http_client::HttpClient;
use serde_json::{Value, json};

use super::Helix;
use super::gql::{self, text_of, unix_ms};
use super::hermes::{self, SUBSCRIBE_TIMEOUT, Watch};
use super::irc::ChatMessage;
use crate::net::retry::retry;

const TOPIC: &str = "pinned-chat-updates-v1";

const QUERY: &str = "query($id: ID!) { channel(id: $id) { pinnedChatMessages(first: 1) { \
    edges { node { id endsAt pinnedBy { login displayName } pinnedMessage { id \
    content { text fragments { text content { ... on Emote { emoteID: id } } } } \
    sender { id login displayName chatColor displayBadges { setID version } } } } } } } }";

#[derive(Debug, Clone, PartialEq)]
pub struct PinnedMessage {
    /// The id of the pin, not of the message; unknown from the official API.
    pub pin_id: Option<String>,
    /// Without its time. From the official API, also without colour and badges.
    pub message: ChatMessage,
    /// Who pinned it.
    pub by_login: String,
    pub by_name: String,
    /// When it is unpinned by itself, in unix milliseconds; `None` for the end
    /// of the stream.
    pub ends_at: Option<u64>,
}

impl PinnedMessage {
    /// Reads the answer to [`QUERY`]; `None` when nothing is pinned.
    fn from_gql(answer: &Value) -> Result<Option<Self>> {
        let channel = &answer["data"]["channel"];
        if channel.is_null() && !answer["errors"].is_null() {
            anyhow::bail!("GraphQL: {}", answer["errors"]);
        }
        let node = &channel["pinnedChatMessages"]["edges"][0]["node"];
        if node["pinnedMessage"].is_null() {
            return Ok(None);
        }
        let (message, sender) = (&node["pinnedMessage"], &node["pinnedMessage"]["sender"]);
        let content = &message["content"];
        let (text, emotes) = join_fragments(content, |f| f["content"]["emoteID"].as_str());
        let badges = sender["displayBadges"].as_array().into_iter().flatten();
        Ok(Some(Self {
            pin_id: node["id"].as_str().map(String::from),
            message: ChatMessage {
                id: text_of(&message["id"]),
                login: text_of(&sender["login"]),
                user_id: text_of(&sender["id"]),
                display_name: text_of(&sender["displayName"]),
                color: sender["chatColor"].as_str().map(String::from),
                badges: badges
                    .map(|badge| (text_of(&badge["setID"]), text_of(&badge["version"])))
                    .collect(),
                text,
                emotes,
                ..Default::default()
            },
            by_login: text_of(&node["pinnedBy"]["login"]),
            by_name: text_of(&node["pinnedBy"]["displayName"]),
            ends_at: unix_ms(&node["endsAt"]),
        }))
    }

    /// Reads the answer of the official API.
    pub(super) fn from_helix(answer: &Value) -> Result<Option<Self>> {
        let Some(pin) = answer["data"].get(0) else {
            return Ok(None);
        };
        let content = &pin["message"];
        anyhow::ensure!(!content.is_null(), "the pin has no content");
        let (text, emotes) = join_fragments(content, |f| f["emote"]["id"].as_str());
        Ok(Some(Self {
            pin_id: None,
            message: ChatMessage {
                id: text_of(&pin["message_id"]),
                login: text_of(&pin["sender_user_login"]),
                user_id: text_of(&pin["sender_user_id"]),
                display_name: text_of(&pin["sender_user_name"]),
                text,
                emotes,
                ..Default::default()
            },
            by_login: text_of(&pin["pinned_by_user_login"]),
            by_name: text_of(&pin["pinned_by_user_name"]),
            ends_at: unix_ms(&pin["ends_at"]),
        }))
    }
}

type EmoteRanges = Vec<(String, Vec<(usize, usize)>)>;

/// The text of a message given in fragments, and where its emotes are, as in
/// chat: by the first and last character. `emote_id` tells a fragment's emote.
fn join_fragments<'a>(
    content: &'a Value,
    emote_id: impl Fn(&'a Value) -> Option<&'a str>,
) -> (String, EmoteRanges) {
    let fragments = content["fragments"].as_array();
    let Some(fragments) = fragments.filter(|fragments| !fragments.is_empty()) else {
        return (text_of(&content["text"]), Vec::new());
    };
    let (mut text, mut length) = (String::new(), 0);
    let mut emotes = EmoteRanges::new();
    for fragment in fragments {
        let part = fragment["text"].as_str().unwrap_or_default();
        let start = length;
        length += part.chars().count();
        text.push_str(part);
        if let Some(id) = emote_id(fragment)
            && length > start
        {
            emotes.push((id.to_string(), vec![(start, length - 1)]));
        }
    }
    (text, emotes)
}

/// Asks twitch.tv's GraphQL for the pin of the channel with this id.
async fn fetch_public(
    http: &Arc<dyn HttpClient>,
    channel_id: &str,
) -> Result<Option<PinnedMessage>> {
    let answer = gql::ask(http, QUERY, json!({ "id": channel_id })).await?;
    PinnedMessage::from_gql(&answer)
}

/// The signed-in user, who moderates the channel.
#[derive(Clone)]
pub struct Moderator {
    pub helix: Helix,
    pub user_id: String,
}

/// Reports the message pinned in the channel with this id: first the current
/// one, or that there is none, then every change, until the receiver is dropped.
/// A `moderator` gets it from the official API.
pub fn follow(
    http: Arc<dyn HttpClient>,
    channel_id: String,
    moderator: Option<Moderator>,
) -> Receiver<Option<PinnedMessage>> {
    let (tx, rx) = async_channel::unbounded();
    let watch = watch(&channel_id);
    smol::spawn(async move {
        let fetch = || async {
            if let Some(Moderator { helix, user_id }) = &moderator
                && let Ok(pin) = helix.pinned_message(&channel_id, user_id).await
            {
                return Ok(pin);
            }
            // Not a moderator any more, or signed in without the permission.
            fetch_public(&http, &channel_id).await
        };
        let load = || async {
            let wanted = || !tx.is_closed();
            retry(&fetch, wanted).await.flatten()
        };
        smol::future::or(report(&watch.signals, load, &tx), tx.closed()).await;
    })
    .detach();
    rx
}

/// What Hermes says about a channel's pin.
#[derive(Debug, Clone, PartialEq)]
enum Signal {
    /// It may be another one now.
    Changed,
    /// The pin with this id was removed.
    Unpinned(String),
}

fn watch(channel_id: &str) -> Watch<Signal> {
    hermes::watch(format!("{TOPIC}.{channel_id}"), Signal::read)
}

impl Signal {
    fn read(message: &hermes::Message) -> Option<Self> {
        let event = match message {
            hermes::Message::Subscribed => return Some(Self::Changed),
            hermes::Message::Event(event) => event,
        };
        match event["type"].as_str()? {
            "pin-message" | "update-message" => Some(Self::Changed),
            "unpin-message" => Some(Self::Unpinned(text_of(&event["data"]["id"]))),
            _ => None,
        }
    }
}

/// Reports the pin to `out`: loads it at the start and when `signals` say that
/// it changed, and ends it when its time is over.
async fn report<Fut: Future<Output = Option<PinnedMessage>>>(
    signals: &Receiver<Signal>,
    load: impl Fn() -> Fut,
    out: &Sender<Option<PinnedMessage>>,
) {
    enum Next {
        Signal(Signal),
        /// This is pinned now.
        Pin(Option<Box<PinnedMessage>>),
    }
    let mut current: Option<PinnedMessage> = None;
    // The last one removed: an answer from just before that may still have it.
    let mut removed: Option<String> = None;
    let mut outdated = true;
    let mut first = true;
    let mut reported = false;
    loop {
        let signal = async {
            match signals.recv().await {
                Ok(signal) => Next::Signal(signal),
                Err(_) => smol::future::pending().await,
            }
        };
        let work = async {
            if outdated {
                if first {
                    smol::Timer::after(SUBSCRIBE_TIMEOUT).await;
                }
                return Next::Pin(load().await.map(Box::new));
            }
            match current.as_ref().and_then(|pin| pin.ends_at) {
                Some(end) => {
                    let left = end.saturating_sub(crate::time::now_ms());
                    smol::Timer::after(Duration::from_millis(left)).await;
                    Next::Pin(None)
                }
                None => smol::future::pending().await,
            }
        };
        let next = smol::future::or(signal, work).await;
        first = false;
        let pin = match next {
            Next::Signal(Signal::Changed) => {
                outdated = true;
                continue;
            }
            Next::Signal(Signal::Unpinned(id)) => {
                let shown = current.as_ref().and_then(|pin| pin.pin_id.as_ref());
                let known = shown == Some(&id);
                removed = Some(id);
                if !known {
                    outdated = true;
                    continue;
                }
                None
            }
            Next::Pin(pin) => {
                outdated = false;
                pin.map(|pin| *pin)
                    .filter(|pin| pin.pin_id.is_none() || pin.pin_id != removed)
                    .filter(|pin| pin.ends_at.is_none_or(|end| end > crate::time::now_ms()))
            }
        };
        if pin != current || !reported {
            reported = true;
            current = pin.clone();
            if out.send(pin).await.is_err() {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    #[test]
    fn reads_the_pin_from_graphql() {
        let answer = json!({ "data": { "channel": { "pinnedChatMessages": { "edges": [{ "node": {
            "id": "pin-1",
            "endsAt": "2026-12-27T21:17:41Z",
            "pinnedBy": { "login": "mod", "displayName": "Mod" },
            "pinnedMessage": {
                "id": "msg-1",
                "content": { "text": "Привет Kappa !", "fragments": [
                    { "text": "Привет ", "content": null },
                    { "text": "Kappa", "content": { "emoteID": "25" } },
                    { "text": " !", "content": {} },
                ] },
                "sender": {
                    "id": "7", "login": "amy", "displayName": "Amy", "chatColor": null,
                    "displayBadges": [{ "setID": "moderator", "version": "1" }],
                },
            },
        } }] } } } });
        let pin = PinnedMessage::from_gql(&answer).unwrap().unwrap();
        assert_eq!(pin.pin_id.as_deref(), Some("pin-1"));
        assert_eq!(pin.by_name, "Mod");
        assert_eq!(pin.ends_at, Some(1_798_406_261_000));
        assert_eq!(pin.message.id, "msg-1");
        assert_eq!(pin.message.text, "Привет Kappa !");
        assert_eq!(pin.message.emotes, [("25".to_string(), vec![(7, 11)])]);
        assert_eq!(pin.message.badges, [("moderator".into(), "1".into())]);
        assert_eq!(pin.message.color, None);
    }

    #[test]
    fn tells_no_pin_from_an_error() {
        let edges = json!({ "data": { "channel": { "pinnedChatMessages": { "edges": [] } } } });
        assert_eq!(PinnedMessage::from_gql(&edges).unwrap(), None);
        let no_channel = json!({ "data": { "channel": null } });
        assert_eq!(PinnedMessage::from_gql(&no_channel).unwrap(), None);
        let error = json!({ "errors": [{ "message": "service timeout" }], "data": null });
        assert!(PinnedMessage::from_gql(&error).is_err());
    }

    #[test]
    fn reads_the_pin_from_the_official_api() {
        let answer = json!({ "data": [{
            "message_id": "msg-1",
            "sender_user_id": "7", "sender_user_login": "amy", "sender_user_name": "Amy",
            "pinned_by_user_login": "mod", "pinned_by_user_name": "Mod",
            "message": { "text": "hi Kappa", "fragments": [
                { "type": "text", "text": "hi ", "emote": null },
                { "type": "emote", "text": "Kappa", "emote": { "id": "25" } },
            ] },
            "ends_at": null,
        }] });
        let pin = PinnedMessage::from_helix(&answer).unwrap().unwrap();
        assert_eq!((pin.pin_id, pin.ends_at), (None, None));
        assert_eq!(pin.message.login, "amy");
        assert_eq!(pin.message.emotes, [("25".to_string(), vec![(3, 7)])]);
        let nothing = json!({ "data": [] });
        assert_eq!(PinnedMessage::from_helix(&nothing).unwrap(), None);
    }

    fn pin(id: &str, ends_at: Option<u64>) -> PinnedMessage {
        PinnedMessage {
            pin_id: Some(id.into()),
            message: Default::default(),
            by_login: String::new(),
            by_name: String::new(),
            ends_at,
        }
    }

    /// Runs [`report`] with a server that has `answer` pinned, while `check`
    /// runs.
    fn reporting<Fut: Future<Output = ()>>(
        answer: &RefCell<Option<PinnedMessage>>,
        check: impl FnOnce(Sender<Signal>, Receiver<Option<PinnedMessage>>) -> Fut,
    ) {
        let (signal, signals) = async_channel::unbounded();
        let (out, reported) = async_channel::unbounded();
        // As after subscribing.
        signal.try_send(Signal::Changed).unwrap();
        let load = || async { answer.borrow().clone() };
        let run = async {
            report(&signals, load, &out).await;
            panic!("ended");
        };
        let limit = async {
            smol::Timer::after(Duration::from_secs(10)).await;
            panic!("hangs");
        };
        smol::block_on(smol::future::or(
            check(signal, reported),
            smol::future::or(run, limit),
        ));
    }

    #[test]
    fn reports_changes_of_the_pin() {
        let answer = RefCell::new(Some(pin("a", None)));
        reporting(&answer, async |signal, reported| {
            assert_eq!(reported.recv().await.unwrap(), Some(pin("a", None)));
            // The same one again, as after a reconnect, is no change.
            signal.try_send(Signal::Changed).unwrap();
            smol::Timer::after(Duration::from_millis(50)).await;
            assert!(reported.is_empty());
            // Another one replaces it: the end of the old one is no end of it.
            answer.replace(Some(pin("b", None)));
            signal.try_send(Signal::Changed).unwrap();
            signal.try_send(Signal::Unpinned("a".into())).unwrap();
            let mut last = reported.recv().await.unwrap();
            while last != Some(pin("b", None)) {
                last = reported.recv().await.unwrap();
            }
            // The answer still has it when it is removed.
            signal.try_send(Signal::Unpinned("b".into())).unwrap();
            assert_eq!(reported.recv().await.unwrap(), None);
            signal.try_send(Signal::Changed).unwrap();
            smol::Timer::after(Duration::from_millis(50)).await;
            assert!(reported.is_empty());
        });
    }

    #[test]
    fn a_pin_ends_when_its_time_is_over() {
        let end = crate::time::now_ms() + 200;
        let answer = RefCell::new(Some(pin("a", Some(end))));
        reporting(&answer, async |signal, reported| {
            assert!(reported.recv().await.unwrap().is_some());
            assert_eq!(reported.recv().await.unwrap(), None);
            assert!(crate::time::now_ms() >= end);
            // An answer that still has it does not bring it back.
            signal.try_send(Signal::Changed).unwrap();
            smol::Timer::after(Duration::from_millis(50)).await;
            assert!(reported.is_empty());
        });
    }

    #[test]
    fn a_new_signal_does_not_wait_for_an_answer() {
        let (signal, signals) = async_channel::unbounded();
        let (out, reported) = async_channel::unbounded();
        signal.try_send(Signal::Changed).unwrap();
        let loads = Cell::new(0);
        let load = || async {
            loads.set(loads.get() + 1);
            if loads.get() == 1 {
                signal.try_send(Signal::Changed).unwrap();
                smol::future::pending::<()>().await;
            }
            Some(pin("a", None))
        };
        smol::block_on(smol::future::or(report(&signals, load, &out), async {
            assert!(reported.recv().await.unwrap().is_some());
        }));
        assert_eq!(loads.get(), 2);
    }

    #[test]
    fn tells_what_happened_to_the_pin() {
        let read = |event: Value| Signal::read(&hermes::Message::Event(event));
        let unpinned = json!({ "type": "unpin-message", "data": { "id": "p" } });
        assert_eq!(read(unpinned), Some(Signal::Unpinned("p".into())));
        for kind in ["pin-message", "update-message"] {
            assert_eq!(read(json!({ "type": kind })), Some(Signal::Changed));
        }
        assert_eq!(read(json!({ "type": "other" })), None);
        let subscribed = Signal::read(&hermes::Message::Subscribed);
        assert_eq!(subscribed, Some(Signal::Changed));
    }

    #[test]
    #[ignore = "needs the network"]
    fn the_services_of_the_website_still_answer() {
        smol::block_on(async {
            let http: Arc<dyn HttpClient> = Arc::new(crate::net::http::ReqwestClient);
            // Twitch's own channel.
            fetch_public(&http, "12826").await.unwrap();
            let watch = watch("12826");
            let answer = smol::future::or(async { watch.signals.recv().await.ok() }, async {
                smol::Timer::after(Duration::from_secs(20)).await;
                None
            });
            assert_eq!(answer.await, Some(Signal::Changed));
        });
    }
}
