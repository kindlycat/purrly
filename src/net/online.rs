//! Noticing that connections are worth checking and retrying: the computer woke
//! up, or the network came back or changed.

use std::net::{IpAddr, UdpSocket};
use std::sync::Mutex;
use std::time::Duration;

use async_channel::{Receiver, Sender};

/// How often the network is checked. It costs a few system calls.
const CHECK_INTERVAL: Duration = Duration::from_secs(2);

static LISTENERS: Mutex<Vec<Sender<()>>> = Mutex::new(Vec::new());

/// Receives a value after each change; several at once count as one.
pub fn changes() -> Receiver<()> {
    let (tx, rx) = async_channel::bounded(1);
    let mut listeners = LISTENERS.lock().unwrap_or_else(|e| e.into_inner());
    listeners.retain(|tx| !tx.is_closed());
    listeners.push(tx);
    rx
}

/// Tells the connections about a change.
pub fn announce() {
    let mut listeners = LISTENERS.lock().unwrap_or_else(|e| e.into_inner());
    listeners.retain(|tx| !tx.is_closed());
    for tx in listeners.iter() {
        // Full: a change is already waiting to be seen.
        let _ = tx.try_send(());
    }
}

/// Starts announcing network changes.
pub fn watch() {
    smol::spawn(async {
        let mut last = local_address();
        loop {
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
pub async fn sleep(duration: Duration, changes: &Receiver<()>) -> bool {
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
}
