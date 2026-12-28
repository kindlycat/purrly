//! Noticing that connections are worth checking and retrying: the computer woke
//! up, or the network came back or changed.

use std::net::{IpAddr, UdpSocket};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use async_channel::{Receiver, Sender};

/// How often the network is checked. It costs a few system calls.
const CHECK_INTERVAL: Duration = Duration::from_secs(2);

/// Connections are not worth checking after the app stood still for this long:
/// they are most likely dead.
const LONG_PAUSE: Duration = Duration::from_secs(30);

static LISTENERS: Mutex<Vec<Sender<Change>>> = Mutex::new(Vec::new());
static PAUSES: Mutex<Pauses> = Mutex::new(Pauses::new());

/// What connections are told.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    /// They may be dead: worth a check.
    Check,
    /// They are to be opened anew without a check.
    Renew,
}

/// Notices when the app stood still, as phones have it do in the background.
struct Pauses {
    /// By the clock: other time may stand still too.
    last: Option<SystemTime>,
    longest: Duration,
}

impl Pauses {
    const fn new() -> Self {
        Self {
            last: None,
            longest: Duration::ZERO,
        }
    }

    /// To be called often while the app runs.
    fn running(&mut self, now: SystemTime) {
        let pause = self.last.and_then(|last| now.duration_since(last).ok());
        self.longest = self.longest.max(pause.unwrap_or_default());
        self.last = Some(now);
    }

    /// The longest pause since this was last asked.
    fn take_longest(&mut self, now: SystemTime) -> Duration {
        self.running(now);
        std::mem::take(&mut self.longest)
    }
}

/// Receives a value after each change; several at once count as one.
pub fn changes() -> Receiver<Change> {
    let (tx, rx) = async_channel::bounded(1);
    let mut listeners = LISTENERS.lock().unwrap_or_else(|e| e.into_inner());
    listeners.retain(|tx| !tx.is_closed());
    listeners.push(tx);
    rx
}

/// Has the connections checked.
pub fn announce() {
    tell(Change::Check);
}

/// To be called when the app is shown again. Has the connections checked, or
/// opened anew if the app stood still for long.
pub fn came_back() {
    let mut pauses = PAUSES.lock().unwrap_or_else(|e| e.into_inner());
    let pause = pauses.take_longest(SystemTime::now());
    drop(pauses);
    tell(if pause >= LONG_PAUSE {
        Change::Renew
    } else {
        Change::Check
    });
}

fn tell(change: Change) {
    let mut listeners = LISTENERS.lock().unwrap_or_else(|e| e.into_inner());
    listeners.retain(|tx| !tx.is_closed());
    for tx in listeners.iter() {
        match change {
            // Full: a change is already waiting to be seen.
            Change::Check => drop(tx.try_send(change)),
            // More than a check that is waiting.
            Change::Renew => drop(tx.force_send(change)),
        }
    }
}

/// Starts announcing network changes.
pub fn watch() {
    smol::spawn(async {
        let mut last = local_address();
        loop {
            PAUSES
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .running(SystemTime::now());
            smol::Timer::after(CHECK_INTERVAL).await;
            let now = local_address();
            if now.is_some() && now != last {
                announce();
            }
            last = now;
        }
    })
    .detach();
}

/// Waits for `duration`, or less if there is a change. Returns whether there
/// was one.
pub async fn sleep(duration: Duration, changes: &Receiver<Change>) -> bool {
    smol::future::or(async { changes.recv().await.is_ok() }, async {
        smol::Timer::after(duration).await;
        false
    })
    .await
}

/// The address this computer reaches the internet from; `None` when offline.
/// "Connecting" a UDP socket only looks up the route: nothing is sent. The
/// targets are reserved for documentation.
fn local_address() -> Option<IpAddr> {
    let route = |from: &str, to: &str| {
        let socket = UdpSocket::bind((from, 0)).ok()?;
        socket.connect((to, 9)).ok()?;
        Some(socket.local_addr().ok()?.ip())
    };
    route("0.0.0.0", "192.0.2.1").or_else(|| route("::", "2001:db8::1"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_ends_the_wait() {
        smol::block_on(async {
            let changes = changes();
            // Both before the wait: remembered, as one.
            announce();
            announce();
            assert!(sleep(Duration::from_secs(60), &changes).await);
            assert!(changes.is_empty());
        });
    }

    #[test]
    fn a_pause_is_noticed_whoever_runs_first_after_it() {
        let at = |secs| SystemTime::UNIX_EPOCH + Duration::from_secs(secs);
        for watch_runs_first in [true, false] {
            let mut pauses = Pauses::new();
            pauses.running(at(100));
            pauses.running(at(102));
            if watch_runs_first {
                pauses.running(at(162));
            }
            assert_eq!(pauses.take_longest(at(162)), Duration::from_secs(60));
            // Only once.
            assert_eq!(pauses.take_longest(at(163)), Duration::from_secs(1));
            // The clock was set back.
            assert_eq!(pauses.take_longest(at(50)), Duration::ZERO);
        }
    }
}
