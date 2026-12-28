//! The poll running in a channel.
//!
//! The official API tells it only to the broadcaster. For everyone it comes from
//! what twitch.tv itself uses: GraphQL has the current one, and every message of
//! the "Hermes" WebSocket has all of the one that changed. If they stop working,
//! none is shown. Voting needs a sign-in to twitch.tv, so it is not possible.

use std::sync::Arc;

use anyhow::Result;
use async_channel::Receiver;
use http_client::HttpClient;
use serde_json::{Value, json};

use super::gql::{self, text_of, unix_ms};
use super::rounds::{self, Round};
use crate::time::now_ms;

const TOPIC: &str = "polls";

/// How long a poll whose time is over waits for its result, in milliseconds. It
/// comes at once, unless the connection is lost.
const RESULT_WAIT: u64 = 10_000;

const QUERY: &str = "query($id: ID!) { user(id: $id) { viewablePoll { \
    id title status startedAt endedAt remainingDurationMilliseconds \
    choices { id title votes { total } } } } }";

/// In the order in which a poll goes through them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Status {
    /// Viewers can vote.
    Active,
    /// Its time is over, or the streamer ended it earlier.
    Ended,
    /// Viewers are not to see it any more: Twitch archives it a minute after the
    /// end, and the streamer can do it earlier.
    Removed,
}

impl Status {
    fn read(value: &Value) -> Option<Self> {
        Some(match value.as_str()? {
            "ACTIVE" => Self::Active,
            "COMPLETED" | "TERMINATED" => Self::Ended,
            "ARCHIVED" | "MODERATED" | "INVALID" => Self::Removed,
            _ => return None,
        })
    }

