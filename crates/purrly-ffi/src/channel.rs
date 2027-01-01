//! An open channel, as the app sees it.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use http_client::HttpClient;
use purrly_core::chat::emote_sets::AccountEmotes;
use purrly_core::chat::outgoing;
use purrly_core::time::now_ms;
use purrly_core::twitch::irc::IrcClient;

use crate::account::{Account, Member, Saved};
use crate::automod::Reviews;
use crate::blocking::set_blocked;
use crate::cards::Cards;
use crate::moderation::{Moderation, ModerationError, moderate};
use crate::panel::{EmoteGroup, emote_groups};
use crate::row::Row;
use crate::session::{Input, Session, forward};
use crate::suggest::{Suggestions, WrittenEmote, WrittenMention};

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
    /// First: where the rows were that are gone, in ascending order.
    pub removed: Vec<u32>,
    /// Then: rows that were added, in ascending order. Each `index` is where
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
    /// Set when any of them changed.
    pub cards: Option<Cards>,
    /// Set when it changed: whether the user moderates the channel. Not at first.
    pub moderates: Option<bool>,
    /// Somebody mentioned the user just now.
    pub mentioned: bool,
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

/// Why a message was not sent. It should stay where it was typed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, uniffi::Error)]
pub enum SendError {
    #[error("not signed in")]
    SignedOut,
    #[error("no connection to the chat")]
    NotConnected,
    #[error("nothing to send")]
    Empty,
    #[error("too long by {by} characters")]
    TooLong { by: u32 },
    #[error("commands are not supported")]
    Command,
    #[error("the message replied to was deleted")]
    ReplyToDeleted,
}

/// How many more characters fit into the message `typed`; negative when there
/// are too many. `None` for a command.
#[uniffi::export]
pub fn chars_left(typed: String) -> Option<i32> {
    outgoing::chars_left(&typed).map(|left| left as i32)
}

/// An open channel.
#[derive(uniffi::Object)]
pub struct Channel {
    login: String,
    http: Arc<dyn HttpClient>,
    account: Arc<Account>,
    inputs: async_channel::Sender<Input>,
    /// `None` once it is closed.
    open: Mutex<Option<Open>>,
}

struct Open {
    /// `None` until the account is known, right after opening.
    connection: Option<Connected>,
    _session: smol::Task<()>,
}

/// The connection to the chat, and what passes its events on to the session.
struct Connected {
    irc: IrcClient,
    _events: smol::Task<()>,
}

impl Channel {
    pub(crate) fn open(
        login: String,
        http: Arc<dyn HttpClient>,
        account: Arc<Account>,
        reviews: Arc<Reviews>,
        listener: Arc<dyn ChannelListener>,
    ) -> Arc<Self> {
        let (session, inputs) = Session::new(
            login.clone(),
            http.clone(),
            account.clone(),
            reviews,
            listener,
        );
        let channel = Arc::new(Self {
            login,
            http,
            account: account.clone(),
            inputs,
            open: Mutex::new(Some(Open {
                connection: None,
                _session: smol::spawn(session.run()),
            })),
        });
        let member: Arc<dyn Member> = channel.clone();
        account.join(Arc::downgrade(&member));
        channel
    }
}

impl Member for Channel {
    fn use_account(&self, account: Option<Saved>) {
        let mut open = self.open.lock().unwrap_or_else(|e| e.into_inner());
        let Some(open) = open.as_mut() else { return };
        let token = account.as_ref().map(|a| a.tokens.access_token.as_str());
        // Told about tokens that another channel had replaced.
        if let (Some(connected), Some(token)) = (&open.connection, token)
            && connected.irc.uses_token(token)
        {
            return;
        }
        let (tokens, me) = account.map(|a| (a.tokens, a.login)).unzip();
        // First, so that nothing of the previous account comes after it.
        open.connection = None;
        let _ = self.inputs.try_send(Input::Account(me.clone()));
        let irc = IrcClient::connect(self.login.clone(), tokens, me);
        let to_input = |event| Input::Irc(Box::new(event));
        open.connection = Some(Connected {
            _events: forward(irc.events.clone(), &self.inputs, to_input),
            irc,
        });
    }

    fn use_emotes(&self, emotes: Option<Arc<AccountEmotes>>) {
        let _ = self.inputs.try_send(Input::AccountEmotes(emotes));
    }

    fn use_blocked(&self, blocked: Arc<HashSet<String>>) {
        let _ = self.inputs.try_send(Input::Blocked(blocked));
    }

    fn use_options(&self) {
        let _ = self.inputs.try_send(Input::Options);
    }

