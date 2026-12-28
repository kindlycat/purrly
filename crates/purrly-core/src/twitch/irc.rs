//! Minimal Twitch IRC (IRCv3) client: connect, parse PRIVMSG, send messages.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use futures_lite::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use super::oauth::Tokens;
use crate::net::online;

/// Twitch reply information attached to a message that is a reply.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ReplyInfo {
    /// The thread root (`reply-thread-parent-msg-id`), the parent itself when
    /// replying to the root.
    pub thread_parent_id: String,
    pub parent_display_name: String,
    pub parent_login: String,
    /// Plain text of the replied-to message (`reply-parent-msg-body`).
    pub parent_body: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ChatMessage {
    /// Twitch message id (for de-duplicating against recent messages).
    pub id: String,
    /// Sent time in unix milliseconds (`tmi-sent-ts`), 0 when unknown.
    pub ts: u64,
    pub login: String,
    /// Sender's Twitch user id (`user-id` tag), used for moderation.
    pub user_id: String,
    pub display_name: String,
    pub color: Option<String>,
    pub text: String,
    pub badges: Vec<(String, String)>,
    pub emotes: Vec<(String, Vec<(usize, usize)>)>,
    /// Set when the message is a reply to another message.
    pub reply: Option<ReplyInfo>,
    /// The sender's first message in this channel (`first-msg=1`).
    pub first_msg: bool,
    /// The message is an `/me` action (CTCP `\x01ACTION text\x01`).
    pub action: bool,
}

/// An announcement sent with `/announce` (`USERNOTICE` with
/// `msg-id=announcement`), in this channel or in one it shares its chat with.
#[derive(Debug, Clone)]
pub struct Announcement {
    pub message: ChatMessage,
    /// `PRIMARY`, `BLUE`, `GREEN`, `ORANGE` or `PURPLE`.
    pub color: String,
}

/// A channel event shown in chat: a `USERNOTICE` for a subscription, gift,
/// raid or watch streak.
#[derive(Debug, Clone)]
pub struct UserNotice {
    /// The user behind the event. `text` is what they wrote with it, often
    /// empty.
    pub message: ChatMessage,
    /// Twitch's description of the event (`system-msg`).
    pub system_msg: String,
    /// The kind of event (`msg-id`).
    pub msg_id: String,
    /// Ties the gifts of a mass gift to its summary notice.
    pub community_gift_id: Option<String>,
    /// Login of the user who received a gift.
    pub recipient: Option<String>,
}

#[derive(Debug, Clone)]
pub enum IrcEvent {
    Connected,
    Message(ChatMessage),
    UserNotice(UserNotice),
    Announcement(Announcement),
    /// A whisper to our own user, which every tab gets, more than once. Only
    /// good for its emotes: EventSub sends the whispers.
    Whisper(ChatMessage),
    /// A single message was deleted (`CLEARMSG`): the id of the deleted
    /// message (`target-msg-id`).
    ClearMsg {
        msg_id: String,
        ts: u64,
    },
    /// A server notice (`NOTICE`), e.g. the response to a chat command
    /// (`/ban`, `/timeout`, …).
    Notice(String),
    /// A user was banned or timed out (`CLEARCHAT` on a user): the banned
    /// user's login and id, and the timeout duration in seconds (`None` for
    /// a permanent ban).
    ClearChat {
        login: String,
        user_id: String,
        duration: Option<u64>,
        ts: u64,
    },
    /// All messages of the chat were removed (`CLEARCHAT` without a user).
    ClearAll {
        ts: u64,
    },
    /// Our own user's state (from USERSTATE / GLOBALUSERSTATE): the chat
    /// colour and badges Twitch would attach to our messages. `badges` is the
    /// channel-specific list from USERSTATE; `GLOBALUSERSTATE` carries only
    /// the account's global badges, so it leaves them `None`. `subscriber` is
    /// whether we are subscribed to the channel (USERSTATE only).
    /// `emote_sets` lists the emote sets our account can use (the emote set
    /// ids of every channel we are subscribed to, our own channel's, and the
    /// global/legacy Twitch sets); `None` when the tag is absent.
    SelfState {
        color: Option<String>,
        badges: Option<Vec<(String, String)>>,
        subscriber: Option<bool>,
        emote_sets: Option<Vec<String>>,
    },
    /// The channel's Twitch id (from `ROOMSTATE`, which comes after joining),
    /// known this way without signing in.
    ChannelId(String),
    Disconnected(String),
    /// This message was not sent: there is no connection.
    Unsent(String),
    /// This access token can't be used to connect: it expired, or Twitch
    /// refused it. Reported again on every attempt until the tabs move to a
    /// connection with another token.
    TokenRejected(String),
}

#[derive(Debug)]
enum IrcCommand {
    Join(Subscription),
    /// Ends the subscription with this id.
    Leave(u64),
    /// Send a chat message, optionally as a reply to `reply_to` (a message id).
    Send {
        channel: String,
        text: String,
        reply_to: Option<String>,
    },
    /// Skip the rest of the reconnect backoff.
    Reconnect,
}

/// The connection to Twitch shared by the tabs using the same credentials. It
/// ends when the last [`IrcClient`] holding it is dropped.
struct Connection {
    tokens: Option<Tokens>,
    login: Option<String>,
    tx: async_channel::Sender<IrcCommand>,
}

impl Connection {
    /// The running connection for these credentials, or a new one.
    fn shared(tokens: Option<Tokens>, login: Option<String>) -> Arc<Self> {
        static SHARED: Mutex<Weak<Connection>> = Mutex::new(Weak::new());
        let mut shared = SHARED.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(running) = shared.upgrade()
            && running.token() == tokens.as_ref().map(|t| t.access_token.as_str())
            && running.login == login
        {
            return running;
        }
        let (tx, commands) = async_channel::unbounded();
        let connection = Arc::new(Self {
            tokens: tokens.clone(),
            login: login.clone(),
            tx,
        });
        std::thread::spawn(move || {
            smol::block_on(connection_loop(tokens, login, commands));
        });
        *shared = Arc::downgrade(&connection);
        connection
    }

    fn token(&self) -> Option<&str> {
        self.tokens.as_ref().map(|t| t.access_token.as_str())
    }
}

/// One tab's channel on the shared [`Connection`]; dropping it leaves the
/// channel.
pub struct IrcClient {
    connection: Arc<Connection>,
    id: u64,
    channel: String,
    pub events: async_channel::Receiver<IrcEvent>,
}

impl IrcClient {
    pub fn connect(channel: String, tokens: Option<Tokens>, login: Option<String>) -> Self {
        static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let id = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let (event_tx, events) = async_channel::unbounded();
        let connection = Connection::shared(tokens, login);
        let _ = connection.tx.try_send(IrcCommand::Join(Subscription {
            id,
            channel: channel.clone(),
            events: event_tx,
            joined: false,
        }));
        Self {
            connection,
            id,
            channel,
            events,
        }
    }

    pub fn send(&self, text: String) {
        self.send_message(text, None);
    }

    /// Sends `text` as a reply to the message with id `reply_to`.
    pub fn send_reply(&self, text: String, reply_to: String) {
        self.send_message(text, Some(reply_to));
    }

    fn send_message(&self, text: String, reply_to: Option<String>) {
        let _ = self.connection.tx.try_send(IrcCommand::Send {
            channel: self.channel.clone(),
            text,
            reply_to,
        });
    }

    /// Whether the connection signs in with this access token.
    pub fn uses_token(&self, token: &str) -> bool {
        self.connection.token() == Some(token)
    }

    /// Retries at once if the connection is waiting to reconnect.
    pub fn reconnect(&self) {
        let _ = self.connection.tx.try_send(IrcCommand::Reconnect);
    }
}

impl Drop for IrcClient {
    fn drop(&mut self) {
        self.events.close();
        let _ = self.connection.tx.try_send(IrcCommand::Leave(self.id));
    }
}

/// A tab's interest in a channel.
#[derive(Debug)]
struct Subscription {
    id: u64,
    channel: String,
    events: async_channel::Sender<IrcEvent>,
    /// Whether the channel was joined for it in the current session.
    joined: bool,
}

