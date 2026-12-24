//! Repeating requests that are otherwise made only once, so that what they
//! load is not missing for good after a start without a network.

use std::future::Future;
use std::time::Duration;

use gpui_kit::http_client::http::StatusCode;

const MAX_DELAY_SECS: u64 = 60;

/// A response with an error status.
#[derive(Debug)]
pub struct StatusError {
    pub status: StatusCode,
    pub body: String,
}

impl std::fmt::Display for StatusError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "HTTP {}: {}", self.status, self.body)
    }
}

impl std::error::Error for StatusError {}

/// The answer is that there is no such thing, e.g. no emotes for a channel.
#[derive(Debug)]
pub struct NotThere(pub String);

impl std::fmt::Display for NotThere {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NotThere {}

/// `result`, with nothing in place of the answer that there is no such thing.
pub fn missing_is_empty<T: Default>(result: anyhow::Result<T>) -> anyhow::Result<T> {
    match result {
        Err(e)
            if e.is::<NotThere>()
                || e.downcast_ref::<StatusError>()
                    .is_some_and(|e| e.status == StatusCode::NOT_FOUND) =>
        {
            Ok(T::default())
        }
        result => result,
    }
}

/// `result`, with nothing in place of an error that would only repeat.
pub fn or_nothing<T: Default>(result: anyhow::Result<T>) -> anyhow::Result<T> {
    match result {
        Err(e) if !e.may_pass() => Ok(T::default()),
        result => result,
    }
}

pub trait Retryable {
    /// Whether the same request may succeed later.
    fn may_pass(&self) -> bool;
}

impl Retryable for anyhow::Error {
    /// Everything but a request the server refused: a network error, a server
    /// error or a rate limit.
    fn may_pass(&self) -> bool {
        if self.is::<NotThere>() {
            return false;
        }
        self.downcast_ref::<StatusError>().is_none_or(|e| {
            !e.status.is_client_error()
                || matches!(
                    e.status,
                    StatusCode::REQUEST_TIMEOUT | StatusCode::TOO_MANY_REQUESTS
                )
        })
    }
}

/// Runs `attempt` until it succeeds, waiting longer after each failure (up to
/// a minute, or until the network comes back). `None` when it failed for good,
/// or when `wanted` says after a wait that the result is no longer needed.
pub async fn retry<T, E, Fut>(
    attempt: impl FnMut() -> Fut,
    wanted: impl FnMut() -> bool,
) -> Option<T>
where
    E: Retryable,
    Fut: Future<Output = Result<T, E>>,
{
    retry_after(attempt, wanted, delay).await
}

/// The wait after `failures` failures in a row: 1s, 2s, 4s, ... 60s.
fn delay(failures: u32) -> Duration {
    Duration::from_secs((1 << (failures - 1).min(6)).min(MAX_DELAY_SECS))
}

/// [`retry`] with explicit waits (used by tests).
async fn retry_after<T, E, Fut>(
    mut attempt: impl FnMut() -> Fut,
    mut wanted: impl FnMut() -> bool,
    delay: impl Fn(u32) -> Duration,
) -> Option<T>
where
    E: Retryable,
    Fut: Future<Output = Result<T, E>>,
{
    let mut failures = 0;
    let changes = super::online::changes();
    loop {
        match attempt().await {
            Ok(value) => return Some(value),
            Err(err) if !err.may_pass() => return None,
            Err(_) => {}
        }
        failures += 1;
        if super::online::sleep(delay(failures), &changes).await {
            failures = 0;
        }
        if !wanted() {
            return None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(code: u16) -> anyhow::Error {
        StatusError {
            status: StatusCode::from_u16(code).unwrap(),
            body: String::new(),
        }
        .into()
    }

    /// Runs attempts failing with `errors` in turn, then succeeding. Returns
    /// the result and the number of attempts.
    fn run(errors: Vec<anyhow::Error>, wanted: bool) -> (Option<()>, usize) {
        let mut errors = errors.into_iter();
        let mut attempts = 0;
        let result = smol::block_on(retry_after(
            || {
                attempts += 1;
                std::future::ready(errors.next().map_or(Ok(()), Err))
            },
            || wanted,
            |_| Duration::ZERO,
        ));
        (result, attempts)
    }

    #[test]
    fn retries_until_success_refusal_or_unwanted() {
        let offline = || anyhow::anyhow!("no route to host");
        assert_eq!(run(vec![], true), (Some(()), 1));
        assert_eq!(
            run(vec![offline(), status(503), status(429)], true),
            (Some(()), 4)
        );
        assert_eq!(run(vec![offline(), status(401)], true), (None, 2));
        assert_eq!(run(vec![offline()], false), (None, 1));
        let not_there = anyhow::Error::from(NotThere("no emotes".into()));
        assert_eq!(run(vec![not_there], true), (None, 1));
    }

    #[test]
    fn only_a_lasting_error_counts_as_nothing() {
        assert_eq!(or_nothing(Ok(3)).unwrap(), 3);
        assert_eq!(or_nothing::<u8>(Err(status(401))).unwrap(), 0);
        assert!(or_nothing::<u8>(Err(status(503))).is_err());
    }

    #[test]
    fn only_what_is_not_there_counts_as_empty() {
        let missing = || NotThere("no emotes".into()).into();
        assert_eq!(missing_is_empty::<u8>(Err(status(404))).unwrap(), 0);
        assert_eq!(missing_is_empty::<u8>(Err(missing())).unwrap(), 0);
        for code in [401, 403, 429, 503] {
            assert!(missing_is_empty::<u8>(Err(status(code))).is_err());
        }
    }

    #[test]
    fn waits_grow_to_a_minute() {
        let secs: Vec<u64> = (1..=8).map(|n| delay(n).as_secs()).collect();
        assert_eq!(secs, [1, 2, 4, 8, 16, 32, 60, 60]);
        assert_eq!(delay(u32::MAX).as_secs(), 60);
    }
}