    fn reload(&self) {
        let _ = self.inputs.try_send(Input::Reload);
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
        if let Some(connected) = open.as_ref().and_then(|open| open.connection.as_ref()) {
            connected.irc.reconnect();
        }
    }

    /// Loads the history again after it failed.
    pub fn retry_history(&self) {
        let _ = self.inputs.try_send(Input::RetryHistory);
    }

    /// Sends a chat message, as a reply if `reply_to` is the id of a message. It
    /// comes back like those of others, and only then is there a row for it.
    pub async fn send(&self, text: String, reply_to: Option<String>) -> Result<(), SendError> {
        let (answer, checked) = async_channel::bounded(1);
        let input = Input::Send {
            text,
            reply_to: reply_to.clone(),
            answer,
        };
        let _ = self.inputs.try_send(input);
        let text = checked
            .recv()
            .await
            .unwrap_or(Err(SendError::NotConnected))?;
        let open = self.open.lock().unwrap_or_else(|e| e.into_inner());
        let connected = open.as_ref().and_then(|open| open.connection.as_ref());
        let irc = &connected.ok_or(SendError::NotConnected)?.irc;
        match reply_to {
            Some(id) => irc.send_reply(text, id),
            None => irc.send(text),
        }
        Ok(())
    }

    /// Does something as a moderator. What it changes comes as an update.
    pub async fn moderate(&self, action: Moderation) -> Result<(), ModerationError> {
        let (answer, id) = async_channel::bounded(1);
        let _ = self.inputs.try_send(Input::ChannelId(answer));
        let id = id.recv().await.ok().flatten();
        let id = id.ok_or(ModerationError::Failed)?;
        let reviewed = action.reviewed();
        let pinned = match &action {
            Moderation::Unpin { message } => Some(Input::Unpinned(message.clone())),
            Moderation::PinDuration { message, secs } => {
                let ends_at = secs.map(|secs| now_ms() + secs * 1000);
                Some(Input::PinEnds(message.clone(), ends_at))
            }
            _ => None,
        };
        moderate(&self.account, &self.http, &id, action).await?;
        // Twitch tells it too, but maybe not to a connection that just broke.
        let reviewed = reviewed.map(|(message, status)| Input::Reviewed(message, status));
        if let Some(input) = reviewed.or(pinned) {
            let _ = self.inputs.try_send(input);
        }
        Ok(())
    }

    /// Like [`crate::Client::set_blocked`], and tells so in this chat. `name` is
    /// the user's name as shown.
    pub async fn set_blocked(
        &self,
        user_id: String,
        login: String,
        name: String,
        blocked: bool,
    ) -> Result<(), ModerationError> {
        set_blocked(&self.account, &self.http, user_id, login, blocked).await?;
        let state = if blocked { "now" } else { "no longer" };
        let notice = format!("{name} is {state} blocked.");
        let _ = self.inputs.try_send(Input::Notice(notice));
        Ok(())
    }

    /// Tells whether the channel is live, as checked with `Client.live_among`.
    /// The chat says when that changes.
    pub fn set_live(&self, live: bool) {
        let _ = self.inputs.try_send(Input::Live(live));
    }

    /// What the word may become that is being typed at the end of `text`, which
    /// is what is before the cursor.
    pub async fn suggestions(&self, text: String) -> Suggestions {
        let (answer, found) = async_channel::bounded(1);
        let _ = self.inputs.try_send(Input::Suggest { text, answer });
        found.recv().await.unwrap_or_default()
    }

    /// The emotes that a typed text will be shown as once it is sent.
    pub async fn emotes_in(&self, text: String) -> Vec<WrittenEmote> {
        let (answer, found) = async_channel::bounded(1);
        let _ = self.inputs.try_send(Input::EmotesIn { text, answer });
        found.recv().await.unwrap_or_default()
    }

    /// The mentions in a typed text of users whose colour is known.
    pub async fn mentions_in(&self, text: String) -> Vec<WrittenMention> {
        let (answer, found) = async_channel::bounded(1);
        let _ = self.inputs.try_send(Input::MentionsIn { text, answer });
        found.recv().await.unwrap_or_default()
    }

    /// What the emote panel lists.
    pub async fn emotes(&self) -> Vec<EmoteGroup> {
        let (answer, whose) = async_channel::bounded(1);
        let _ = self.inputs.try_send(Input::Panel(answer));
        let Ok(whose) = whose.recv().await else {
            return Vec::new();
        };
        smol::unblock(move || emote_groups(&whose)).await
    }

    /// Leaves the channel. An update that is under way may still arrive.
    pub fn close(&self) {
        let open = self.open.lock().unwrap_or_else(|e| e.into_inner()).take();
        drop(open);
    }
}