/// Twitch ignores joins past 20 in 10 seconds; stay a little below.
const JOIN_LIMIT: usize = 18;
const JOIN_WINDOW: Duration = Duration::from_secs(11);

/// How long after its last tab a channel is left. A tab that is restarted
/// leaves and joins at once, and Twitch may handle the two out of order.
const PART_DELAY: Duration = Duration::from_secs(2);

/// The channels wanted on a connection.
#[derive(Default)]
struct Channels {
    subscriptions: Vec<Subscription>,
    /// Channels without a tab, and when to leave them.
    parting: Vec<(String, Instant)>,
    /// When the latest joins were sent.
    joins: VecDeque<Instant>,
}

impl Channels {
    fn add(&mut self, subscription: Subscription) {
        self.parting.retain(|(c, _)| *c != subscription.channel);
        self.subscriptions.push(subscription);
    }

    fn remove(&mut self, id: u64, now: Instant) {
        let Some(ix) = self.subscriptions.iter().position(|s| s.id == id) else {
            return;
        };
        let gone = self.subscriptions.remove(ix);
        if gone.joined && !self.subscriptions.iter().any(|s| s.channel == gone.channel) {
            self.parting.push((gone.channel, now + PART_DELAY));
        }
    }

    /// Forgets what was joined: a new session starts with no channels.
    fn reset(&mut self) {
        self.parting.clear();
        for subscription in &mut self.subscriptions {
            subscription.joined = false;
        }
    }

    /// The next subscription to join now, marked as joined; `None` when there
    /// is none or the limit is reached.
    fn next_join(&mut self, now: Instant) -> Option<&Subscription> {
        while self.joins.front().is_some_and(|t| *t + JOIN_WINDOW <= now) {
            self.joins.pop_front();
        }
        if self.joins.len() >= JOIN_LIMIT {
            return None;
        }
        let subscription = self.subscriptions.iter_mut().find(|s| !s.joined)?;
        subscription.joined = true;
        self.joins.push_back(now);
        Some(subscription)
    }

    /// A channel that is due to be left.
    fn next_part(&mut self, now: Instant) -> Option<String> {
        let ix = self.parting.iter().position(|(_, at)| *at <= now)?;
        Some(self.parting.remove(ix).0)
    }

    /// When [`Self::next_join`] or [`Self::next_part`] has something to do
    /// again, after both returned `None`.
    fn next_due(&self) -> Option<Instant> {
        let join = self
            .subscriptions
            .iter()
            .any(|s| !s.joined)
            .then(|| self.joins.front().map(|t| *t + JOIN_WINDOW))
            .flatten();
        let part = self.parting.iter().map(|(_, at)| *at).min();
        join.into_iter().chain(part).min()
    }

    /// Passes an event on: to the tab of `channel`, or to all of them.
    fn dispatch(&self, channel: Option<&str>, event: &IrcEvent) {
        for subscription in &self.subscriptions {
            if channel.is_none_or(|c| c == subscription.channel) {
                // Fails only for a tab that is just closing.
                let _ = subscription.events.try_send(event.clone());
            }
        }
    }

    /// Tells the tab of `channel` that `text` was not sent.
    fn not_sent(&self, channel: &str, text: String) {
        self.dispatch(Some(channel), &IrcEvent::Unsent(text));
    }
}

fn sanitize(text: &str) -> String {
    text.replace(['\r', '\n'], " ")
}

/// The invisible duplicate-message suffix: a space plus U+034F COMBINING
/// GRAPHEME JOINER, invisible in chat. Appended to a single-word duplicate so
/// Twitch's unique-chat check sees a different string.
const MAGIC_MESSAGE_SUFFIX: &str = " \u{034f}";

/// Nudges a repeat of `last_sent` so it no longer matches byte-for-byte:
/// a message with a space gets its first space doubled (`a b` -> `a  b`), a
/// single word gets `MAGIC_MESSAGE_SUFFIX` appended. Returns `text` unchanged
/// when it differs from `last_sent`, or when `allow` is false (the
/// `allow_duplicate_messages` setting). `last_sent` is the last message
/// actually sent in the channel.
pub fn avoid_duplicate(text: &str, last_sent: &str, allow: bool) -> String {
    if !allow || text != last_sent {
        return text.to_string();
    }
    match text.find(' ') {
        // A single word: no space to double, append the invisible suffix.
        None => format!("{text}{MAGIC_MESSAGE_SUFFIX}"),
        Some(space) => {
            // A message starting with `/` or `.` is a command: Twitch strips
            // the command character and the first space, so the space to
            // double is the next one (`. /me hi` style).
            let space = if text.starts_with('/') || text.starts_with('.') {
                match text[space + 1..].find(' ') {
                    Some(next) => space + 1 + next,
                    None => return format!("{text}{MAGIC_MESSAGE_SUFFIX}"),
                }
            } else {
                space
            };
            let mut out = String::with_capacity(text.len() + 1);
            out.push_str(&text[..space]);
            out.push_str("  ");
            out.push_str(&text[space + 1..]);
            out
        }
    }
}

/// Reconnect backoff (starting at 1s): 1s, 2s, 4s, 8s, 16s, then 16s for
/// every further attempt.
const RECONNECT_DELAYS_MS: [u64; 5] = [1000, 2000, 4000, 8000, 16000];

/// How often the connections are checked for liveness (`PING` when idle).
const PING_INTERVAL: Duration = Duration::from_secs(5);

const PING: &str = concat!("PING purrly/", env!("CARGO_PKG_VERSION"));

/// How long Twitch may take to answer when the connections are checked after
/// the network changed.
const CHECK_TIMEOUT: Duration = Duration::from_secs(3);

/// How long opening a connection may take.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// How a single connection session ended.
#[derive(Debug)]
enum SessionEnd {
    /// No tab uses the connection any more.
    Closed,
    /// The connection was lost or failed; reconnect.
    Lost { reason: String, had_data: bool },
    /// To be opened anew at once.
    Renew,
    /// The access token expired, or Twitch refused it.
    TokenRejected,
}

/// Keeps the channels connected: runs session after session, reconnecting with
/// exponential backoff when the connection is lost, until no tab is left.
///
/// The connection can outlive its access token, so the token is checked before
/// every attempt: an expired one is reported instead of being sent.
async fn connection_loop(
    tokens: Option<Tokens>,
    login: Option<String>,
    commands: async_channel::Receiver<IrcCommand>,
) {
    // Without both, the connection is anonymous.
    let account = tokens.as_ref().zip(login.as_deref());
    let mut channels = Channels::default();
    let mut attempt = 0usize;
    let changes = online::changes();
    loop {
        channels.reset();
        let end = if account.is_some_and(|(tokens, _)| tokens.expired()) {
            SessionEnd::TokenRejected
        } else {
            let connected = smol::future::or(async { Some(connect(account).await) }, async {
                let _ = changes.recv().await;
                None
            });
            match connected.await {
                Some(Ok((read, write))) => {
                    let interval = PING_INTERVAL;
                    run_session(read, write, &mut channels, &commands, &changes, interval).await
                }
                Some(Err(e)) => SessionEnd::Lost {
                    reason: e.to_string(),
                    had_data: false,
                },
                // Started on the old network: start again.
                None => {
                    attempt = 0;
                    continue;
                }
            }
        };
        let renew = matches!(end, SessionEnd::Renew);
        let (reason, had_data, rejected) = match end {
            SessionEnd::Closed => return,
            SessionEnd::Lost { reason, had_data } => (reason, had_data, false),
            SessionEnd::Renew => ("connecting anew".into(), true, false),
            SessionEnd::TokenRejected => ("refreshing credentials".into(), false, true),
        };
        // Tabs opened while connecting have to hear about the failure too.
        while let Ok(command) = commands.try_recv() {
            match command {
                IrcCommand::Join(subscription) => channels.add(subscription),
                IrcCommand::Leave(id) => channels.remove(id, Instant::now()),
                IrcCommand::Send { channel, text, .. } => channels.not_sent(&channel, text),
                IrcCommand::Reconnect => {}
            }
        }
        channels.dispatch(None, &IrcEvent::Disconnected(reason));
        if rejected && let Some((tokens, _)) = account {
            let token = tokens.access_token.clone();
            channels.dispatch(None, &IrcEvent::TokenRejected(token));
        }
        // A session that received data (the server answered) resets the
        // backoff, so a later drop starts again at 1s.
        if had_data {
            attempt = 0;
        }
        if renew {
            continue;
        }
        let delay_ms = RECONNECT_DELAYS_MS[attempt.min(RECONNECT_DELAYS_MS.len() - 1)];
        attempt = attempt.saturating_add(1);
        // Wait out the backoff, unless the network comes back, a tab is opened
        // or asks to retry (messages typed meanwhile are not sent).
        let closed = smol::future::or(
            async {
                if online::sleep(Duration::from_millis(delay_ms), &changes).await {
                    attempt = 0;
                }
                false
            },
            async {
                loop {
                    match commands.recv().await {
                        Err(_) => return true,
                        Ok(IrcCommand::Reconnect) => return false,
                        Ok(IrcCommand::Join(subscription)) => {
                            channels.add(subscription);
                            return false;
                        }
                        Ok(IrcCommand::Leave(id)) => channels.remove(id, Instant::now()),
                        Ok(IrcCommand::Send { channel, text, .. }) => {
                            channels.not_sent(&channel, text)
                        }
                    }
                }
            },
        )
        .await;
        if closed {
            return;
        }
    }
}

