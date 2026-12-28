//! The prediction running in a channel, on which viewers bet channel points.
//!
//! The official API tells it only to the broadcaster. For everyone it comes from
//! what twitch.tv itself uses: GraphQL has the current one, and every message of
//! the "Hermes" WebSocket has all of the one that changed. If they stop working,
//! none is shown. Betting needs a sign-in to twitch.tv, so it is not possible.

use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use async_channel::{Receiver, Sender};
use http_client::HttpClient;
use serde_json::{Value, json};

use super::gql::{self, text_of, unix_ms};
use super::hermes::{self, SUBSCRIBE_TIMEOUT, Watch};
use crate::net::retry::retry;
use crate::time::now_ms;

const TOPIC: &str = "predictions-channel-v1";

/// How long the result is shown, in milliseconds.
const RESULT_TIME: u64 = 2 * 60 * 1000;

const QUERY: &str = "query($id: ID!) { channel(id: $id) { \
    activePredictionEvents { ...Prediction } \
    lockedPredictionEvents { ...Prediction } \
    resolvedPredictionEvents(first: 1) { edges { node { ...Prediction } } } } } \
    fragment Prediction on PredictionEvent { id title status createdAt endedAt \
    predictionWindowSeconds winningOutcome { id } \
    outcomes { id title color totalPoints totalUsers } }";

/// In the order in which a prediction goes through them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Status {
    /// Viewers can bet.
    Active,
    /// Waits for the result.
    Locked,
    Resolved,
    /// Everyone got their points back.
    Canceled,
}

impl Status {
    fn read(value: &Value) -> Option<Self> {
        Some(match value.as_str()? {
            "ACTIVE" => Self::Active,
            "LOCKED" | "RESOLVE_PENDING" | "CANCEL_PENDING" => Self::Locked,
            "RESOLVED" => Self::Resolved,
            "CANCELED" => Self::Canceled,
            _ => return None,
        })
    }

