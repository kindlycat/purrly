//! What a streamer starts and viewers take part in until it ends with a result:
//! a prediction or a poll. Follows the current one of a channel.

use std::time::Duration;

use anyhow::Result;
use async_channel::{Receiver, Sender};
use serde_json::Value;

use super::hermes::{self, SUBSCRIBE_TIMEOUT};
use crate::net::retry::retry;
use crate::time::now_ms;

pub(super) trait Round: Clone + PartialEq + Send + 'static {
    /// In the order in which a round goes through them.
    type Status: Ord;

    /// How long the result is shown, in milliseconds.
    const RESULT_TIME: u64;

    fn id(&self) -> &str;
    /// In unix milliseconds, like the end.
    fn started_at(&self) -> u64;
    fn ended_at(&self) -> Option<u64>;
    fn status(&self) -> Self::Status;
    fn is_over(&self) -> bool;

    /// Whether this one, which came later, is shown instead of `shown`: not if it
    /// is older.
    fn replaces(&self, shown: &Self) -> bool {
        if self.id() == shown.id() {
            self.status() >= shown.status()
        } else {
            self.started_at() >= shown.started_at()
        }
    }
}

/// Reports the current round if there is one, then every change, until the
/// receiver is dropped. The result is taken away after a while. `fetch` loads
/// the current one, and `read` reads it from an event of `topic`.
pub(super) fn follow<T: Round, Fut: Future<Output = Result<Option<T>>> + Send>(
    topic: String,
    read: fn(&Value) -> Option<T>,
    fetch: impl Fn() -> Fut + Send + Sync + 'static,
) -> Receiver<Option<T>> {
    let (tx, rx) = async_channel::unbounded();
    let watch = hermes::watch(topic, move |message| match message {
        hermes::Message::Subscribed => Some(Signal::Outdated),
        hermes::Message::Event(event) => read(event).map(|new| Signal::Changed(Box::new(new))),
    });
    smol::spawn(async move {
        let load = || retry(&fetch, || !tx.is_closed());
        let report = report(&watch.signals, load, &tx, T::RESULT_TIME);
        smol::future::or(report, tx.closed()).await;
    })
    .detach();
    rx
}

enum Signal<T> {
    /// What was loaded before may be outdated.
    Outdated,
    Changed(Box<T>),
}

/// Reports the round to `out`: loads it at the start and when `signals` say
/// that something may have been missed, and takes a result away after
/// `result_time`. `load` gives `None` if it failed for good.
async fn report<T: Round, Fut: Future<Output = Option<Option<T>>>>(
    signals: &Receiver<Signal<T>>,
    load: impl Fn() -> Fut,
    out: &Sender<Option<T>>,
    result_time: u64,
) {
    enum Next<T> {
        Signal(Signal<T>),
        Loaded(Option<Option<T>>),
        /// The result was shown long enough.
        Over,
    }
    let mut current: Option<T> = None;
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
                let ended_at = new.as_ref().and_then(|new| new.ended_at());
                (new, ended_at.unwrap_or(u64::MAX).min(now_ms()))
            }
            Next::Over => {
                until = None;
                gone = current.take().map(|over| over.id().to_string());
                if out.send(None).await.is_err() {
                    return;
                }
                continue;
            }
        };
        let was_over = current.as_ref().is_some_and(|shown| shown.is_over());
        match (&new, &current) {
            // A result stays for its time, also when it is not told any more.
            (None, _) if was_over => continue,
            (Some(new), _) if gone.as_deref() == Some(new.id()) => continue,
            (Some(new), Some(shown)) if !new.replaces(shown) => continue,
            _ => {}
        }
        // It has all there is to know, so there is nothing left to load.
        outdated = false;
        let same = new.as_ref().map(T::id) == current.as_ref().map(T::id);
        if !new.as_ref().is_some_and(|new| new.is_over()) {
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

    #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
    enum Status {
        Active,
        Locked,
        Resolved,
    }

    #[derive(Debug, Clone, PartialEq)]
    struct Example {
        id: &'static str,
        status: Status,
        started_at: u64,
    }

    impl Round for Example {
        type Status = Status;

        const RESULT_TIME: u64 = 0;

        fn id(&self) -> &str {
            self.id
        }

        fn started_at(&self) -> u64 {
            self.started_at
        }

        fn ended_at(&self) -> Option<u64> {
            None
        }

        fn status(&self) -> Status {
            self.status
        }

        fn is_over(&self) -> bool {
            self.status == Status::Resolved
        }
    }

    fn round(id: &'static str, status: Status, started_at: u64) -> Example {
        Example {
            id,
            status,
            started_at,
        }
    }

    /// Runs [`report`] with a server that answers `answer`, while `check` runs.
    fn reporting<Fut: Future<Output = ()>>(
        answer: &RefCell<Option<Option<Example>>>,
        check: impl FnOnce(Sender<Signal<Example>>, Receiver<Option<Example>>) -> Fut,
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
    fn a_round_goes_on_to_its_result_and_away() {
        let active = round("a", Status::Active, 1);
        let answer = RefCell::new(Some(Some(active.clone())));
        reporting(&answer, async |signal, reported| {
            let change = |new: &Example| {
                let new = Box::new(new.clone());
                signal.try_send(Signal::Changed(new)).unwrap();
            };
            assert_eq!(reported.recv().await.unwrap(), Some(active.clone()));
            let locked = round("a", Status::Locked, 1);
            change(&locked);
            assert_eq!(reported.recv().await.unwrap(), Some(locked));
            // A late answer does not open it again, nor does a failed one end it.
            signal.try_send(Signal::Outdated).unwrap();
            settle().await;
            answer.replace(None);
            signal.try_send(Signal::Outdated).unwrap();
            settle().await;
            assert!(reported.is_empty());

            let resolved = round("a", Status::Resolved, 1);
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

            let next = round("b", Status::Active, 2);
            change(&next);
            assert_eq!(reported.recv().await.unwrap(), Some(next));
        });
    }

    #[test]
    fn a_new_round_replaces_a_result() {
        let resolved = round("a", Status::Resolved, 1);
        let answer = RefCell::new(Some(Some(resolved.clone())));
        reporting(&answer, async |signal, reported| {
            assert_eq!(reported.recv().await.unwrap(), Some(resolved.clone()));
            let next = round("b", Status::Active, 2);
            let change = |new: &Example| Signal::Changed(Box::new(new.clone()));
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
        let active = round("a", Status::Active, 1);
        let answer = RefCell::new(Some(Some(active)));
        reporting(&answer, async |signal, reported| {
            assert!(reported.recv().await.unwrap().is_some());
            answer.replace(Some(None));
            signal.try_send(Signal::Outdated).unwrap();
            assert_eq!(reported.recv().await.unwrap(), None);
        });
    }
}
