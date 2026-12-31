//! Runs an open channel: one task owns the state of the chat, takes in what
//! happens and tells the app what changed.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_channel::{Receiver, Sender};
use http_client::HttpClient;
use purrly_core::chat::emote_sets::{AccountEmotes, CachedSets, TwitchEmoteSets, cached_sets};
use purrly_core::chat::line::{AutoModStatus, Line};
use purrly_core::chat::loading::{
    ChannelData, EVENTS_INTERVAL, ThirdParty, all_there, fetch_recent, next_batch, shown_in_channel,
};
use purrly_core::chat::outgoing::{chars_left, single_line};
use purrly_core::chat::recent::RecentMessages;
use purrly_core::chat::recent_emotes;
use purrly_core::chat::state::{Changes, ChatEvent, ChatState, ConnectionState};
use purrly_core::command::{ChatCommand, parse_command};
use purrly_core::emotes::seventv::{self, SetUpdate, Topic};
use purrly_core::emotes::{emoji, on_cache_refreshed};
use purrly_core::net::retry::retry;
use purrly_core::options as core_options;
use purrly_core::time::now_ms;
use purrly_core::twitch::Helix;
use purrly_core::twitch::eventsub::AutoModHold;
use purrly_core::twitch::irc::IrcEvent;
use purrly_core::twitch::oauth::AUTOMOD_SCOPES;
use purrly_core::twitch::pins::{self, PinnedMessage};
use purrly_core::twitch::polls::{self, Poll};
use purrly_core::twitch::predictions::{self, Prediction};

use crate::account::Account;
use crate::automod::Reviews;
use crate::cards::{Cards, PinnedRow};
use crate::channel::{Changed, ChannelListener, Connection, History, SendError, Update};
use crate::options;
use crate::panel::PanelFor;
use crate::recent;
use crate::row::row;
use crate::suggest::{
    Suggestions, WrittenEmote, WrittenMention, emotes_in, mentions_in, suggestions,
};

pub enum Input {
    Irc(Box<IrcEvent>),
    /// A new connection is made with this account, or none.
    Account(Option<String>),
    AccountEmotes(Option<Arc<AccountEmotes>>),
    /// The users that the account blocked.
    Blocked(Arc<HashSet<String>>),
    /// Whether the channel is live, as last checked.
    Live(bool),
    /// Something to tell in the chat.
    Notice(String),
    /// Asks for what is to be sent for a typed message.
    Send {
        text: String,
        reply_to: Option<String>,
        answer: Sender<Result<String, SendError>>,
    },
    Suggest {
        text: String,
        answer: Sender<Suggestions>,
    },
    EmotesIn {
        text: String,
        answer: Sender<Vec<WrittenEmote>>,
    },
    MentionsIn {
        text: String,
        answer: Sender<Vec<WrittenMention>>,
    },
    /// Asks for the id of the channel; `None` while it is not known.
    ChannelId(Sender<Option<String>>),
    /// Asks whose emotes the panel is to list.
    Panel(Sender<PanelFor>),
    ScrolledUp(bool),
    RetryHistory,
    /// The raw messages; `None` when they could not be loaded.
    History(Option<Vec<String>>),
    /// The third-party emotes saved on disk.
    Sets(CachedSets),
    /// Emotes and badges were saved on disk.
    Loaded(Found),
    /// These files with emotes changed on disk.
    Refreshed(String),
    SevenTv(Arc<SetUpdate>),
    EmojiLoaded,
    Pin(Box<Option<PinnedMessage>>),
    /// The user unpinned the message with this id.
    Unpinned(String),
    /// The user chose when the pinned message with this id is unpinned.
    PinEnds(String, Option<u64>),
    Prediction(Option<Prediction>),
    Poll(Option<Poll>),
    /// AutoMod holds a message.
    Held(Box<AutoModHold>),
    /// The held message with this id was decided about.
    Reviewed(String, AutoModStatus),
    /// The options changed, and with them maybe the look of all rows.
    Options,
    /// The saved emotes were deleted.
    Reload,
}