    pub fn is_over(self) -> bool {
        self >= Self::Resolved
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    pub id: String,
    pub title: String,
    /// Twitch shows it in pink, not in blue: the second one of two.
    pub pink: bool,
    pub points: u64,
    pub users: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Prediction {
    pub id: String,
    pub title: String,
    pub status: Status,
    /// In unix milliseconds, like the other times.
    pub created_at: u64,
    /// When betting ends, unless the streamer ends it earlier.
    pub closes_at: u64,
    pub ended_at: Option<u64>,
    pub outcomes: Vec<Outcome>,
    /// The id of the outcome that won.
    pub winner: Option<String>,
}

impl Prediction {
    /// Reads one from GraphQL or from Hermes, which name the fields differently.
    fn read(value: &Value) -> Option<Self> {
        let either = |value: &'_ Value, names: [&str; 2]| {
            let found = names.iter().map(|name| &value[*name]);
            found.into_iter().find(|v| !v.is_null()).cloned()
        };
        let created_at = unix_ms(&either(value, ["createdAt", "created_at"])?)?;
        let window = either(
            value,
            ["predictionWindowSeconds", "prediction_window_seconds"],
        );
        let window = window.and_then(|secs| secs.as_u64()).unwrap_or_default();
        let count = |outcome: &Value, names| {
            let count = either(outcome, names).and_then(|count| count.as_u64());
            count.unwrap_or_default()
        };
        let outcomes = value["outcomes"].as_array()?.iter().map(|outcome| Outcome {
            id: text_of(&outcome["id"]),
            title: text_of(&outcome["title"]),
            pink: outcome["color"] == "PINK",
            points: count(outcome, ["totalPoints", "total_points"]),
            users: count(outcome, ["totalUsers", "total_users"]),
        });
        let winner = value["winningOutcome"]["id"].as_str();
        Some(Self {
            id: value["id"].as_str()?.to_string(),
            title: text_of(&value["title"]),
            status: Status::read(&value["status"])?,
            created_at,
            closes_at: created_at + window * 1000,
            ended_at: either(value, ["endedAt", "ended_at"]).and_then(|time| unix_ms(&time)),
            outcomes: outcomes.collect(),
            winner: winner
                .or_else(|| value["winning_outcome_id"].as_str())
                .map(String::from),
        })
    }

    /// Reads the answer to [`QUERY`]: the one that runs, or else the last one if
    /// it has only just ended.
    fn from_gql(answer: &Value, now: u64) -> Result<Option<Self>> {
        let channel = &answer["data"]["channel"];
        if channel.is_null() && !answer["errors"].is_null() {
            anyhow::bail!("GraphQL: {}", answer["errors"]);
        }
        let running = ["activePredictionEvents", "lockedPredictionEvents"]
            .iter()
            .find_map(|list| Self::read(&channel[*list][0]));
        let last = || {
            Self::read(&channel["resolvedPredictionEvents"]["edges"][0]["node"])
                .filter(|last| last.ended_at.is_some_and(|end| end + RESULT_TIME > now))
        };
        Ok(running.or_else(last))
    }

    /// Whether there is something to see at the time `now`: viewers can still bet,
    /// or there is a result. Not while waiting for it, nor after a cancellation.
    pub fn is_current(&self, now: u64) -> bool {
        match self.status {
            Status::Active => self.closes_at > now,
            Status::Resolved => true,
            Status::Locked | Status::Canceled => false,
        }
    }

    /// Whether this one, which came later, is not older than `shown`.
    fn follows(&self, shown: &Self) -> bool {
        if self.id == shown.id {
            self.status >= shown.status
        } else {
            self.created_at >= shown.created_at
        }
    }
}

async fn fetch(http: &Arc<dyn HttpClient>, channel_id: &str) -> Result<Option<Prediction>> {
    let answer = gql::ask(http, QUERY, json!({ "id": channel_id })).await?;
    Prediction::from_gql(&answer, now_ms())
}

/// Reports the prediction of the channel with this id: the current one if there
/// is one, then every change, until the receiver is dropped. The result is taken
/// away after a while.
pub fn follow(http: Arc<dyn HttpClient>, channel_id: String) -> Receiver<Option<Prediction>> {
    let (tx, rx) = async_channel::unbounded();
    let watch = watch(&channel_id);
    smol::spawn(async move {
        let load = || retry(|| fetch(&http, &channel_id), || !tx.is_closed());
        let report = report(&watch.signals, load, &tx, RESULT_TIME);
        smol::future::or(report, tx.closed()).await;
    })
    .detach();
    rx
}

#[derive(Debug, Clone, PartialEq)]
enum Signal {
    /// What was loaded before may be outdated.
    Outdated,
    Changed(Box<Prediction>),
}

impl Signal {
    fn read(message: &hermes::Message) -> Option<Self> {
        match message {
            hermes::Message::Subscribed => Some(Self::Outdated),
            // `event-created` or `event-updated`.
            hermes::Message::Event(event) => Prediction::read(&event["data"]["event"])
                .map(|prediction| Self::Changed(Box::new(prediction))),
        }
    }
}

fn watch(channel_id: &str) -> Watch<Signal> {
    hermes::watch(format!("{TOPIC}.{channel_id}"), Signal::read)
}

/// Reports the prediction to `out`: loads it at the start and when `signals` say
/// that something may have been missed, and takes a result away after
/// `result_time`. `load` gives `None` if it failed for good.
async fn report<Fut: Future<Output = Option<Option<Prediction>>>>(
    signals: &Receiver<Signal>,
    load: impl Fn() -> Fut,
    out: &Sender<Option<Prediction>>,
    result_time: u64,
) {
    enum Next {
        Signal(Signal),
        Loaded(Option<Option<Prediction>>),
        /// The result was shown long enough.
        Over,
    }
    let mut current: Option<Prediction> = None;
    // When the result that is shown is taken away.
    let mut until = None;
    // The one whose result was taken away: it must not come back.
    let mut gone: Option<String> = None;
    let mut outdated = true;
    let mut first = true;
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
                return Next::Loaded(load().await);
            }
            let Some(until) = until else {
                return smol::future::pending().await;
            };
            let left = u64::saturating_sub(until, now_ms());
            smol::Timer::after(Duration::from_millis(left)).await;
            Next::Over
        };
        let next = smol::future::or(signal, work).await;
        first = false;
        let (new, ended_at) = match next {
            Next::Signal(Signal::Outdated) => {
                outdated = true;
                continue;
            }
            // Not by its own time: the clock here may be wrong.
            Next::Signal(Signal::Changed(new)) => (Some(*new), now_ms()),
            Next::Loaded(loaded) => {
                outdated = false;
                let Some(new) = loaded else {
                    continue;
                };
                let ended_at = new.as_ref().and_then(|new| new.ended_at);
                (new, ended_at.unwrap_or(u64::MAX).min(now_ms()))
            }
            Next::Over => {
                until = None;
                gone = current.take().map(|over| over.id);
                if out.send(None).await.is_err() {
                    return;
                }
                continue;
            }
        };
        let was_over = current.as_ref().is_some_and(|shown| shown.status.is_over());
        match (&new, &current) {
            // A result stays for its time, also when it is not told any more.
            (None, _) if was_over => continue,
            (Some(new), _) if gone.as_ref() == Some(&new.id) => continue,
            (Some(new), Some(shown)) if !new.follows(shown) => continue,
            _ => {}
        }
        // It has all there is to know, so there is nothing left to load.
        outdated = false;
        let same = new.as_ref().map(|p| &p.id) == current.as_ref().map(|p| &p.id);
        if !new.as_ref().is_some_and(|new| new.status.is_over()) {
            until = None;
        } else if !(same && was_over) {
            until = Some(ended_at + result_time);
        }
        if new != current {
            current = new.clone();
            if out.send(new).await.is_err() {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    const CREATED: u64 = 1_798_406_261_000;

    fn from_hermes(status: &str, winner: Value) -> Value {
        json!({ "type": "event-updated", "data": { "timestamp": "2026-12-27T21:18:00Z", "event": {
            "id": "p", "channel_id": "1", "created_at": "2026-12-27T21:17:41Z",
            "ended_at": null, "locked_at": null, "prediction_window_seconds": 120,
            "status": status, "title": "Win?", "winning_outcome_id": winner,
            "outcomes": [
                { "id": "a", "color": "BLUE", "title": "Yes", "total_points": 300,
                  "total_users": 2, "top_predictors": [] },
                { "id": "b", "color": "PINK", "title": "No", "total_points": 100,
                  "total_users": 1, "top_predictors": [] },
            ],
        } } })
    }

    #[test]
    fn reads_a_message_of_hermes() {
        let event = from_hermes("RESOLVED", json!("b"));
        let Some(Signal::Changed(read)) = Signal::read(&hermes::Message::Event(event)) else {
            panic!("not read");
        };
        assert_eq!((read.id.as_str(), read.title.as_str()), ("p", "Win?"));
        assert_eq!(read.status, Status::Resolved);
        assert_eq!(read.closes_at, CREATED + 120_000);
        assert_eq!(read.winner.as_deref(), Some("b"));
        let second = &read.outcomes[1];
        assert!(second.pink && !read.outcomes[0].pink);
        assert_eq!((second.points, second.users), (100, 1));

        let unknown = from_hermes("NEW_STATUS", Value::Null);
        assert_eq!(Signal::read(&hermes::Message::Event(unknown)), None);
    }

    #[test]
    fn reads_the_current_one_from_graphql() {
        let node = |id: &str, status: &str, ended_at: Value| {
            json!({
                "id": id, "title": "Win?", "status": status,
                "createdAt": "2026-12-27T21:17:41.5Z", "endedAt": ended_at,
                "predictionWindowSeconds": 60, "winningOutcome": { "id": "a" },
                "outcomes": [{ "id": "a", "title": "Yes", "color": "BLUE",
                    "totalPoints": 5, "totalUsers": 1 }],
            })
        };
        let answer = |active: Value, locked: Value| {
            let last = node("last", "RESOLVED", json!("2026-12-27T21:17:41Z"));
            json!({ "data": { "channel": {
                "activePredictionEvents": active,
                "lockedPredictionEvents": locked,
                "resolvedPredictionEvents": { "edges": [{ "node": last }] },
            } } })
        };
        let read = |answer: &Value, now| Prediction::from_gql(answer, now).unwrap();
        let active = answer(json!([node("now", "ACTIVE", Value::Null)]), json!([]));
        let found = read(&active, CREATED).unwrap();
        assert_eq!((found.id.as_str(), found.status), ("now", Status::Active));
        assert_eq!(found.closes_at, CREATED + 60_500);
        assert_eq!(found.outcomes[0].points, 5);
        let locked = answer(json!([]), json!([node("now", "LOCKED", Value::Null)]));
        assert_eq!(read(&locked, CREATED).unwrap().status, Status::Locked);

        let none = answer(json!([]), json!([]));
        let last = read(&none, CREATED + 1000).unwrap();
        assert_eq!(last.winner.as_deref(), Some("a"));
        assert_eq!(read(&none, CREATED + RESULT_TIME), None);
        let no_channel = json!({ "data": { "channel": null } });
        assert_eq!(read(&no_channel, CREATED), None);
        let error = json!({ "errors": [{ "message": "service timeout" }], "data": null });
        assert!(Prediction::from_gql(&error, CREATED).is_err());
    }

    fn prediction(id: &str, status: Status, created_at: u64) -> Prediction {
        Prediction {
            id: id.into(),
            title: String::new(),
            status,
            created_at,
            closes_at: created_at,
            ended_at: None,
            outcomes: Vec::new(),
            winner: None,
        }
    }

    #[test]
    fn is_current_while_betting_and_with_a_result() {
        let current = |status, now| prediction("a", status, 10).is_current(now);
        assert!(current(Status::Active, 9));
        assert!(!current(Status::Active, 10));
        assert!(!current(Status::Locked, 9));
        assert!(current(Status::Resolved, 11));
        assert!(!current(Status::Canceled, 9));
    }

    /// Runs [`report`] with a server that answers `answer`, while `check` runs.
    fn reporting<Fut: Future<Output = ()>>(
        answer: &RefCell<Option<Option<Prediction>>>,
        check: impl FnOnce(Sender<Signal>, Receiver<Option<Prediction>>) -> Fut,
    ) {
        let (signal, signals) = async_channel::unbounded();
        let (out, reported) = async_channel::unbounded();
        // As after subscribing.
        signal.try_send(Signal::Outdated).unwrap();
        let load = || async { answer.borrow().clone() };
        let run = async {
            report(&signals, load, &out, 200).await;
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

    async fn settle() {
        smol::Timer::after(Duration::from_millis(50)).await;
    }

    #[test]
    fn a_prediction_goes_on_to_its_result_and_away() {
        let active = prediction("a", Status::Active, 1);
        let answer = RefCell::new(Some(Some(active.clone())));
        reporting(&answer, async |signal, reported| {
            let change = |new: &Prediction| {
                let new = Box::new(new.clone());
                signal.try_send(Signal::Changed(new)).unwrap();
            };
            assert_eq!(reported.recv().await.unwrap(), Some(active.clone()));
            let locked = prediction("a", Status::Locked, 1);
            change(&locked);
            assert_eq!(reported.recv().await.unwrap(), Some(locked));
            // A late answer does not open it again, nor does a failed one end it.
            signal.try_send(Signal::Outdated).unwrap();
            settle().await;
            answer.replace(None);
            signal.try_send(Signal::Outdated).unwrap();
            settle().await;
            assert!(reported.is_empty());

            let resolved = prediction("a", Status::Resolved, 1);
            change(&resolved);
            assert_eq!(reported.recv().await.unwrap(), Some(resolved.clone()));
            // The server does not tell it any more, but it stays for its time.
            answer.replace(Some(None));
            signal.try_send(Signal::Outdated).unwrap();
            settle().await;
            assert!(reported.is_empty());
            assert_eq!(reported.recv().await.unwrap(), None);
            // And does not come back.
            change(&resolved);
            settle().await;
            assert!(reported.is_empty());

            let next = prediction("b", Status::Active, 2);
            change(&next);
            assert_eq!(reported.recv().await.unwrap(), Some(next));
        });
    }

    #[test]
    fn a_new_prediction_replaces_a_result() {
        let resolved = prediction("a", Status::Resolved, 1);
        let answer = RefCell::new(Some(Some(resolved.clone())));
        reporting(&answer, async |signal, reported| {
            assert_eq!(reported.recv().await.unwrap(), Some(resolved.clone()));
            let next = prediction("b", Status::Active, 2);
            let change = |new: &Prediction| Signal::Changed(Box::new(new.clone()));
            signal.try_send(change(&next)).unwrap();
            assert_eq!(reported.recv().await.unwrap(), Some(next));
            // Its time does not take away the new one, and it does not return.
            signal.try_send(change(&resolved)).unwrap();
            smol::Timer::after(Duration::from_millis(300)).await;
            assert!(reported.is_empty());
        });
    }

    #[test]
    fn one_that_ended_unnoticed_is_removed() {
        let active = prediction("a", Status::Active, 1);
        let answer = RefCell::new(Some(Some(active)));
        reporting(&answer, async |signal, reported| {
            assert!(reported.recv().await.unwrap().is_some());
            answer.replace(Some(None));
            signal.try_send(Signal::Outdated).unwrap();
            assert_eq!(reported.recv().await.unwrap(), None);
        });
    }

    #[test]
    #[ignore = "needs the network"]
    fn the_services_of_the_website_still_answer() {
        smol::block_on(async {
            let http: Arc<dyn HttpClient> = Arc::new(crate::net::http::ReqwestClient);
            // Twitch's own channel.
            let answer = gql::ask(&http, QUERY, json!({ "id": "12826" }));
            let answer = answer.await.unwrap();
            assert!(answer["errors"].is_null(), "{}", answer["errors"]);
            let watch = watch("12826");
            let answer = smol::future::or(async { watch.signals.recv().await.ok() }, async {
                smol::Timer::after(Duration::from_secs(20)).await;
                None
            });
            assert_eq!(answer.await, Some(Signal::Outdated));
        });
    }
}
