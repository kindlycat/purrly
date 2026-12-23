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