const IRC_HOST: &str = "irc.chat.twitch.tv";
/// Twitch also offers TLS on 6697, which more networks block.
const IRC_TLS_PORT: u16 = 443;

type IrcStream = futures_rustls::client::TlsStream<smol::net::TcpStream>;

// `ring` is the provider the app's other TLS users (reqwest, tungstenite) share;
// enabling the suggested aws-lc-rs next to it would leave them without a default.
#[allow(deprecated)]
fn tls_connector() -> futures_rustls::TlsConnector {
    use futures_rustls::rustls::{ClientConfig, RootCertStore};
    let roots = RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let config = ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    std::sync::Arc::new(config).into()
}

/// Opens the two connections of a session: channels are joined on the first,
/// which receives their messages; the second only sends. Twitch broadcasts a
/// message to the connections joined to the channel except the one that sent
/// it, so sending from a joined connection would never show our own message.
async fn connect(account: Option<(&Tokens, &str)>) -> anyhow::Result<(IrcStream, IrcStream)> {
    // Side by side: each takes several round trips.
    let both = async { futures::try_join!(open_connection(account), open_connection(account)) };
    smol::future::or(both, async {
        smol::Timer::after(CONNECT_TIMEOUT).await;
        Err(anyhow::anyhow!("connecting timed out"))
    })
    .await
}

/// Opens and authenticates an IRC connection, encrypted since it carries the
/// access token.
async fn open_connection(account: Option<(&Tokens, &str)>) -> anyhow::Result<IrcStream> {
    let tcp = smol::net::TcpStream::connect((IRC_HOST, IRC_TLS_PORT)).await?;
    let mut stream = tls_connector().connect(IRC_HOST.try_into()?, tcp).await?;
    let credentials = match account {
        Some((tokens, login)) => format!(
            "PASS oauth:{}\r\nNICK {}",
            tokens.access_token,
            login.to_lowercase()
        ),
        None => format!("NICK justinfan{}\r\nPASS SCHMOOPIIE", rand_justinfan()),
    };
    let hello = format!("CAP REQ :twitch.tv/tags twitch.tv/commands\r\n{credentials}");
    write_line(&mut stream, &hello).await?;
    Ok(stream)
}

async fn write_line(
    writer: &mut (impl futures_lite::io::AsyncWrite + Unpin),
    line: &str,
) -> std::io::Result<()> {
    writer.write_all(format!("{line}\r\n").as_bytes()).await?;
    writer.flush().await
}

/// The channel a raw line is about; `None` for the account or the connection.
fn channel_of(raw: &str) -> Option<&str> {
    let mut words = raw.split(' ').filter(|w| !w.is_empty()).peekable();
    words.next_if(|w| w.starts_with('@'));
    words.next_if(|w| w.starts_with(':'));
    let _command = words.next()?;
    words.next()?.strip_prefix('#')
}

/// Whether Twitch refuses the login with this line: the access token expired,
/// was revoked, or belongs to another account.
fn is_login_refusal(raw: &str) -> bool {
    channel_of(raw).is_none()
        && matches!(
            handle_line(raw),
            Some(IrcEvent::Notice(text))
                if text.to_lowercase().contains("login authentication failed")
        )
}

/// Handles a received line: a server PING is answered on `writer`, other lines
/// go to the tabs they concern.
async fn on_line(
    raw: &str,
    writer: &mut (impl futures_lite::io::AsyncWrite + Unpin),
    channels: &Channels,
) {
    if let Some(rest) = raw.strip_prefix("PING ") {
        // A failed write shows up as a lost connection when reading.
        let _ = write_line(writer, &format!("PONG {rest}")).await;
    } else if let Some(event) = handle_line(raw) {
        channels.dispatch(channel_of(raw), &event);
    }
}

/// Notices when one connection of a session goes silent.
#[derive(Default)]
struct Heartbeat {
    /// Whether any data arrived since the last check.
    received: bool,
    /// Whether a PING was sent and nothing has arrived since.
    waiting_for_pong: bool,
}

/// What a check of a [`Heartbeat`] found.
enum Pulse {
    Alive,
    /// Nothing arrived since the last check: ask with a PING.
    Silent,
    /// The PING was not answered either.
    Dead,
}

impl Heartbeat {
    fn check(&mut self) -> Pulse {
        if std::mem::take(&mut self.received) {
            self.waiting_for_pong = false;
            Pulse::Alive
        } else if std::mem::replace(&mut self.waiting_for_pong, true) {
            Pulse::Dead
        } else {
            Pulse::Silent
        }
    }
}

/// Runs a session on two authenticated connections (see [`connect`]), checking
/// both for liveness every `ping_interval` and when the network `changes`.
async fn run_session<S>(
    read_stream: S,
    write_stream: S,
    channels: &mut Channels,
    commands: &async_channel::Receiver<IrcCommand>,
    changes: &async_channel::Receiver<online::Change>,
    ping_interval: Duration,
) -> SessionEnd
where
    S: futures_lite::io::AsyncRead + futures_lite::io::AsyncWrite + Unpin,
{
    let mut had_data = false;
    let streams = (read_stream, write_stream);
    serve(
        streams,
        channels,
        commands,
        changes,
        ping_interval,
        &mut had_data,
    )
    .await
    .unwrap_or_else(|e| SessionEnd::Lost {
        reason: e.to_string(),
        had_data,
    })
}

