//! The prediction running in a channel, on which viewers bet channel points.
//!
//! The official API tells it only to the broadcaster. For everyone it comes from
//! what twitch.tv itself uses: GraphQL has the current one, and every message of
//! the "Hermes" WebSocket has all of the one that changed. If they stop working,
//! none is shown. Betting needs a sign-in to twitch.tv, so it is not possible.

use std::sync::Arc;

use anyhow::Result;
use async_channel::Receiver;
use http_client::HttpClient;
use serde_json::{Value, json};

use super::gql::{self, text_of, unix_ms};
use super::rounds::{self, Round};
use crate::time::now_ms;

const TOPIC: &str = "predictions-channel-v1";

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
            Self::read(&channel["resolvedPredictionEvents"]["edges"][0]["node"]).filter(|last| {
                last.ended_at
                    .is_some_and(|end| end + Self::RESULT_TIME > now)
            })
        };
        Ok(running.or_else(last))
    }

    /// Until when there is something to see, if that is known.
    pub fn shown_until(&self) -> Option<u64> {
        (self.status == Status::Active).then_some(self.closes_at)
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
}

impl Round for Prediction {
    type Status = Status;

    const RESULT_TIME: u64 = 2 * 60 * 1000;

    fn id(&self) -> &str {
        &self.id
    }

    fn started_at(&self) -> u64 {
        self.created_at
    }

    fn ended_at(&self) -> Option<u64> {
        self.ended_at
    }

    fn status(&self) -> Status {
        self.status
    }

    fn is_over(&self) -> bool {
        self.status.is_over()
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
    rounds::follow(topic(&channel_id), read_event, move || {
        let (http, channel_id) = (http.clone(), channel_id.clone());
        async move { fetch(&http, &channel_id).await }
    })
}

fn topic(channel_id: &str) -> String {
    format!("{TOPIC}.{channel_id}")
}

/// Reads an `event-created` or `event-updated` of Hermes.
fn read_event(event: &Value) -> Option<Prediction> {
    Prediction::read(&event["data"]["event"])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::twitch::hermes;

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
        let read = read_event(&event).unwrap();
        assert_eq!((read.id.as_str(), read.title.as_str()), ("p", "Win?"));
        assert_eq!(read.status, Status::Resolved);
        assert_eq!(read.closes_at, CREATED + 120_000);
        assert_eq!(read.winner.as_deref(), Some("b"));
        let second = &read.outcomes[1];
        assert!(second.pink && !read.outcomes[0].pink);
        assert_eq!((second.points, second.users), (100, 1));

        let unknown = from_hermes("NEW_STATUS", Value::Null);
        assert_eq!(read_event(&unknown), None);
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
        assert_eq!(read(&none, CREATED + Prediction::RESULT_TIME), None);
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

    #[test]
    #[ignore = "needs the network"]
    fn the_services_of_the_website_still_answer() {
        smol::block_on(async {
            let http: Arc<dyn HttpClient> = Arc::new(crate::net::http::ReqwestClient);
            // Twitch's own channel.
            let answer = gql::ask(&http, QUERY, json!({ "id": "12826" }));
            let answer = answer.await.unwrap();
            assert!(answer["errors"].is_null(), "{}", answer["errors"]);
            hermes::assert_subscribes(topic("12826")).await;
        });
    }
}