pub struct Found {
    /// The channel's Twitch emotes; `None` when signed out or not loaded.
    twitch: Option<TwitchEmoteSets>,
    seven_topics: Vec<(Topic, String)>,
    /// How many more may come.
    missing: usize,
}

/// A line that the app was told about.
struct Shown {
    key: u64,
    /// Holding it makes a change to the line a copy, so the two can be told
    /// apart.
    line: Arc<Line>,
    /// Its line was removed.
    gone: bool,
}

pub struct Session {
    state: ChatState,
    http: Arc<dyn HttpClient>,
    account: Arc<Account>,
    account_emotes: Option<Arc<AccountEmotes>>,
    blocked: Arc<HashSet<String>>,
    reviews: Arc<Reviews>,
    /// Whether they send what is held here.
    reviewing: bool,
    listener: Arc<dyn ChannelListener>,
    inputs: Receiver<Input>,
    /// For the tasks below, which end with the session.
    tx: Sender<Input>,

    shown: Vec<Shown>,
    next_key: u64,
    connection: Option<Connection>,
    history: History,
    shown_history: Option<History>,
    shown_cards: Cards,
    /// The row of the pinned message, kept as making it takes a while.
    pinned: Option<PinnedRow>,
    /// Whether the app was told that the user moderates the channel.
    shown_moderates: bool,
    scrolled_up: bool,
    /// All rows are to be made again.
    renew_rows: bool,
    mentioned: bool,

    history_task: Option<smol::Task<()>>,
    /// Messages may have been missed since the running task asked for them.
    history_again: bool,
    sets_task: Option<smol::Task<()>>,
    load_task: Option<smol::Task<()>>,
    topics: Vec<(Topic, String)>,
    seventv_task: Option<smol::Task<()>>,
    /// They follow what [`Cards`] shows, once the channel's id is known.
    cards_tasks: Vec<smol::Task<()>>,
}