    pub fn is_over(self) -> bool {
        self >= Self::Ended
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Choice {
    pub title: String,
    /// With those bought with channel points: a viewer can have several.
    pub votes: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Poll {
    pub id: String,
    pub title: String,
    pub status: Status,
    /// In unix milliseconds, like the other times.
    pub started_at: u64,
    /// When voting ends, unless the streamer ends it earlier. By the clock here,
    /// from the time left that Twitch tells.
    pub closes_at: u64,
    pub ended_at: Option<u64>,
    pub choices: Vec<Choice>,
}

impl Poll {
    /// Reads one from GraphQL or from Hermes, which name the fields differently,
    /// as told at the time `now`.
    fn read(value: &Value, now: u64) -> Option<Self> {
        let either = |names: [&str; 2]| {
            let found = names.iter().map(|name| &value[*name]);
            found.into_iter().find(|v| !v.is_null())
        };
        let left = either([
            "remainingDurationMilliseconds",
            "remaining_duration_milliseconds",
        ]);
        let choices = value["choices"].as_array()?.iter().map(|choice| Choice {
            title: text_of(&choice["title"]),
            votes: choice["votes"]["total"].as_u64().unwrap_or_default(),
        });
        Some(Self {
            id: either(["id", "poll_id"])?.as_str()?.to_string(),
            title: text_of(&value["title"]),
            status: Status::read(&value["status"])?,
            started_at: unix_ms(either(["startedAt", "started_at"])?)?,
            closes_at: now + left.and_then(Value::as_u64).unwrap_or_default(),
            ended_at: either(["endedAt", "ended_at"]).and_then(unix_ms),
            choices: choices.collect(),
        })
    }

    /// Reads the answer to [`QUERY`]. One that ended a while ago does not count.
    fn from_gql(answer: &Value, now: u64) -> Result<Option<Self>> {
        let user = &answer["data"]["user"];
        if user.is_null() && !answer["errors"].is_null() {
            anyhow::bail!("GraphQL: {}", answer["errors"]);
        }
        Ok(Self::read(&user["viewablePoll"], now).filter(|poll| {
            !poll.status.is_over()
                || poll
                    .ended_at
                    .is_some_and(|end| end + Self::RESULT_TIME > now)
        }))
    }

    /// Until when there is something to see, if that is known.
    pub fn shown_until(&self) -> Option<u64> {
        (self.status == Status::Active).then_some(self.closes_at + RESULT_WAIT)
    }

    /// Whether there is something to see at the time `now`.
    pub fn is_current(&self, now: u64) -> bool {
        self.status <= Status::Ended && self.shown_until().is_none_or(|end| end > now)
    }

    /// The most votes a choice has, if there are any: what won, or a tie.
    pub fn best(&self) -> Option<u64> {
        let votes = self.choices.iter().map(|choice| choice.votes);
        votes.max().filter(|votes| *votes > 0)
    }
}

impl Round for Poll {
    type Status = Status;

    /// Twitch archives a poll then. This is for when that is not told.
    const RESULT_TIME: u64 = 60 * 1000;

    fn id(&self) -> &str {
        &self.id
    }

    fn started_at(&self) -> u64 {
        self.started_at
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

async fn fetch(http: &Arc<dyn HttpClient>, channel_id: &str) -> Result<Option<Poll>> {
    let answer = gql::ask(http, QUERY, json!({ "id": channel_id })).await?;
    Poll::from_gql(&answer, now_ms())
}

/// Reports the poll of the channel with this id: the current one if there is one,
/// then every change, until the receiver is dropped. The result is taken away
/// after a while.
pub fn follow(http: Arc<dyn HttpClient>, channel_id: String) -> Receiver<Option<Poll>> {
    rounds::follow(topic(&channel_id), read_event, move || {
        let (http, channel_id) = (http.clone(), channel_id.clone());
        async move { fetch(&http, &channel_id).await }
    })
}

fn topic(channel_id: &str) -> String {
    format!("{TOPIC}.{channel_id}")
}

/// Reads an event of Hermes, such as `POLL_UPDATE`.
fn read_event(event: &Value) -> Option<Poll> {
    Poll::read(&event["data"]["poll"], now_ms())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::twitch::hermes;

    const STARTED: u64 = 1_798_406_261_000;

    fn from_hermes(status: &str) -> Value {
        json!({ "type": "POLL_UPDATE", "data": { "poll": {
            "poll_id": "p", "owned_by": "1", "title": "Best?", "status": status,
            "started_at": "2026-12-27T21:17:41Z", "ended_at": null,
            "duration_seconds": 180, "remaining_duration_milliseconds": 60_000,
            "choices": [
                { "choice_id": "a", "title": "Cats", "total_voters": 2,
                  "votes": { "total": 41, "channel_points": 34, "base": 7 } },
                { "choice_id": "b", "title": "Dogs", "total_voters": 3,
                  "votes": { "total": 30, "channel_points": 0, "base": 30 } },
            ],
        } } })
    }

    #[test]
    fn reads_a_message_of_hermes() {
        let before = now_ms();
        let poll = read_event(&from_hermes("ACTIVE")).unwrap();
        assert_eq!((poll.id.as_str(), poll.title.as_str()), ("p", "Best?"));
        assert_eq!((poll.status, poll.started_at), (Status::Active, STARTED));
        assert!((before + 60_000..=now_ms() + 60_000).contains(&poll.closes_at));
        assert_eq!(
            (poll.choices[1].title.as_str(), poll.choices[1].votes),
            ("Dogs", 30)
        );
        assert_eq!(poll.best(), Some(41));

        for status in ["COMPLETED", "TERMINATED"] {
            let ended = read_event(&from_hermes(status)).unwrap();
            assert_eq!(ended.status, Status::Ended);
        }
        assert_eq!(read_event(&from_hermes("NEW_STATUS")), None);
    }

    #[test]
    fn reads_the_current_one_from_graphql() {
        let answer = |status: &str, ended_at: Value| {
            json!({ "data": { "user": { "viewablePoll": {
                "id": "p", "title": "Best?", "status": status,
                "startedAt": "2026-12-27T21:16:41Z", "endedAt": ended_at,
                "remainingDurationMilliseconds": 5000,
                "choices": [{ "id": "a", "title": "Cats", "votes": { "total": 0 } }],
            } } } })
        };
        let read = |answer: &Value, now| Poll::from_gql(answer, now).unwrap();
        let active = read(&answer("ACTIVE", Value::Null), STARTED).unwrap();
        assert_eq!(active.closes_at, STARTED + 5000);
        assert_eq!(active.best(), None);
        let ended = answer("COMPLETED", json!("2026-12-27T21:17:41Z"));
        assert_eq!(read(&ended, STARTED + 1000).unwrap().status, Status::Ended);
        assert_eq!(read(&ended, STARTED + Poll::RESULT_TIME), None);

        let none = json!({ "data": { "user": { "viewablePoll": null } } });
        assert_eq!(read(&none, STARTED), None);
        let error = json!({ "errors": [{ "message": "service timeout" }], "data": null });
        assert!(Poll::from_gql(&error, STARTED).is_err());
    }

    #[test]
    fn archiving_takes_the_result_away() {
        let poll = |status| read_event(&from_hermes(status)).unwrap();
        let archived = poll("ARCHIVED");
        assert!(archived.replaces(&poll("COMPLETED")));
        assert!(!archived.is_current(now_ms()));
        assert!(!poll("COMPLETED").replaces(&archived));
    }

    #[test]
    fn is_current_until_it_is_removed() {
        let current = |status, now| {
            let poll = Poll {
                id: "p".into(),
                title: String::new(),
                status,
                started_at: 0,
                closes_at: 10,
                ended_at: None,
                choices: Vec::new(),
            };
            poll.is_current(now)
        };
        assert!(current(Status::Active, 9));
        // The result is about to come.
        assert!(current(Status::Active, 11));
        assert!(!current(Status::Active, 10 + RESULT_WAIT));
        assert!(current(Status::Ended, 10 + RESULT_WAIT));
        assert!(!current(Status::Removed, 9));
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
