//! Runs an open channel: one task owns the state of the chat, takes in what
//! happens and tells the app what changed.

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_channel::{Receiver, Sender};
use http_client::HttpClient;
use purrly_core::chat::emote_sets::{CachedSets, cached_sets};
use purrly_core::chat::line::Line;
use purrly_core::chat::loading::{
    EVENTS_INTERVAL, ThirdParty, all_there, fetch_recent, next_batch, shown_in_channel,
};
use purrly_core::chat::recent::RecentMessages;
use purrly_core::chat::state::{Changes, ChatEvent, ChatState, ConnectionState};
use purrly_core::emotes::seventv::{self, SetUpdate, Topic};
use purrly_core::emotes::{emoji, on_cache_refreshed};
use purrly_core::net::retry::retry;
use purrly_core::twitch::irc::IrcEvent;

use crate::channel::{Changed, ChannelListener, Connection, History, Update};
use crate::row::row;

/// How many rows are kept.
pub const MAX_ROWS: usize = 1000;

pub enum Input {
    Irc(Box<IrcEvent>),
    ScrolledUp(bool),
    RetryHistory,
    /// The raw messages; `None` when they could not be loaded.
    History(Option<Vec<String>>),
    /// The third-party emotes saved on disk.
    Sets(CachedSets),
    /// Emotes were saved on disk, and this is what to follow on 7TV.
    Loaded(Vec<(Topic, String)>),
    /// These files with emotes changed on disk.
    Refreshed(String),
    SevenTv(Arc<SetUpdate>),
    EmojiLoaded,
}

/// A line that the app was told about.
struct Shown {
    key: u64,
    /// Holding it makes a change to the line a copy, so the two can be told
    /// apart.
    line: Arc<Line>,
}

pub struct Session {
    state: ChatState,
    http: Arc<dyn HttpClient>,
    listener: Arc<dyn ChannelListener>,
    inputs: Receiver<Input>,
    /// For the tasks below, which end with the session.
    tx: Sender<Input>,

    shown: Vec<Shown>,
    next_key: u64,
    connection: Option<Connection>,
    history: History,
    shown_history: Option<History>,
    scrolled_up: bool,

    history_task: Option<smol::Task<()>>,
    /// Messages may have been missed since the running task asked for them.
    history_again: bool,
    sets_task: Option<smol::Task<()>>,
    load_task: Option<smol::Task<()>>,
    topics: Vec<(Topic, String)>,
    seventv_task: Option<smol::Task<()>>,
}

/// Passes what comes from `from` on to the session.
fn forward<T: Send + 'static>(
    from: Receiver<T>,
    to: &Sender<Input>,
    input: impl Fn(T) -> Input + Send + 'static,
) -> smol::Task<()> {
    let to = to.clone();
    smol::spawn(async move {
        while let Ok(value) = from.recv().await {
            if to.send(input(value)).await.is_err() {
                return;
            }
        }
    })
}

impl Session {
    pub fn new(
        login: String,
        http: Arc<dyn HttpClient>,
        listener: Arc<dyn ChannelListener>,
    ) -> (Self, Sender<Input>) {
        let (tx, inputs) = async_channel::unbounded();
        let session = Self {
            state: ChatState::new(login),
            http,
            listener,
            inputs,
            tx: tx.clone(),
            shown: Vec::new(),
            next_key: 0,
            connection: None,
            history: History::Loading,
            shown_history: None,
            scrolled_up: false,
            history_task: None,
            history_again: false,
            sets_task: None,
            load_task: None,
            topics: Vec::new(),
            seventv_task: None,
        };
        (session, tx)
    }

