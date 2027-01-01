//! The wall clock, as unix time.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn since_epoch() -> Duration {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
}

pub fn now_secs() -> u64 {
    since_epoch().as_secs()
}

pub fn now_ms() -> u64 {
    since_epoch().as_millis() as u64
}

/// A time such as `2027-01-01T12:00:00.5Z`, in unix milliseconds.
pub fn parse_ms(rfc3339: &str) -> Option<u64> {
    let time = rfc3339.parse::<jiff::Timestamp>().ok()?;
    u64::try_from(time.as_millisecond()).ok()
}
