//! Lets a few downloads run at once. Of those that wait, the one asked for last
//! goes first: it is most likely on the screen, while others may have been
//! scrolled past.

use std::sync::{Mutex, MutexGuard};

use tokio::sync::oneshot;

pub struct Queue {
    state: Mutex<State>,
}

struct State {
    free: usize,
    /// By URL, the one to go next at the end.
    waiting: Vec<(String, oneshot::Sender<Turn>)>,
}

/// Held while downloading. Dropping it lets the next one go.
pub struct Turn(&'static Queue);

impl Queue {
    pub const fn new(at_once: usize) -> Self {
        let state = State {
            free: at_once,
            waiting: Vec::new(),
        };
        Self {
            state: Mutex::new(state),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Waits for the turn of `url`, which goes next, or after all others if
    /// `last`. `None` when it was taken out with [`Queue::cancel`].
    pub async fn turn(&'static self, url: &str, last: bool) -> Option<Turn> {
        let turn = {
            let mut state = self.state();
            if state.free > 0 {
                state.free -= 1;
                return Some(Turn(self));
            }
            let (sender, turn) = oneshot::channel();
            let at = if last { 0 } else { state.waiting.len() };
            state.waiting.insert(at, (url.to_string(), sender));
            turn
        };
        turn.await.ok()
    }

    /// Takes `url` out, if it waits, and tells whether it did.
    pub fn cancel(&self, url: &str) -> bool {
        let mut state = self.state();
        let at = state.waiting.iter().position(|(other, _)| other == url);
        at.map(|at| state.waiting.remove(at)).is_some()
    }

    /// Lets `url` go next, if it waits.
    pub fn hurry(&self, url: &str) {
        let mut state = self.state();
        // Those hurried before are at the end, and found soon when asked for again.
        if let Some(at) = state.waiting.iter().rposition(|(other, _)| other == url) {
            let waiting = state.waiting.remove(at);
            state.waiting.push(waiting);
        }
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        loop {
            let next = {
                let mut state = self.0.state();
                let Some((_, next)) = state.waiting.pop() else {
                    state.free += 1;
                    return;
                };
                next
            };
            match next.send(Turn(self.0)) {
                Ok(()) => return,
                // It does not wait any more. This turn goes on to another one.
                Err(turn) => std::mem::forget(turn),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::pin::pin;

    use futures_lite::future::{block_on, poll_once};

    use super::Queue;

    #[test]
    fn the_latest_goes_first_and_given_up_ones_are_passed_over() {
        static QUEUE: Queue = Queue::new(1);
        block_on(async {
            let first = QUEUE.turn("a", false).await.unwrap();
            let mut b = pin!(QUEUE.turn("b", false));
            let mut c = pin!(QUEUE.turn("c", false));
            let mut d = Box::pin(QUEUE.turn("d", false));
            assert!(poll_once(b.as_mut()).await.is_none());
            assert!(poll_once(c.as_mut()).await.is_none());
            assert!(poll_once(d.as_mut()).await.is_none());
            drop(d);
            QUEUE.hurry("b");
            drop(first);
            let second = poll_once(b.as_mut()).await.expect("b goes next");
            assert!(poll_once(c.as_mut()).await.is_none());
            drop(second);
            let third = poll_once(c.as_mut()).await.expect("then c");
            drop(third);
            assert!(QUEUE.turn("e", false).await.is_some());
        });
    }

    #[test]
    fn the_last_wait_for_all_others_and_cancelled_ones_get_no_turn() {
        static QUEUE: Queue = Queue::new(1);
        block_on(async {
            let first = QUEUE.turn("a", false).await.unwrap();
            let mut b = pin!(QUEUE.turn("b", false));
            let mut c = pin!(QUEUE.turn("c", true));
            let mut d = pin!(QUEUE.turn("d", false));
            assert!(poll_once(b.as_mut()).await.is_none());
            assert!(poll_once(c.as_mut()).await.is_none());
            assert!(poll_once(d.as_mut()).await.is_none());
            assert!(QUEUE.cancel("d"));
            assert!(!QUEUE.cancel("d") && !QUEUE.cancel("a"));
            assert!(poll_once(d.as_mut()).await.expect("it is told").is_none());
            drop(first);
            assert!(poll_once(c.as_mut()).await.is_none());
            let second = poll_once(b.as_mut()).await.expect("b goes next");
            drop(second);
            assert!(poll_once(c.as_mut()).await.expect("then c").is_some());
        });
    }
}