/// The work of [`run_session`]; fails when something cannot be sent. Sets
/// `had_data` once the server sent anything.
async fn serve<S>(
    (read_stream, write_stream): (S, S),
    channels: &mut Channels,
    commands: &async_channel::Receiver<IrcCommand>,
    changes: &async_channel::Receiver<online::Change>,
    ping_interval: Duration,
    had_data: &mut bool,
) -> std::io::Result<SessionEnd>
where
    S: futures_lite::io::AsyncRead + futures_lite::io::AsyncWrite + Unpin,
{
    let (read_half, mut read_write_half) = futures_lite::io::split(read_stream);
    let (write_read_half, mut write_half) = futures_lite::io::split(write_stream);

    let mut read_reader = BufReader::new(read_half);
    let mut write_reader = BufReader::new(write_read_half);
    // Filled with `read_until`, which keeps a partly received line here when
    // another branch of the race below wins; `read_line` would lose it.
    let mut read_buf = Vec::new();
    let mut write_buf = Vec::new();
    let mut read_heartbeat = Heartbeat::default();
    let mut write_heartbeat = Heartbeat::default();
    // A fixed time, so that other events do not put the check off.
    let mut next_tick = Instant::now() + ping_interval;
    loop {
        let now = Instant::now();
        while let Some(subscription) = channels.next_join(now) {
            write_line(
                &mut read_write_half,
                &format!("JOIN #{}", subscription.channel),
            )
            .await?;
            let _ = subscription.events.try_send(IrcEvent::Connected);
        }
        while let Some(channel) = channels.next_part(now) {
            write_line(&mut read_write_half, &format!("PART #{channel}")).await?;
        }
        let due = channels.next_due();

        enum Race {
            Read(std::io::Result<usize>),
            WriteRead(std::io::Result<usize>),
            Cmd(Result<IrcCommand, async_channel::RecvError>),
            ChannelsDue,
            NetworkChanged(online::Change),
            Tick,
        }

        let race = smol::future::or(
            async {
                let r = read_reader.read_until(b'\n', &mut read_buf).await;
                Race::Read(r)
            },
            smol::future::or(
                async {
                    let r = write_reader.read_until(b'\n', &mut write_buf).await;
                    Race::WriteRead(r)
                },
                smol::future::or(
                    async { Race::Cmd(commands.recv().await) },
                    smol::future::or(
                        async {
                            match due {
                                Some(at) => smol::Timer::at(at).await,
                                None => smol::future::pending().await,
                            };
                            Race::ChannelsDue
                        },
                        smol::future::or(
                            async {
                                match changes.recv().await {
                                    Ok(change) => Race::NetworkChanged(change),
                                    Err(_) => smol::future::pending().await,
                                }
                            },
                            async {
                                smol::Timer::at(next_tick).await;
                                Race::Tick
                            },
                        ),
                    ),
                ),
            ),
        )
        .await;

        match race {
            Race::Read(Ok(0)) => {
                return Ok(SessionEnd::Lost {
                    reason: "connection closed".into(),
                    had_data: *had_data,
                });
            }
            Race::Read(Ok(_)) => {
                read_heartbeat.received = true;
                *had_data = true;
                let raw = take_line(&mut read_buf);
                if is_login_refusal(&raw) {
                    return Ok(SessionEnd::TokenRejected);
                }
                on_line(&raw, &mut read_write_half, channels).await;
            }
            Race::Read(Err(e)) => {
                return Ok(SessionEnd::Lost {
                    reason: e.to_string(),
                    had_data: *had_data,
                });
            }
            Race::WriteRead(Ok(0)) => {
                return Ok(SessionEnd::Lost {
                    reason: "write connection closed".into(),
                    had_data: *had_data,
                });
            }
            Race::WriteRead(Ok(_)) => {
                write_heartbeat.received = true;
                let raw = take_line(&mut write_buf);
                if is_login_refusal(&raw) {
                    return Ok(SessionEnd::TokenRejected);
                }
                on_line(&raw, &mut write_half, channels).await;
            }
            Race::WriteRead(Err(e)) => {
                return Ok(SessionEnd::Lost {
                    reason: e.to_string(),
                    had_data: *had_data,
                });
            }
            Race::Cmd(Ok(IrcCommand::Join(subscription))) => channels.add(subscription),
            Race::Cmd(Ok(IrcCommand::Leave(id))) => channels.remove(id, Instant::now()),
            Race::Cmd(Ok(IrcCommand::Send {
                channel,
                text,
                reply_to,
            })) => {
                let tags = match reply_to {
                    Some(id) => format!("@reply-parent-msg-id={id} "),
                    None => String::new(),
                };
                let line = format!("{tags}PRIVMSG #{channel} :{}", sanitize(&text));
                if let Err(e) = write_line(&mut write_half, &line).await {
                    channels.not_sent(&channel, text);
                    return Err(e);
                }
            }
            // Already connected: nothing to skip.
            Race::Cmd(Ok(IrcCommand::Reconnect)) => {}
            Race::Cmd(Err(_)) => {
                let _ = write_half.close().await;
                return Ok(SessionEnd::Closed);
            }
            // Joined or left at the top of the loop.
            Race::ChannelsDue => {}
            Race::NetworkChanged(online::Change::Renew) => return Ok(SessionEnd::Renew),
            // The connections may be dead without the system knowing: the next
            // check comes soon and expects an answer.
            Race::NetworkChanged(online::Change::Check) => {
                write_line(&mut read_write_half, PING).await?;
                write_line(&mut write_half, PING).await?;
                for heartbeat in [&mut read_heartbeat, &mut write_heartbeat] {
                    *heartbeat = Heartbeat {
                        received: false,
                        waiting_for_pong: true,
                    };
                }
                next_tick = Instant::now() + CHECK_TIMEOUT;
            }
            Race::Tick => {
                next_tick = Instant::now() + ping_interval;
                match read_heartbeat.check() {
                    Pulse::Alive => {}
                    Pulse::Silent => write_line(&mut read_write_half, PING).await?,
                    Pulse::Dead => {
                        return Ok(SessionEnd::Lost {
                            reason: "connection timed out".into(),
                            had_data: *had_data,
                        });
                    }
                }
                match write_heartbeat.check() {
                    Pulse::Alive => {}
                    Pulse::Silent => write_line(&mut write_half, PING).await?,
                    Pulse::Dead => {
                        return Ok(SessionEnd::Lost {
                            reason: "write connection timed out".into(),
                            had_data: *had_data,
                        });
                    }
                }
            }
        }
    }
}

/// Takes the received line out of `buf`, without its line ending.
fn take_line(buf: &mut Vec<u8>) -> String {
    let line = String::from_utf8_lossy(buf).trim_end().to_string();
    buf.clear();
    line
}

fn rand_justinfan() -> u32 {
    let mut b = [0u8; 4];
    // Only picks a guest name, so zeros would do too.
    let _ = getrandom::fill(&mut b);
    u32::from_le_bytes(b) % 100_000_000
}

pub fn handle_line(raw: &str) -> Option<IrcEvent> {
    let mut rest = raw;

    let mut tags: HashMap<&str, &str> = HashMap::new();
    if let Some(t) = rest.strip_prefix('@') {
        let (tag_str, after) = t.split_once(' ')?;
        for pair in tag_str.split(';') {
            if let Some((k, v)) = pair.split_once('=') {
                tags.insert(k, v);
            } else {
                tags.insert(pair, "");
            }
        }
        rest = after.trim_start();
    }

    let mut prefix = "";
    if let Some(p) = rest.strip_prefix(':') {
        let (pfx, after) = p.split_once(' ')?;
        prefix = pfx;
        rest = after.trim_start();
    }

    let mut parts = rest.splitn(2, ' ');
    let command = parts.next()?;
    let rest = parts.next().unwrap_or("").trim_start();

    match command {
        "PRIVMSG" => private_message(prefix, &tags, rest).map(IrcEvent::Message),
        // `WHISPER <our login> :<text>`
        "WHISPER" => private_message(prefix, &tags, rest).map(IrcEvent::Whisper),
        "CLEARMSG" => {
            let msg_id = tags.get("target-msg-id").copied().unwrap_or("").to_string();
            if msg_id.is_empty() {
                None
            } else {
                Some(IrcEvent::ClearMsg {
                    msg_id,
                    ts: event_ts(&tags),
                })
            }
        }
        "CLEARCHAT" => {
            // `CLEARCHAT #channel :username` for a ban/timeout;
            // `CLEARCHAT #channel` (no trailing user) for a full chat clear.
            let user = rest
                .split_once(' ')
                .map(|(_, after)| after.trim_start().trim_start_matches(':').trim());
            let Some(user) = user.filter(|u| !u.is_empty()) else {
                return Some(IrcEvent::ClearAll {
                    ts: event_ts(&tags),
                });
            };
            let user_id = tags
                .get("target-user-id")
                .copied()
                .unwrap_or("")
                .to_string();
            let duration = tags.get("ban-duration").and_then(|v| v.parse::<u64>().ok());
            Some(IrcEvent::ClearChat {
                login: user.to_string(),
                user_id,
                duration,
                ts: event_ts(&tags),
            })
        }
        "USERNOTICE" => {
            let msg_id = tags.get("msg-id").copied().unwrap_or("");
            let shared =
                msg_id == "sharedchatnotice" && tags.get("source-msg-id") == Some(&"announcement");
            if msg_id != "announcement" && !shared {
                return user_notice(msg_id, prefix, &tags, rest).map(IrcEvent::UserNotice);
            }
            let color = tags.get("msg-param-color").filter(|c| !c.is_empty());
            Some(IrcEvent::Announcement(Announcement {
                message: notice_message(prefix, &tags, rest)?,
                color: color.unwrap_or(&"PRIMARY").to_string(),
            }))
        }
        "NOTICE" => {
            let text = rest
                .split_once(' ')
                .map(|(_, after)| after.trim_start().trim_start_matches(':').to_string())
                .unwrap_or_default();
            (!text.is_empty()).then_some(IrcEvent::Notice(text))
        }
        "ROOMSTATE" => tags
            .get("room-id")
            .filter(|id| !id.is_empty())
            .map(|id| IrcEvent::ChannelId(id.to_string())),
        "USERSTATE" | "GLOBALUSERSTATE" => Some(IrcEvent::SelfState {
            color: tags
                .get("color")
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string()),
            badges: (command == "USERSTATE")
                .then(|| parse_badges(tags.get("badges").copied().unwrap_or(""))),
            subscriber: (command == "USERSTATE")
                .then(|| tags.get("subscriber").is_some_and(|v| *v == "1")),
            emote_sets: tags.get("emote-sets").map(|list| {
                list.split(',')
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect()
            }),
        }),
        _ => None,
    }
}