    /// Runs until it is dropped. `events` are those of the chat connection.
    pub async fn run(mut self, events: Receiver<IrcEvent>) {
        let _forwarded = [
            forward(events, &self.tx, |event| Input::Irc(Box::new(event))),
            forward(on_cache_refreshed(), &self.tx, Input::Refreshed),
            forward(emoji::on_catalogue_loaded(), &self.tx, |_| {
                Input::EmojiLoaded
            }),
        ];
        self.load_history();
        self.read_sets();
        self.load_emotes();
        loop {
            self.tell();
            smol::Timer::after(EVENTS_INTERVAL).await;
            let Some(batch) = next_batch(&self.inputs).await else {
                return;
            };
            for input in batch {
                self.take(input);
            }
        }
    }

    fn take(&mut self, input: Input) {
        // The rows are compared as a whole, so where they changed is not needed.
        let changes = match input {
            Input::Irc(event) => self.state.apply(*event, &HashSet::new()),
            Input::ScrolledUp(scrolled_up) => {
                self.scrolled_up = scrolled_up;
                return;
            }
            Input::RetryHistory => {
                if self.history == History::Failed {
                    self.load_history();
                }
                return;
            }
            Input::History(lines) => {
                self.history_task = None;
                self.history = match lines {
                    Some(_) => History::Loaded,
                    None => History::Failed,
                };
                if std::mem::take(&mut self.history_again) {
                    self.load_history();
                }
                let Some(lines) = lines else { return };
                let recent = RecentMessages::prepare(&lines, self.state.registry.clone());
                self.state.merge_recent(recent, &HashSet::new())
            }
            Input::Sets(sets) => {
                self.sets_task = None;
                self.state.install_sets(sets, None)
            }
            Input::Loaded(topics) => {
                self.read_sets();
                self.follow(topics);
                return;
            }
            Input::Refreshed(file) => {
                if shown_in_channel(&file, self.state.broadcaster_id.as_deref()) {
                    self.read_sets();
                }
                return;
            }
            Input::SevenTv(update) => {
                // The sets being read may be from before the update.
                if update.removes_any() || self.sets_task.is_some() {
                    self.read_sets();
                }
                self.state.apply_seventv_update(&update)
            }
            Input::EmojiLoaded => self.state.emoji_loaded(),
        };
        self.act_on(changes);
    }

    fn act_on(&mut self, changes: Changes) {
        for event in changes.events {
            match event {
                // What was sent until now is to be fetched.
                ChatEvent::Connected { .. } => self.load_history(),
                ChatEvent::ChannelId(id) => {
                    if self.state.broadcaster_id.as_ref() != Some(&id) {
                        self.state.broadcaster_id = Some(id);
                        self.read_sets();
                        self.load_emotes();
                    }
                }
                // For an account.
                ChatEvent::Mention
                | ChatEvent::RoleKnown
                | ChatEvent::AuthFailed(_)
                | ChatEvent::Whisper(_)
                | ChatEvent::Disconnected => {}
            }
        }
    }

    /// Fetches the messages since the last fetch, once more if one is running.
    fn load_history(&mut self) {
        self.history = History::Loading;
        if self.history_task.is_some() {
            self.history_again = true;
            return;
        }
        let (http, tx) = (self.http.clone(), self.tx.clone());
        let (login, newest) = (self.state.login.clone(), self.state.recent_newest);
        self.history_task = Some(smol::spawn(async move {
            let lines = fetch_recent(&http, &login, newest).await;
            let _ = tx.send(Input::History(lines)).await;
        }));
    }

    /// Reads the third-party emotes saved on disk: the channel's own ones too
    /// once its id is known.
    fn read_sets(&mut self) {
        let (id, tx) = (self.state.broadcaster_id.clone(), self.tx.clone());
        self.sets_task = Some(smol::spawn(async move {
            // Large files.
            let sets = smol::unblock(move || cached_sets(id.as_deref())).await;
            let _ = tx.send(Input::Sets(sets)).await;
        }));
    }

