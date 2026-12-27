//! An open channel, as the app sees it.

use std::sync::{Arc, Mutex};

use http_client::HttpClient;
use purrly_core::twitch::irc::IrcClient;

use crate::row::Row;
use crate::session::{Input, Session};

/// Told about the changes of a channel, at most every 100 ms, one after the
/// other, and never on the main thread.
#[uniffi::export(with_foreign)]
pub trait ChannelListener: Send + Sync {
    fn changed(&self, update: Update);
}

/// How to get from the rows of the last update to the current ones. The first
/// update starts from no rows.
#[derive(Debug, Clone, Default, PartialEq, uniffi::Record)]
pub struct Update {
    /// First: rows that were added, in ascending order. Each `index` is where
    /// the row is once all of them are in.
    pub added: Vec<Changed>,
    /// Then: rows that look different now, by where they are after that.
    pub changed: Vec<Changed>,
    /// Last: so many rows are dropped from the start.
    pub dropped: u32,
    /// Set when it changed.
    pub connection: Option<Connection>,
    /// Set when it changed.
    pub history: Option<History>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct Changed {
    pub index: u32,
    pub row: Row,
}

#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum Connection {
    Connecting,
    Connected,
    /// It is tried again without being asked to.
    Disconnected {
        reason: String,
    },
}

/// The messages from before the channel was opened, or while there was no
/// connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum History {
    Loading,
    Loaded,
    /// See `Channel.retry_history`.
    Failed,
}

/// An open channel.
#[derive(uniffi::Object)]
pub struct Channel {
    login: String,
    inputs: async_channel::Sender<Input>,
    /// `None` once it is closed.
    open: Mutex<Option<Open>>,
}

struct Open {
    irc: IrcClient,
    _session: smol::Task<()>,
}

impl Channel {
    pub(crate) fn open(
        login: String,
        http: Arc<dyn HttpClient>,
        listener: Arc<dyn ChannelListener>,
    ) -> Arc<Self> {
        let irc = IrcClient::connect(login.clone(), None, None);
        let (session, inputs) = Session::new(login.clone(), http, listener);
        let session = smol::spawn(session.run(irc.events.clone()));
        Arc::new(Self {
            login,
            inputs,
            open: Mutex::new(Some(Open {
                irc,
                _session: session,
            })),
        })
    }
}

#[uniffi::export]
impl Channel {
    /// The channel's name in lowercase, as in its address.
    pub fn login(&self) -> String {
        self.login.clone()
    }

    /// Tells whether the user looks at older messages. Then more rows are kept,
    /// so that they do not move all the time.
    pub fn set_scrolled_up(&self, scrolled_up: bool) {
        let _ = self.inputs.try_send(Input::ScrolledUp(scrolled_up));
    }

    /// Connects at once if it is waiting to.
    pub fn reconnect(&self) {
        let open = self.open.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(open) = open.as_ref() {
            open.irc.reconnect();
        }
    }

    /// Loads the history again after it failed.
    pub fn retry_history(&self) {
        let _ = self.inputs.try_send(Input::RetryHistory);
    }

    /// Leaves the channel. An update that is under way may still arrive.
    pub fn close(&self) {
        let open = self.open.lock().unwrap_or_else(|e| e.into_inner()).take();
        drop(open);
    }
}