fn private_message(prefix: &str, tags: &HashMap<&str, &str>, rest: &str) -> Option<ChatMessage> {
    // `PRIVMSG <channel> :<text>`: the leading `:` on the trailing parameter
    // is optional when the text contains no spaces (recent-messages lines
    // sometimes omit it).
    let (_chan, after) = rest.split_once(' ')?;
    let text = after.strip_prefix(':').unwrap_or(after);
    // `/me` actions arrive as a CTCP ACTION: `\x01ACTION text\x01`.
    let (text, action) = match text
        .strip_prefix("\u{1}ACTION ")
        .and_then(|t| t.strip_suffix('\u{1}'))
    {
        Some(inner) => (inner, true),
        None => (text, false),
    };
    let nick = prefix.split('!').next().unwrap_or("unknown").to_string();
    let display_name = tags
        .get("display-name")
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .unwrap_or_else(|| nick.clone());
    let color = tags
        .get("color")
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string());
    let badges = parse_badges(tags.get("badges").copied().unwrap_or(""));
    let emotes = parse_emotes(tags.get("emotes").copied().unwrap_or(""));
    let id = tags.get("id").copied().unwrap_or("").to_string();
    let ts = tags
        .get("tmi-sent-ts")
        .or_else(|| tags.get("rm-received-ts"))
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let reply = parse_reply(tags);
    let first_msg = tags.get("first-msg").is_some_and(|v| *v == "1");
    let user_id = tags.get("user-id").copied().unwrap_or("").to_string();
    Some(ChatMessage {
        id,
        ts,
        login: nick,
        user_id,
        display_name,
        color,
        text: text.to_string(),
        badges,
        emotes,
        reply,
        first_msg,
        action,
    })
}

/// The message of a `USERNOTICE <channel> [:][text]`.
fn notice_message(prefix: &str, tags: &HashMap<&str, &str>, rest: &str) -> Option<ChatMessage> {
    let tag = |key: &str| tags.get(key).copied().filter(|v| !v.is_empty());
    // Without text there is no space.
    let mut message = if rest.contains(' ') {
        private_message(prefix, tags, rest)?
    } else {
        private_message(prefix, tags, &format!("{rest} "))?
    };
    // The prefix is the server; the user is in the tags.
    message.login = tag("login").unwrap_or_default().to_string();
    message.display_name = tag("display-name").map_or_else(|| message.login.clone(), unescape_tag);
    Some(message)
}

/// Parses the `USERNOTICE` kinds shown in chat (announcements aside).
fn user_notice(
    msg_id: &str,
    prefix: &str,
    tags: &HashMap<&str, &str>,
    rest: &str,
) -> Option<UserNotice> {
    if !matches!(
        msg_id,
        "sub"
            | "resub"
            | "subgift"
            | "anonsubgift"
            | "submysterygift"
            | "anonsubmysterygift"
            | "giftpaidupgrade"
            | "anongiftpaidupgrade"
            | "primepaidupgrade"
            | "standardpayforward"
            | "communitypayforward"
            | "raid"
            | "viewermilestone"
    ) {
        return None;
    }
    let tag = |key: &str| tags.get(key).copied().filter(|v| !v.is_empty());
    let system_msg = unescape_tag(tag("system-msg")?).trim().to_string();
    if system_msg.is_empty() {
        return None;
    }
    Some(UserNotice {
        message: notice_message(prefix, tags, rest)?,
        system_msg,
        msg_id: msg_id.to_string(),
        community_gift_id: tag("msg-param-community-gift-id").map(str::to_string),
        recipient: tag("msg-param-recipient-user-name").map(str::to_string),
    })
}

/// Extracts the Twitch reply tags of a message.
fn parse_reply(tags: &HashMap<&str, &str>) -> Option<ReplyInfo> {
    let parent_id = tags.get("reply-parent-msg-id").filter(|s| !s.is_empty())?;
    let tag = |key: &str| tags.get(key).map(|v| unescape_tag(v)).unwrap_or_default();
    let parent_display_name = match tag("reply-parent-display-name") {
        name if name.is_empty() => tag("reply-parent-user-login"),
        name => name,
    };
    let thread_parent_id = match tag("reply-thread-parent-msg-id") {
        id if id.is_empty() => parent_id.to_string(),
        id => id,
    };
    Some(ReplyInfo {
        thread_parent_id,
        parent_display_name,
        parent_login: tag("reply-parent-user-login"),
        parent_body: tag("reply-parent-msg-body"),
    })
}