/// Passes what comes from `from` on to the session.
pub fn forward<T: Send + 'static>(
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
        account: Arc<Account>,
        reviews: Arc<Reviews>,
        listener: Arc<dyn ChannelListener>,
    ) -> (Self, Sender<Input>) {
        let (tx, inputs) = async_channel::unbounded();
        let session = Self {
            state: ChatState::new(login),
            http,
            account,
            account_emotes: None,
            blocked: Arc::default(),
            reviews,
            reviewing: false,
            listener,
            inputs,
            tx: tx.clone(),
            shown: Vec::new(),
            next_key: 0,
            connection: None,
            history: History::Loading,
            shown_history: None,
            shown_cards: Cards::default(),
            pinned: None,
            shown_moderates: false,
            scrolled_up: false,
            renew_rows: false,
            mentioned: false,
            history_task: None,
            history_again: false,
            sets_task: None,
            load_task: None,
            topics: Vec::new(),
            seventv_task: None,
            cards_tasks: Vec::new(),
        };
        (session, tx)
    }

    /// Runs until it is dropped.
    pub async fn run(mut self) {
        let _forwarded = [
            forward(on_cache_refreshed(), &self.tx, Input::Refreshed),
            forward(emoji::on_catalogue_loaded(), &self.tx, |_| {
                Input::EmojiLoaded
            }),
        ];
        self.load_history();
        self.read_sets();
        self.load_emotes();
        loop {
            self.review();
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
            Input::Irc(event) => self.state.apply(*event, &self.blocked),
            Input::Account(me) => {
                self.state.connection = ConnectionState::Connecting;
                self.reviewing = false;
                // It can no longer be checked.
                if me.is_none() {
                    self.state.clear_live();
                }
                if self.state.set_me(me.as_deref()) {
                    self.load_emotes();
                }
                return;
            }
            Input::AccountEmotes(emotes) => {
                self.account_emotes = emotes;
                self.state
                    .apply_account_emotes(self.account_emotes.as_deref())
            }
            Input::Blocked(blocked) => {
                self.blocked = blocked;
                if !self.state.hide_blocked_users(&self.blocked).is_empty() {
                    for shown in &mut self.shown {
                        let line = &shown.line;
                        shown.gone |=
                            line.automod.is_none() && self.blocked.contains(&line.user_id);
                    }
                }
                return;
            }
            Input::Live(live) => self.state.set_live(live),
            Input::Notice(text) => self.state.add_notice(text),
            Input::Send {
                text,
                reply_to,
                answer,
            } => {
                let _ = answer.try_send(self.outgoing(&text, reply_to.as_deref()));
                return;
            }
            Input::Suggest { text, answer } => {
                let id = self.account.current().map(|account| account.id);
                let _ = answer.try_send(suggestions(&text, &self.state, id.as_deref()));
                return;
            }
            Input::EmotesIn { text, answer } => {
                let id = self.account.current().map(|account| account.id);
                let _ = answer.try_send(emotes_in(&text, &self.state, id.as_deref()));
                return;
            }
            Input::MentionsIn { text, answer } => {
                let _ = answer.try_send(mentions_in(&text, &self.state));
                return;
            }
            Input::ChannelId(answer) => {
                let _ = answer.try_send(self.state.broadcaster_id.clone());
                return;
            }
            Input::Panel(answer) => {
                let _ = answer.try_send(PanelFor {
                    login: self.state.login.clone(),
                    broadcaster_id: self.state.broadcaster_id.clone(),
                    user_id: self.account.current().map(|account| account.id),
                    account: self.account_emotes.clone(),
                    registry: self.state.registry.clone(),
                });
                return;
            }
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
                self.state.merge_recent(recent, &self.blocked)
            }
            Input::Sets(sets) => {
                self.sets_task = None;
                self.state
                    .install_sets(sets, self.account_emotes.as_deref())
            }
            Input::Loaded(found) => {
                if let Some(emotes) = found.twitch {
                    self.state.twitch_emotes = emotes;
                }
                self.read_sets();
                self.follow(found.seven_topics);
                return;
            }
            Input::Refreshed(file) => {
                if shown_in_channel(&file, self.known_id().as_deref()) {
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
            Input::Pin(pin) => {
                self.state.set_pin(*pin);
                return;
            }
            Input::Unpinned(id) => {
                if self.state.pin.as_ref().is_some_and(|pin| pin.line.id == id) {
                    self.state.set_pin(None);
                }
                return;
            }
            Input::PinEnds(id, ends_at) => {
                let pin = self.state.pin.as_mut();
                if let Some(pin) = pin.filter(|pin| pin.line.id == id) {
                    pin.ends_at = ends_at;
                }
                return;
            }
            Input::Prediction(prediction) => {
                self.state.prediction = prediction;
                return;
            }
            Input::Poll(poll) => {
                self.state.poll = poll;
                return;
            }
            Input::Held(hold) => self.state.push_automod(&hold),
            Input::Reviewed(message, status) => {
                self.state.set_automod_status(&message, status);
                return;
            }
            Input::Reload => {
                self.load_emotes();
                return;
            }
            Input::Options => {
                self.renew_rows = true;
                self.pinned = None;
                return;
            }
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
                        self.state.broadcaster_id = Some(id.clone());
                        remember_id(&self.state.login, &id);
                        self.follow_cards(id);
                        self.read_sets();
                        self.load_emotes();
                    }
                }
                ChatEvent::AuthFailed(token) => {
                    let account = self.account.clone();
                    smol::unblock(move || account.refused(&token)).detach();
                }
                ChatEvent::Mention => self.mentioned = true,
                ChatEvent::Unhidden => self.load_history(),
                ChatEvent::RoleKnown | ChatEvent::Whisper(_) | ChatEvent::Disconnected => {}
            }
        }
    }

    /// What to send for the typed `text`, as a reply to the message `reply_to`.
    fn outgoing(&mut self, text: &str, reply_to: Option<&str>) -> Result<String, SendError> {
        if self.account.current().is_none() {
            return Err(SendError::SignedOut);
        }
        if !self.state.connection.is_up() {
            return Err(SendError::NotConnected);
        }
        let text = emoji::replace_shortcodes(&single_line(text), core_options::get().emoji_tone);
        let text = text.trim();
        let (text, message) = match parse_command(text) {
            None => (text.to_string(), text.to_string()),
            Some(ChatCommand::Me(message)) => (format!("/me {message}"), message),
            Some(_) => return Err(SendError::Command),
        };
        if message.is_empty() {
            return Err(SendError::Empty);
        }
        // Twitch would drop these two without a word.
        if let Some(left) = chars_left(&text).filter(|left| *left < 0) {
            let by = left.unsigned_abs() as u32;
            return Err(SendError::TooLong { by });
        }
        let deleted = |id| {
            let mut lines = self.state.lines.iter().rev();
            lines.any(|line| line.id == id && line.deleted)
        };
        if reply_to.is_some_and(deleted) {
            return Err(SendError::ReplyToDeleted);
        }
        let used = recent_emotes::emotes_in(&text, &self.state.registry);
        if !used.is_empty() {
            recent::add(&self.state.login, &used);
        }
        Ok(self.state.outgoing(&text, options::allow_duplicates()))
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
            let lines = fetch_recent(&http, &login, newest, options::max_rows()).await;
            let _ = tx.send(Input::History(lines)).await;
        }));
    }

    /// The channel's id: as the chat told it, or remembered from the last time,
    /// so that the messages of the history have its emotes at once.
    fn known_id(&self) -> Option<String> {
        let told = self.state.broadcaster_id.clone();
        told.or_else(|| std::fs::read_to_string(id_file(&self.state.login)).ok())
    }

    /// Reads the third-party emotes saved on disk: the channel's own ones too
    /// once its id is known.
    fn read_sets(&mut self) {
        let (id, tx) = (self.known_id(), self.tx.clone());
        self.sets_task = Some(smol::spawn(async move {
            // Large files.
            let sets = smol::unblock(move || cached_sets(id.as_deref())).await;
            let _ = tx.send(Input::Sets(sets)).await;
        }));
    }

    /// Loads the emotes and badges, again as long as some are missing for a
    /// reason that may pass. Those of Twitch only come to an account.
    fn load_emotes(&mut self) {
        let (http, tx) = (self.http.clone(), self.tx.clone());
        let id = self.state.broadcaster_id.clone();
        let account = self.account.clone();
        self.load_task = Some(smol::spawn(async move {
            let missing = Arc::new(AtomicUsize::new(usize::MAX));
            let load = || {
                let (http, tx) = (http.clone(), tx.clone());
                let (id, missing) = (id.clone(), missing.clone());
                // Each time anew: its token may have been replaced.
                let helix = account.helix(&http);
                async move {
                    let found = find(&http, helix, id).await;
                    let still_missing = found.missing;
                    // Shown at once, and then whenever there is more.
                    if still_missing < missing.swap(still_missing, Ordering::Relaxed) {
                        let _ = tx.send(Input::Loaded(found)).await;
                    }
                    all_there(still_missing)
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

    /// Follows the pinned message, the predictions and the polls of the channel
    /// with this id.
    fn follow_cards(&mut self, id: String) {
        // They come over a connection that tests cannot replace.
        if cfg!(test) {
            return;
        }
        let http = &self.http;
        self.cards_tasks = vec![
            // The same way for moderators: they may not have allowed the other.
            forward(
                pins::follow(http.clone(), id.clone(), None),
                &self.tx,
                |pin| Input::Pin(Box::new(pin)),
            ),
            forward(
                predictions::follow(http.clone(), id.clone()),
                &self.tx,
                Input::Prediction,
            ),
            forward(polls::follow(http.clone(), id), &self.tx, Input::Poll),
        ];
    }

    /// Asks for the held messages once the user is known to moderate the channel.
    fn review(&mut self) {
        if self.reviewing || !self.state.can_moderate() {
            return;
        }
        let (Some(id), Some(account)) = (&self.state.broadcaster_id, self.account.current()) else {
            return;
        };
        if !account.tokens.allow(AUTOMOD_SCOPES) {
            return;
        }
        let login = self.state.login.clone();
        self.reviews
            .join(account.id, login, id.clone(), self.tx.clone());
        self.reviewing = true;
    }

    /// Tells the app what is different since the last time, if anything is.
    fn tell(&mut self) {
        let mut update = Update {
            mentioned: std::mem::take(&mut self.mentioned),
            ..Update::default()
        };
        self.compare_rows(&mut update);
        let dropped = self.state.trim_lines(options::max_rows(), self.scrolled_up);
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
        let mut cards = Cards::of(&self.state, now_ms(), &mut self.pinned);
        let pin = self.state.pin.as_ref();
        if self.state.hides_blocked()
            && pin.is_some_and(|pin| self.blocked.contains(&pin.line.user_id))
        {
            cards.pin = None;
        }
        if self.shown_cards != cards {
            self.shown_cards = cards.clone();
            update.cards = Some(cards);
        }
        let moderates = self.state.can_moderate();
        if self.shown_moderates != moderates {
            self.shown_moderates = moderates;
            update.moderates = Some(moderates);
        }
        if update != Update::default() {
            self.listener.changed(update);
        }
    }

    /// Finds the lines that were removed, added or changed. Lines are never
    /// reordered; [`Self::tell`] drops the oldest, and only blocking removes
    /// others.
    fn compare_rows(&mut self, update: &mut Update) {
        let colors = &self.state.user_colors;
        let renew = std::mem::take(&mut self.renew_rows);
        let mut before = std::mem::take(&mut self.shown);
        for (index, shown) in before.iter().enumerate() {
            if shown.gone {
                update.removed.push(index as u32);
            }
        }
        before.retain(|shown| !shown.gone);
        let mut before = before.into_iter().peekable();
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
                Some(shown) if !renew && Arc::ptr_eq(&shown.line, line) => {}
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
                gone: false,
            });
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let login = self.state.login.clone();
        self.reviews.leave(login, self.tx.clone());
    }
}

/// Loads the global emotes and badges, and those of the channel `id` if it is
/// known.
async fn find(http: &Arc<dyn HttpClient>, helix: Option<Helix>, id: Option<String>) -> Found {
    if let (Some(helix), Some(id)) = (helix, id.clone()) {
        let data = ChannelData::fetch(&helix, http, id).await;
        return Found {
            twitch: data.twitch_emotes,
            seven_topics: data.seven_topics,
            missing: data.missing,
        };
    }
    let found = ThirdParty::fetch(http, id.as_deref()).await;
    Found {
        twitch: None,
        seven_topics: found.seven_topics,
        missing: found.missing,
    }
}

/// Where the id of the channel `login` is kept.
fn id_file(login: &str) -> PathBuf {
    purrly_core::paths::app_dir()
        .join("channel_ids")
        .join(login)
}

fn remember_id(login: &str, id: &str) {
    let path = id_file(login);
    // Without it, the emotes of the channel only come a bit later the next time.
    let _ = path.parent().map(std::fs::create_dir_all);
    let _ = std::fs::write(path, id);
}

/// Whether both are the same message, at different times.
fn same_message(a: &Line, b: &Line) -> bool {
    (&a.id, a.ts, a.system, &a.login, &a.text) == (&b.id, b.ts, b.system, &b.login, &b.text)
}