    /// Loads the third-party emotes, again as long as some are missing for a
    /// reason that may pass.
    fn load_emotes(&mut self) {
        let (http, tx) = (self.http.clone(), self.tx.clone());
        let id = self.state.broadcaster_id.clone();
        self.load_task = Some(smol::spawn(async move {
            let missing = Arc::new(AtomicUsize::new(usize::MAX));
            let load = || {
                let (http, tx) = (http.clone(), tx.clone());
                let (id, missing) = (id.clone(), missing.clone());
                async move {
                    let found = ThirdParty::fetch(&http, id.as_deref()).await;
                    // Shown at once, and then whenever there is more.
                    if found.missing < missing.swap(found.missing, Ordering::Relaxed) {
                        let _ = tx.send(Input::Loaded(found.seven_topics)).await;
                    }
                    all_there(found.missing)
                }
            };
            retry(load, || true).await;
        }));
    }

    /// Follows the live changes of `found` on 7TV. A set followed so far is only
    /// given up for another one.
    fn follow(&mut self, mut found: Vec<(Topic, String)>) {
        for set in &self.topics {
            if !found.iter().any(|(_, file)| *file == set.1) {
                found.push(set.clone());
            }
        }
        found.sort();
        if self.topics == found {
            return;
        }
        self.topics = found.clone();
        let watch = seventv::watch(&self.http, found);
        let tx = self.tx.clone();
        self.seventv_task = Some(smol::spawn(async move {
            while let Ok(update) = watch.updates.recv().await {
                let _ = tx.send(Input::SevenTv(update)).await;
            }
        }));
    }

    /// Tells the app what is different since the last time, if anything is.
    fn tell(&mut self) {
        let mut update = Update::default();
        self.compare_rows(&mut update);
        let dropped = self.state.trim_lines(MAX_ROWS, self.scrolled_up);
        self.shown.drain(..dropped);
        update.dropped = dropped as u32;

        let connection = match &self.state.connection {
            ConnectionState::Connecting => Connection::Connecting,
            ConnectionState::Connected | ConnectionState::Reconnected => Connection::Connected,
            ConnectionState::Disconnected(reason) => Connection::Disconnected {
                reason: reason.clone(),
            },
        };
        if self.connection.as_ref() != Some(&connection) {
            self.connection = Some(connection.clone());
            update.connection = Some(connection);
        }
        if self.shown_history != Some(self.history) {
            self.shown_history = Some(self.history);
            update.history = Some(self.history);
        }
        if update != Update::default() {
            self.listener.changed(update);
        }
    }

    /// Finds the lines that were added or changed. Lines are never reordered,
    /// and only [`Self::tell`] drops any.
    fn compare_rows(&mut self, update: &mut Update) {
        let colors = &self.state.user_colors;
        let mut before = std::mem::take(&mut self.shown).into_iter().peekable();
        self.shown.reserve(self.state.lines.len());
        // As many lines as are not among those shown were added.
        let mut added = self.state.lines.len() - before.len();
        for (index, line) in self.state.lines.iter().enumerate() {
            let known = before.next_if(|shown| {
                Arc::ptr_eq(&shown.line, line) || added == 0 || same_message(&shown.line, line)
            });
            let index = index as u32;
            let key = match &known {
                Some(shown) => shown.key,
                None => {
                    added -= 1;
                    self.next_key += 1;
                    self.next_key
                }
            };
            match known {
                Some(shown) if Arc::ptr_eq(&shown.line, line) => {}
                Some(_) => {
                    let row = row(key, line, colors);
                    update.changed.push(Changed { index, row });
                }
                None => {
                    let row = row(key, line, colors);
                    update.added.push(Changed { index, row });
                }
            }
            self.shown.push(Shown {
                key,
                line: line.clone(),
            });
        }
    }
}

/// Whether both are the same message, at different times.
fn same_message(a: &Line, b: &Line) -> bool {
    (&a.id, a.ts, a.system, &a.login, &a.text) == (&b.id, b.ts, b.system, &b.login, &b.text)
}