/// Unescapes an IRCv3 tag value (Twitch escapes spaces, `;`, `\`, CR and LF).
fn unescape_tag(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    let mut chars = v.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some(':') => out.push(';'),
            Some('s') => out.push(' '),
            Some('\\') => out.push('\\'),
            Some('r') => out.push('\r'),
            Some('n') => out.push('\n'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

/// The event time of a line: `tmi-sent-ts`, falling back to the
/// recent-messages receive time.
fn event_ts(tags: &HashMap<&str, &str>) -> u64 {
    tags.get("tmi-sent-ts")
        .or_else(|| tags.get("rm-received-ts"))
        .and_then(|v| v.parse().ok())
        .unwrap_or(0)
}

fn parse_badges(s: &str) -> Vec<(String, String)> {
    s.split(',')
        .filter(|b| !b.is_empty())
        .filter_map(|b| {
            b.split_once('/')
                .map(|(k, v)| (k.to_string(), v.to_string()))
        })
        .collect()
}

fn parse_emotes(s: &str) -> Vec<(String, Vec<(usize, usize)>)> {
    // "25:0-4,6-10/1902:12-13"
    s.split('/')
        .filter(|e| !e.is_empty())
        .filter_map(|e| {
            let (id, ranges) = e.split_once(':')?;
            let ranges: Vec<(usize, usize)> = ranges
                .split(',')
                .filter_map(|r| {
                    let (a, b) = r.split_once('-')?;
                    Some((a.parse().ok()?, b.parse().ok()?))
                })
                .collect();
            Some((id.to_string(), ranges))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_whisper_tells_its_emotes() {
        let raw = "@badges=;color=#FF0000;display-name=Bob;emotes=emotesv2_ab:3-7,9-13;message-id=4;thread-id=5_7;user-id=7 :bob!bob@bob.tmi.twitch.tv WHISPER me :hi catHi catHi";
        assert_eq!(channel_of(raw), None);
        match handle_line(raw) {
            Some(IrcEvent::Whisper(whisper)) => {
                assert_eq!(whisper.user_id, "7");
                assert_eq!(whisper.text, "hi catHi catHi");
                let places = vec![(3, 7), (9, 13)];
                assert_eq!(whisper.emotes, [("emotesv2_ab".to_string(), places)]);
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }

    #[test]
    fn parses_ctcp_action() {
        let raw = "@display-name=Bob;id=act :bob!bob@bob.tmi.twitch.tv PRIVMSG #chan :\u{1}ACTION waves\u{1}";
        match handle_line(raw) {
            Some(IrcEvent::Message(msg)) => {
                assert!(msg.action);
                assert_eq!(msg.text, "waves");
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    fn notice(raw: &str) -> UserNotice {
        match handle_line(raw) {
            Some(IrcEvent::UserNotice(notice)) => notice,
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn parses_resub_with_text() {
        let n = notice(
            "@msg-id=resub;id=r1;login=bob;display-name=Bob;tmi-sent-ts=7;system-msg=Bob\\ssubscribed\\sfor\\s3\\smonths! :tmi.twitch.tv USERNOTICE #chan :still here",
        );
        assert_eq!(n.system_msg, "Bob subscribed for 3 months!");
        assert_eq!(n.message.id, "r1");
        assert_eq!(n.message.ts, 7);
        assert_eq!(n.message.login, "bob");
        assert_eq!(n.message.display_name, "Bob");
        assert_eq!(n.message.text, "still here");
    }

    #[test]
    fn parses_raid_without_text() {
        let n = notice(
            "@msg-id=raid;id=r2;login=bob;display-name=Bob;system-msg=5\\sraiders\\sfrom\\sBob! :tmi.twitch.tv USERNOTICE #chan",
        );
        assert_eq!(n.system_msg, "5 raiders from Bob!");
        assert_eq!(n.message.login, "bob");
        assert_eq!(n.message.text, "");
    }

    #[test]
    fn parses_watch_streak_and_gift() {
        let n = notice(
            "@msg-id=viewermilestone;msg-param-category=watch-streak;login=bob;system-msg=Bob\\swatched\\s3\\sstreams :tmi.twitch.tv USERNOTICE #chan :hi",
        );
        assert_eq!(n.msg_id, "viewermilestone");
        assert_eq!(n.message.text, "hi");
        let n = notice(
            "@msg-id=subgift;login=bob;msg-param-community-gift-id=42;msg-param-recipient-user-name=amy;system-msg=Bob\\sgifted\\sa\\ssub :tmi.twitch.tv USERNOTICE #chan",
        );
        assert_eq!(n.community_gift_id.as_deref(), Some("42"));
        assert_eq!(n.recipient.as_deref(), Some("amy"));
    }

    #[test]
    fn parses_announcement_usernotice() {
        let raw = "@msg-id=announcement;msg-param-color=BLUE;id=abc-1;display-name=KindlyCat;login=kindlycat;user-id=77;tmi-sent-ts=5;color=#B0FFA8 :tmi.twitch.tv USERNOTICE #kindly_kitten :hello all";
        match handle_line(raw) {
            Some(IrcEvent::Announcement(a)) => {
                assert_eq!(a.color, "BLUE");
                let message = a.message;
                assert_eq!(message.id, "abc-1");
                assert_eq!(message.ts, 5);
                assert_eq!(message.login, "kindlycat");
                assert_eq!(message.user_id, "77");
                assert_eq!(message.display_name, "KindlyCat");
                assert_eq!(message.color.as_deref(), Some("#B0FFA8"));
                assert_eq!(message.text, "hello all");
            }
            other => panic!("unexpected: {other:?}"),
        }
        // Not an announcement, and no `system-msg` to show: ignored.
        let raw = "@msg-id=sub :tmi.twitch.tv USERNOTICE #kindly_kitten :hi";
        assert!(handle_line(raw).is_none());
        // Announcement without text (empty trailing parameter).
        let raw = "@msg-id=announcement;id=abc-2 :tmi.twitch.tv USERNOTICE #kindly_kitten ";
        match handle_line(raw) {
            Some(IrcEvent::Announcement(a)) => {
                assert_eq!(a.color, "PRIMARY");
                assert_eq!(a.message.text, "");
            }
            other => panic!("unexpected: {other:?}"),
        }
        // From a channel that this one shares its chat with.
        let raw = "@msg-id=sharedchatnotice;source-msg-id=announcement;msg-param-color=GREEN;id=abc-3;login=bob :tmi.twitch.tv USERNOTICE #kindly_kitten :hello both";
        match handle_line(raw) {
            Some(IrcEvent::Announcement(a)) => {
                assert_eq!(a.color, "GREEN");
                assert_eq!(a.message.text, "hello both");
            }
            other => panic!("unexpected: {other:?}"),
        }
        let raw = "@msg-id=sharedchatnotice;source-msg-id=raid;system-msg=x :tmi.twitch.tv USERNOTICE #kindly_kitten";
        assert!(handle_line(raw).is_none());
    }

    #[test]
    fn parses_userstate_subscriber_and_emote_sets() {
        let raw = "@color=#B0FFA8;subscriber=1;emote-sets=0,42,4206;badges=moderator/1 :tmi.twitch.tv USERSTATE #chan";
        match handle_line(raw) {
            Some(IrcEvent::SelfState {
                subscriber,
                emote_sets,
                badges,
                ..
            }) => {
                assert_eq!(subscriber, Some(true));
                assert_eq!(
                    emote_sets,
                    Some(vec!["0".to_string(), "42".to_string(), "4206".to_string()])
                );
                assert_eq!(
                    badges,
                    Some(vec![("moderator".to_string(), "1".to_string())])
                );
            }
            other => panic!("unexpected: {other:?}"),
        }
        // GLOBALUSERSTATE has no channel-specific subscriber flag.
        let raw = "@color=;emote-sets=0,42 :tmi.twitch.tv GLOBALUSERSTATE";
        match handle_line(raw) {
            Some(IrcEvent::SelfState {
                subscriber,
                emote_sets,
                badges,
                ..
            }) => {
                assert_eq!(subscriber, None);
                assert_eq!(emote_sets, Some(vec!["0".to_string(), "42".to_string()]));
                assert_eq!(badges, None);
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn avoids_duplicate_message() {
        // Multi-word: the first space is doubled.
        assert_eq!(
            avoid_duplicate("hello world", "hello world", true),
            "hello  world"
        );
        // Single word: the invisible suffix is appended.
        assert_eq!(avoid_duplicate("hello", "hello", true), "hello \u{034f}");
        // The setting off leaves the message alone.
        assert_eq!(avoid_duplicate("hello", "hello", false), "hello");
        // A different message is never changed.
        assert_eq!(avoid_duplicate("hello", "other", true), "hello");
        // A command: Twitch strips the command char and the space after the
        // command name, so the space to double is the next one.
        assert_eq!(
            avoid_duplicate("/me waves now", "/me waves now", true),
            "/me waves  now"
        );
        // A command with no second space falls back to the suffix.
        assert_eq!(
            avoid_duplicate("/me waves", "/me waves", true),
            "/me waves \u{034f}"
        );
    }

    #[test]
    fn parses_privmsg_with_colon() {
        let raw = "@display-name=Bob;id=def :bob!bob@bob.tmi.twitch.tv PRIVMSG #chan :hello world";
        match handle_line(raw) {
            Some(IrcEvent::Message(msg)) => assert_eq!(msg.text, "hello world"),
            other => panic!("unexpected: {other:?}"),
        }
    }
}

#[cfg(test)]
mod clear_tests {
    use super::*;

    #[test]
    fn parses_clearmsg() {
        let raw = "@login=baduser;room-id=1;target-msg-id=abc-123;tmi-sent-ts=1 :tmi.twitch.tv CLEARMSG #chan :some text";
        match handle_line(raw) {
            Some(IrcEvent::ClearMsg { msg_id, ts }) => {
                assert_eq!(msg_id, "abc-123");
                assert_eq!(ts, 1);
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn the_room_state_tells_the_channel_id() {
        let id = |raw| match handle_line(raw) {
            Some(IrcEvent::ChannelId(id)) => Some(id),
            _ => None,
        };
        let raw = "@emote-only=0;room-id=42;slow=0 :tmi.twitch.tv ROOMSTATE #chan";
        assert_eq!(id(raw).as_deref(), Some("42"));
        assert_eq!(id(":tmi.twitch.tv ROOMSTATE #chan"), None);
    }

    #[test]
    fn parses_clearchat_ban_and_timeout() {
        let raw = "@ban-duration=600;room-id=1;target-user-id=42;tmi-sent-ts=1 :tmi.twitch.tv CLEARCHAT #chan :baduser";
        match handle_line(raw) {
            Some(IrcEvent::ClearChat {
                login,
                user_id,
                duration,
                ..
            }) => {
                assert_eq!(login, "baduser");
                assert_eq!(user_id, "42");
                assert_eq!(duration, Some(600));
            }
            other => panic!("unexpected: {other:?}"),
        }
        // Permanent ban: no ban-duration tag.
        let raw = "@room-id=1;target-user-id=43 :tmi.twitch.tv CLEARCHAT #chan :baduser2";
        assert!(matches!(
            handle_line(raw),
            Some(IrcEvent::ClearChat { duration: None, .. })
        ));
        // Full chat clear (no user).
        let raw = "@room-id=1;tmi-sent-ts=5 :tmi.twitch.tv CLEARCHAT #chan";
        assert!(matches!(
            handle_line(raw),
            Some(IrcEvent::ClearAll { ts: 5 })
        ));
    }
}

#[cfg(test)]
mod connection_tests {
    use super::*;

    #[test]
    fn interrupted_read_keeps_the_partial_line() {
        smol::block_on(async {
            let (mut tx, rx) = socket_pair().await;
            let mut reader = BufReader::new(rx);
            let mut line = Vec::new();
            tx.write_all(b"hello ").await.unwrap();
            // The read loses the race while only half the line is there.
            let read = smol::future::or(
                async { reader.read_until(b'\n', &mut line).await.map(Some) },
                async {
                    smol::Timer::after(Duration::from_millis(100)).await;
                    Ok(None)
                },
            )
            .await;
            assert!(read.unwrap().is_none());
            tx.write_all("wörld\r\n".as_bytes()).await.unwrap();
            reader.read_until(b'\n', &mut line).await.unwrap();
            assert_eq!(take_line(&mut line), "hello wörld");
            assert!(line.is_empty());
        });
    }

    /// A connected pair of local sockets.
    async fn socket_pair() -> (smol::net::TcpStream, smol::net::TcpStream) {
        let listener = smol::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let tx = smol::net::TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        (tx, listener.accept().await.unwrap().0)
    }

    fn subscription(id: u64, channel: &str) -> (Subscription, async_channel::Receiver<IrcEvent>) {
        let (events, rx) = async_channel::unbounded();
        let channel = channel.to_string();
        let subscription = Subscription {
            id,
            channel,
            events,
            joined: false,
        };
        (subscription, rx)
    }

    #[test]
    fn finds_the_channel_of_a_line() {
        let message = "@id=1;text=a#b :bob!bob@bob PRIVMSG #chan :hi #other";
        assert_eq!(channel_of(message), Some("chan"));
        assert_eq!(channel_of(":tmi.twitch.tv USERSTATE #chan"), Some("chan"));
        assert_eq!(
            channel_of("@color=#FFF :tmi.twitch.tv GLOBALUSERSTATE"),
            None
        );
        let notice = ":tmi.twitch.tv NOTICE * :Login authentication failed";
        assert_eq!(channel_of(notice), None);
    }

    #[test]
    fn joins_are_paced_and_a_quick_return_cancels_the_part() {
        let start = Instant::now();
        let mut channels = Channels::default();
        for id in 0..20 {
            channels.add(subscription(id, &format!("c{id}")).0);
        }
        let joined = std::iter::from_fn(|| channels.next_join(start).map(|_| ())).count();
        assert_eq!(joined, JOIN_LIMIT);
        assert_eq!(channels.next_due(), Some(start + JOIN_WINDOW));
        let later = start + JOIN_WINDOW;
        assert_eq!(channels.next_join(later).unwrap().channel, "c18");
        assert_eq!(channels.next_join(later).unwrap().channel, "c19");
        assert_eq!(channels.next_due(), None);

        channels.remove(0, later);
        channels.remove(1, later);
        channels.add(subscription(20, "c0").0);
        assert_eq!(channels.next_part(later), None);
        let parted = channels.next_part(later + PART_DELAY);
        assert_eq!(parted.as_deref(), Some("c1"));
        assert_eq!(channels.next_part(later + PART_DELAY), None);
    }

    #[test]
    fn one_session_serves_several_channels() {
        smol::block_on(async {
            let (read, server_read) = socket_pair().await;
            let (write, server_write) = socket_pair().await;
            let (tx, commands) = async_channel::unbounded();
            let session = smol::spawn(async move {
                run_session(
                    read,
                    write,
                    &mut Channels::default(),
                    &commands,
                    &online::changes(),
                    PING_INTERVAL,
                )
                .await
            });
            let (one, one_events) = subscription(1, "one");
            let (two, two_events) = subscription(2, "two");
            tx.try_send(IrcCommand::Join(one)).unwrap();
            tx.try_send(IrcCommand::Join(two)).unwrap();

            let mut server = BufReader::new(server_read);
            let mut line = Vec::new();
            for expected in ["JOIN #one", "JOIN #two"] {
                server.read_until(b'\n', &mut line).await.unwrap();
                assert_eq!(take_line(&mut line), expected);
            }
            for events in [&one_events, &two_events] {
                assert!(matches!(events.recv().await, Ok(IrcEvent::Connected)));
            }

            // A channel's message goes to its tab, a general notice to all.
            for raw in [
                ":bob!bob@bob PRIVMSG #two :hello",
                ":tmi.twitch.tv NOTICE * :everyone",
            ] {
                write_line(server.get_mut(), raw).await.unwrap();
            }
            match two_events.recv().await {
                Ok(IrcEvent::Message(m)) => assert_eq!(m.text, "hello"),
                other => panic!("unexpected: {other:?}"),
            }
            for events in [&one_events, &two_events] {
                assert!(matches!(events.recv().await, Ok(IrcEvent::Notice(_))));
            }

            // Sent on the other connection.
            tx.try_send(IrcCommand::Send {
                channel: "one".into(),
                text: "hi".into(),
                reply_to: Some("id".into()),
            })
            .unwrap();
            let mut sent = BufReader::new(server_write);
            sent.read_until(b'\n', &mut line).await.unwrap();
            assert_eq!(
                take_line(&mut line),
                "@reply-parent-msg-id=id PRIVMSG #one :hi"
            );

            // The last tab is gone.
            drop(tx);
            assert!(matches!(session.await, SessionEnd::Closed));
        });
    }

    /// Answers every PING on `stream`, like Twitch.
    async fn answer_pings(stream: smol::net::TcpStream) {
        let mut server = BufReader::new(stream);
        let mut line = Vec::new();
        while matches!(server.read_until(b'\n', &mut line).await, Ok(n) if n > 0) {
            if let Some(rest) = take_line(&mut line).strip_prefix("PING ") {
                let pong = format!(":tmi.twitch.tv PONG tmi.twitch.tv :{rest}");
                let _ = write_line(server.get_mut(), &pong).await;
            }
        }
    }

    /// Runs a session with a short ping interval while messages are typed all
    /// the time; `None` if it is still up after ten intervals.
    async fn session_while_typing(
        read: smol::net::TcpStream,
        write: smol::net::TcpStream,
    ) -> Option<SessionEnd> {
        const INTERVAL: Duration = Duration::from_millis(200);
        let (tx, commands) = async_channel::unbounded();
        let mut channels = Channels::default();
        let session = async {
            Some(
                run_session(
                    read,
                    write,
                    &mut channels,
                    &commands,
                    &online::changes(),
                    INTERVAL,
                )
                .await,
            )
        };
        let typing = async {
            let end = Instant::now() + INTERVAL * 10;
            while Instant::now() < end {
                let _ = tx.try_send(IrcCommand::Send {
                    channel: "one".into(),
                    text: "hi".into(),
                    reply_to: None,
                });
                smol::Timer::after(INTERVAL / 10).await;
            }
            None
        };
        smol::future::or(session, typing).await
    }

    #[test]
    fn a_silent_connection_is_noticed_while_typing() {
        smol::block_on(async {
            for (read_answers, write_answers, expected) in [
                (true, true, None),
                (false, true, Some("connection timed out")),
                (true, false, Some("write connection timed out")),
            ] {
                let (read, server_read) = socket_pair().await;
                let (write, server_write) = socket_pair().await;
                // A silent server keeps its socket open.
                let mut open = Vec::new();
                let mut tasks = Vec::new();
                for (server, answers) in
                    [(server_read, read_answers), (server_write, write_answers)]
                {
                    if answers {
                        tasks.push(smol::spawn(answer_pings(server)));
                    } else {
                        open.push(server);
                    }
                }
                let end = session_while_typing(read, write).await;
                match (&end, expected) {
                    (None, None) => {}
                    (Some(SessionEnd::Lost { reason, .. }), Some(expected)) => {
                        assert_eq!(reason, expected)
                    }
                    _ => panic!("expected {expected:?}, got {end:?}"),
                }
            }
        });
    }

    #[test]
    fn a_network_change_uncovers_a_dead_connection() {
        smol::block_on(async {
            for answers in [true, false] {
                let (read, server_read) = socket_pair().await;
                let (write, server_write) = socket_pair().await;
                let servers = async {
                    if answers {
                        futures::join!(answer_pings(server_read), answer_pings(server_write));
                    }
                    smol::future::pending().await
                };
                let (_tx, commands) = async_channel::unbounded();
                let (change, changes) = async_channel::unbounded();
                change.try_send(online::Change::Check).unwrap();
                let mut channels = Channels::default();
                // Without the change nothing would be checked for an hour.
                let interval = Duration::from_secs(3600);
                let session = async {
                    Some(
                        run_session(read, write, &mut channels, &commands, &changes, interval)
                            .await,
                    )
                };
                let time_is_up = async {
                    smol::Timer::after(CHECK_TIMEOUT + Duration::from_secs(1)).await;
                    None
                };
                let end = smol::future::or(smol::future::or(session, servers), time_is_up).await;
                assert_eq!(end.is_none(), answers, "{end:?}");
            }
        });
    }

    #[test]
    fn a_session_is_renewed_without_a_check() {
        smol::block_on(async {
            let (read, _server_read) = socket_pair().await;
            let (write, _server_write) = socket_pair().await;
            let (_tx, commands) = async_channel::unbounded();
            let (change, changes) = async_channel::unbounded();
            change.try_send(online::Change::Renew).unwrap();
            let mut channels = Channels::default();
            let interval = Duration::from_secs(3600);
            let end = run_session(read, write, &mut channels, &commands, &changes, interval).await;
            assert!(matches!(end, SessionEnd::Renew), "{end:?}");
        });
    }

    /// Receives a line, but cannot send any.
    struct OnlyReads(&'static [u8]);

    impl futures_lite::io::AsyncRead for OnlyReads {
        fn poll_read(
            mut self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
            buf: &mut [u8],
        ) -> std::task::Poll<std::io::Result<usize>> {
            if self.0.is_empty() {
                return std::task::Poll::Pending;
            }
            std::task::Poll::Ready(std::io::Read::read(&mut self.0, buf))
        }
    }

    impl futures_lite::io::AsyncWrite for OnlyReads {
        fn poll_write(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
            _: &[u8],
        ) -> std::task::Poll<std::io::Result<usize>> {
            std::task::Poll::Ready(Err(std::io::ErrorKind::BrokenPipe.into()))
        }

        fn poll_flush(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Ready(Ok(()))
        }

        fn poll_close(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Ready(Ok(()))
        }
    }

    #[test]
    fn a_failed_write_does_not_hide_that_the_server_answered() {
        for (received, answered) in [(&b":tmi.twitch.tv 001 a :hi\r\n"[..], true), (b"", false)] {
            let (_tx, commands) = async_channel::unbounded();
            let end = smol::block_on(run_session(
                OnlyReads(received),
                OnlyReads(b""),
                &mut Channels::default(),
                &commands,
                &online::changes(),
                Duration::from_millis(50),
            ));
            assert!(
                matches!(end, SessionEnd::Lost { had_data, .. } if had_data == answered),
                "{end:?}"
            );
        }
    }

    #[test]
    fn a_refused_login_ends_the_session_without_a_chat_line() {
        smol::block_on(async {
            // Twitch answers on both connections; either may come first.
            for refuse_reading in [true, false] {
                let (read, mut server_read) = socket_pair().await;
                let (write, mut server_write) = socket_pair().await;
                let (_tx, commands) = async_channel::unbounded();
                let (one, events) = subscription(1, "one");
                let mut channels = Channels::default();
                channels.add(one);
                let server = if refuse_reading {
                    &mut server_read
                } else {
                    &mut server_write
                };
                let notice = ":tmi.twitch.tv NOTICE * :Login authentication failed";
                write_line(server, notice).await.unwrap();

                let end = run_session(
                    read,
                    write,
                    &mut channels,
                    &commands,
                    &online::changes(),
                    PING_INTERVAL,
                )
                .await;
                assert!(matches!(end, SessionEnd::TokenRejected), "{end:?}");
                while let Ok(event) = events.try_recv() {
                    assert!(!matches!(event, IrcEvent::Notice(_)), "{event:?}");
                }
            }
        });
    }

    #[test]
    fn only_the_servers_login_notice_is_a_refusal() {
        for raw in [
            ":bob!bob@bob PRIVMSG #chan :Login authentication failed",
            ":tmi.twitch.tv NOTICE #chan :Login authentication failed",
            ":tmi.twitch.tv NOTICE * :something else",
        ] {
            assert!(!is_login_refusal(raw), "{raw}");
        }
    }

    #[test]
    fn an_expired_token_is_reported_instead_of_sent() {
        smol::block_on(async {
            let tokens = Tokens {
                access_token: "old".into(),
                refresh_token: None,
                expires_at: 0,
                scopes: Vec::new(),
                sign_in: 0,
            };
            let (tx, commands) = async_channel::unbounded();
            let (one, events) = subscription(1, "one");
            tx.try_send(IrcCommand::Join(one)).unwrap();
            tx.try_send(IrcCommand::Send {
                channel: "one".into(),
                text: "typed early".into(),
                reply_to: None,
            })
            .unwrap();
            let connection =
                smol::spawn(connection_loop(Some(tokens), Some("me".into()), commands));
            // A message that cannot be sent is given back.
            match events.recv().await {
                Ok(IrcEvent::Unsent(text)) => assert_eq!(text, "typed early"),
                other => panic!("unexpected: {other:?}"),
            }
            // Again on every attempt, so that a failed refresh is retried.
            for _ in 0..2 {
                match events.recv().await {
                    Ok(IrcEvent::Disconnected(reason)) => {
                        assert_eq!(reason, "refreshing credentials")
                    }
                    other => panic!("unexpected: {other:?}"),
                }
                match events.recv().await {
                    Ok(IrcEvent::TokenRejected(token)) => assert_eq!(token, "old"),
                    other => panic!("unexpected: {other:?}"),
                }
                let _ = tx.try_send(IrcCommand::Reconnect);
            }
            drop(tx);
            connection.await;
        });
    }

    /// Needs the network: `cargo test -- --ignored`.
    #[test]
    #[ignore]
    fn connects_to_twitch_over_tls() {
        async fn connected(client: &IrcClient) -> bool {
            smol::future::or(
                async { matches!(client.events.recv().await, Ok(IrcEvent::Connected)) },
                async {
                    smol::Timer::after(Duration::from_secs(10)).await;
                    false
                },
            )
            .await
        }
        smol::block_on(async {
            let started = Instant::now();
            let one = IrcClient::connect("twitch".into(), None, None);
            assert!(connected(&one).await);
            println!("first tab: {:?}", started.elapsed());
            let started = Instant::now();
            let two = IrcClient::connect("twitchdev".into(), None, None);
            assert!(Arc::ptr_eq(&one.connection, &two.connection));
            assert!(connected(&two).await);
            println!("second tab: {:?}", started.elapsed());
            // Twitch accepted it: nothing drops the connection.
            smol::Timer::after(Duration::from_secs(2)).await;
            while let Ok(event) = one.events.try_recv() {
                assert!(!matches!(event, IrcEvent::Disconnected(_)), "{event:?}");
            }
        });
    }
}
