//! Minimal Twitch IRC (IRCv3) client: connect, parse PRIVMSG, send messages.

use std::collections::HashMap;

use futures_lite::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

/// Twitch reply information attached to a message that is a reply.
#[derive(Debug, Clone, Default)]
pub struct ReplyInfo {
    /// The thread root (`reply-thread-parent-msg-id`), the parent itself when
    /// replying to the root.
    pub thread_parent_id: String,
    pub parent_display_name: String,
    /// Plain text of the replied-to message (`reply-parent-msg-body`).
    pub parent_body: String,
}

#[derive(Debug, Clone)]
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

/// An announcement: a `USERNOTICE` with `msg-id=announcement`.
#[derive(Debug, Clone)]
pub struct Announcement {
    pub id: String,
    pub ts: u64,
    pub login: String,
    pub display_name: String,
    pub color: Option<String>,
    pub badges: Vec<(String, String)>,
    pub emotes: Vec<(String, Vec<(usize, usize)>)>,
    /// The announcement text.
    pub text: String,
    /// `PRIMARY`, `BLUE`, `GREEN`, `ORANGE` or `PURPLE`.
    pub announcement_color: String,
}

#[derive(Debug)]
pub enum IrcEvent {
    Connected,
    Message(ChatMessage),
    /// A single message was deleted (`CLEARMSG`): the id of the deleted
    /// message (`target-msg-id`).
    ClearMsg {
        msg_id: String,
        ts: u64,
    },
    /// A server notice (`NOTICE`), e.g. the response to a chat command
    /// (`/ban`, `/timeout`, …) or an authentication error.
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
    /// Our own user's state (from USERSTATE / GLOBALUSERSTATE): the chat
    /// colour and badges Twitch would attach to our messages. `badges` is the
    /// channel-specific list from USERSTATE; `GLOBALUSERSTATE` carries only
    /// the account's global badges, so it leaves them `None`. `subscriber` is
    /// whether we are subscribed to the channel (USERSTATE only).
    /// `emote_sets` lists the emote sets our account can use (the emote set
    /// ids of every channel we are subscribed to, our own channel's, and the
    /// global/legacy Twitch sets); `None` when the tag is absent.
    /// An announcement sent with `/announce` (`USERNOTICE` with
    /// `msg-id=announcement`).
    Announcement(Announcement),
    SelfState {
        color: Option<String>,
        badges: Option<Vec<(String, String)>>,
        subscriber: Option<bool>,
        emote_sets: Option<Vec<String>>,
    },
    Disconnected(String),
}

#[derive(Debug)]
pub enum IrcCommand {
    /// Send a chat message, optionally as a reply to `reply_to` (a message id).
    Send {
        text: String,
        reply_to: Option<String>,
    },
    /// Skip the rest of the reconnect backoff.
    Reconnect,
    Close,
}

pub struct IrcClient {
    tx: async_channel::Sender<IrcCommand>,
    pub events: async_channel::Receiver<IrcEvent>,
}

impl IrcClient {
    pub fn connect(channel: String, token: Option<String>, login: Option<String>) -> Self {
        let (cmd_tx, cmd_rx) = async_channel::unbounded::<IrcCommand>();
        let (ev_tx, ev_rx) = async_channel::unbounded::<IrcEvent>();

        std::thread::spawn(move || {
            let _ = smol::block_on(connection_loop(channel, token, login, cmd_rx, ev_tx));
        });

        Self {
            tx: cmd_tx,
            events: ev_rx,
        }
    }

    pub fn send(&self, text: String) {
        let _ = self.tx.try_send(IrcCommand::Send {
            text,
            reply_to: None,
        });
    }

    /// Sends `text` as a reply to the message with id `reply_to`.
    pub fn send_reply(&self, text: String, reply_to: String) {
        let _ = self.tx.try_send(IrcCommand::Send {
            text,
            reply_to: Some(reply_to),
        });
    }

    /// Retries at once if the client is waiting to reconnect.
    pub fn reconnect(&self) {
        let _ = self.tx.try_send(IrcCommand::Reconnect);
    }

    pub fn close(&self) {
        let _ = self.tx.try_send(IrcCommand::Close);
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

/// How often the connection is checked for liveness (`PING` when idle).
const PING_INTERVAL: std::time::Duration = std::time::Duration::from_secs(5);

/// How a single connection session ended.
enum SessionEnd {
    /// The client was asked to close (`IrcCommand::Close`).
    Closed,
    /// The connection was lost or failed; reconnect.
    Lost { reason: String, had_data: bool },
}

/// Keeps a channel connected: runs session after session, reconnecting with
/// exponential backoff when the connection is lost, until the client is closed.
async fn connection_loop(
    channel: String,
    token: Option<String>,
    login: Option<String>,
    cmd_rx: async_channel::Receiver<IrcCommand>,
    ev_tx: async_channel::Sender<IrcEvent>,
) -> anyhow::Result<()> {
    let mut attempt = 0usize;
    loop {
        let end = match run_connection(
            &channel,
            token.as_deref(),
            login.as_deref(),
            &cmd_rx,
            &ev_tx,
        )
        .await
        {
            Ok(end) => end,
            Err(e) => SessionEnd::Lost {
                reason: e.to_string(),
                had_data: false,
            },
        };
        let (reason, had_data) = match end {
            SessionEnd::Closed => return Ok(()),
            SessionEnd::Lost { reason, had_data } => (reason, had_data),
        };
        if ev_tx.send(IrcEvent::Disconnected(reason)).await.is_err() {
            return Ok(());
        }
        // A session that received data (the server answered) resets the
        // backoff, so a later drop starts again at 1s.
        if had_data {
            attempt = 0;
        }
        let delay_ms = RECONNECT_DELAYS_MS[attempt.min(RECONNECT_DELAYS_MS.len() - 1)];
        attempt = attempt.saturating_add(1);
        // Wait out the backoff, but abort at once when the client is closed
        // (messages typed meanwhile are dropped).
        let closed = smol::future::or(
            async {
                smol::Timer::after(std::time::Duration::from_millis(delay_ms)).await;
                false
            },
            async {
                loop {
                    match cmd_rx.recv().await {
                        Ok(IrcCommand::Close) | Err(_) => return true,
                        Ok(IrcCommand::Reconnect) => return false,
                        Ok(IrcCommand::Send { .. }) => {}
                    }
                }
            },
        )
        .await;
        if closed {
            return Ok(());
        }
    }
}

/// Opens and authenticates an IRC connection. `join` adds the channel JOIN
/// (read connection); the write connection only authenticates so that Twitch
/// delivers the channel's messages (including our own) to the read one.
async fn open_connection(
    channel: &str,
    token: Option<&str>,
    login: Option<&str>,
    join: bool,
) -> anyhow::Result<smol::net::TcpStream> {
    let mut stream = smol::net::TcpStream::connect(("irc.chat.twitch.tv", 6667)).await?;
    let hello = match (token, login) {
        (Some(token), Some(login)) => format!(
            "CAP REQ :twitch.tv/tags twitch.tv/commands\r\nPASS oauth:{token}\r\nNICK {}\r\n{}",
            login.to_lowercase(),
            if join {
                format!("JOIN #{channel}\r\n")
            } else {
                String::new()
            }
        ),
        _ => format!(
            "CAP REQ :twitch.tv/tags twitch.tv/commands\r\nNICK justinfan{}\r\nPASS SCHMOOPIIE\r\n{}",
            rand_justinfan(),
            if join {
                format!("JOIN #{channel}\r\n")
            } else {
                String::new()
            }
        ),
    };
    {
        use futures_lite::io::AsyncWriteExt as _;
        stream.write_all(hello.as_bytes()).await?;
    }
    Ok(stream)
}

/// Handles a line read from `reader` (a server PING is answered on `writer`;
/// other lines go to `ev_tx`). Returns `false` when the event channel is gone.
async fn on_line(
    raw: &str,
    writer: &mut (impl futures_lite::io::AsyncWriteExt + Unpin),
    ev_tx: &async_channel::Sender<IrcEvent>,
) -> bool {
    if raw.is_empty() {
        return true;
    }
    if let Some(rest) = raw.strip_prefix("PING ") {
        let pong = format!("PONG {rest}\r\n");
        let _ = writer.write_all(pong.as_bytes()).await;
        return true;
    }
    if raw.contains(" PONG ") || raw.starts_with("PONG ") {
        return true;
    }
    if let Some(ev) = handle_line(raw) {
        return ev_tx.send(ev).await.is_ok();
    }
    true
}

async fn run_connection(
    channel: &str,
    token: Option<&str>,
    login: Option<&str>,
    cmd_rx: &async_channel::Receiver<IrcCommand>,
    ev_tx: &async_channel::Sender<IrcEvent>,
) -> anyhow::Result<SessionEnd> {
    // Two connections: the read connection joins the channel and receives
    // messages; the write connection only authenticates and sends. Twitch
    // broadcasts a message to the connections joined to the channel except
    // the one that sent it, so sending from a joined connection would never
    // show our own message.
    let read_stream = open_connection(channel, token, login, true).await?;
    let write_stream = open_connection(channel, token, login, false).await?;
    let (read_half, mut read_write_half) = futures_lite::io::split(read_stream);
    let (write_read_half, mut write_half) = futures_lite::io::split(write_stream);
    let _ = ev_tx.send(IrcEvent::Connected).await;

    let mut read_reader = BufReader::new(read_half);
    let mut write_reader = BufReader::new(write_read_half);
    let mut read_line = String::new();
    let mut write_line = String::new();
    // Heartbeat state: whether any data arrived on the read connection since
    // the last tick, and whether a PING was sent and its PONG is still
    // outstanding.
    let mut received_since_tick = false;
    let mut waiting_for_pong = false;
    let mut had_data = false;
    loop {
        enum Race {
            Read(std::io::Result<usize>),
            WriteRead(std::io::Result<usize>),
            Cmd(Result<IrcCommand, async_channel::RecvError>),
            Tick,
        }

        let race = smol::future::or(
            async {
                let r = read_reader.read_line(&mut read_line).await;
                Race::Read(r)
            },
            smol::future::or(
                async {
                    let r = write_reader.read_line(&mut write_line).await;
                    Race::WriteRead(r)
                },
                smol::future::or(async { Race::Cmd(cmd_rx.recv().await) }, async {
                    smol::Timer::after(PING_INTERVAL).await;
                    Race::Tick
                }),
            ),
        )
        .await;

        match race {
            Race::Read(Ok(0)) => {
                return Ok(SessionEnd::Lost {
                    reason: "connection closed".into(),
                    had_data,
                });
            }
            Race::Read(Ok(_)) => {
                received_since_tick = true;
                had_data = true;
                let raw = read_line.trim_end().to_string();
                read_line.clear();
                if !on_line(&raw, &mut read_write_half, ev_tx).await {
                    return Ok(SessionEnd::Closed);
                }
            }
            Race::Read(Err(e)) => {
                return Ok(SessionEnd::Lost {
                    reason: e.to_string(),
                    had_data,
                });
            }
            Race::WriteRead(Ok(0)) => {
                return Ok(SessionEnd::Lost {
                    reason: "write connection closed".into(),
                    had_data,
                });
            }
            Race::WriteRead(Ok(_)) => {
                let raw = write_line.trim_end().to_string();
                write_line.clear();
                if !on_line(&raw, &mut write_half, ev_tx).await {
                    return Ok(SessionEnd::Closed);
                }
            }
            Race::WriteRead(Err(e)) => {
                return Ok(SessionEnd::Lost {
                    reason: e.to_string(),
                    had_data,
                });
            }
            Race::Cmd(Ok(IrcCommand::Send { text, reply_to })) => {
                let out = match reply_to {
                    Some(id) => format!(
                        "@reply-parent-msg-id={id} PRIVMSG #{channel} :{}\r\n",
                        sanitize(&text)
                    ),
                    None => format!("PRIVMSG #{channel} :{}\r\n", sanitize(&text)),
                };
                write_half.write_all(out.as_bytes()).await?;
            }
            // Already connecting or connected: nothing to skip.
            Race::Cmd(Ok(IrcCommand::Reconnect)) => {}
            Race::Cmd(_) => {
                let _ = write_half.close().await;
                return Ok(SessionEnd::Closed);
            }
            Race::Tick => {
                // Heartbeat: if data arrived since the last tick the
                // connection is alive; otherwise PING, and if the PONG has
                // not arrived by the next tick treat the connection as dead.
                if received_since_tick {
                    received_since_tick = false;
                    waiting_for_pong = false;
                } else if waiting_for_pong {
                    return Ok(SessionEnd::Lost {
                        reason: "connection timed out".into(),
                        had_data,
                    });
                } else {
                    let ping = format!("PING purrly/{}\r\n", env!("CARGO_PKG_VERSION"));
                    read_write_half.write_all(ping.as_bytes()).await?;
                    waiting_for_pong = true;
                }
            }
        }
    }
}

fn rand_justinfan() -> u32 {
    let mut b = [0u8; 4];
    let from_urandom = std::fs::File::open("/dev/urandom").is_ok_and(|mut f| {
        use std::io::Read;
        f.read_exact(&mut b).is_ok()
    });
    if !from_urandom {
        // No /dev/urandom (Windows): use the process's random-hash seed.
        use sha2::Digest as _;
        let seed = format!(
            "{:?}{:?}",
            std::collections::hash_map::RandomState::new(),
            std::collections::hash_map::RandomState::new()
        );
        let digest = sha2::Sha256::digest(seed.as_bytes());
        b.copy_from_slice(&digest[..4]);
    }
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
            // `CLEARCHAT #channel` (no trailing user) for a full chat clear
            // (ignored: only per-user bans are shown).
            let user = rest
                .split_once(' ')
                .map(|(_, after)| after.trim_start().trim_start_matches(':').trim());
            let user = user.filter(|u| !u.is_empty())?;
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
            if tags.get("msg-id").copied() != Some("announcement") {
                return None;
            }
            // `USERNOTICE <channel> [:][text]`
            let (_chan, after) = rest.split_once(' ').unwrap_or((rest, ""));
            let text = after.strip_prefix(':').unwrap_or(after).to_string();
            let nick = prefix.split('!').next().unwrap_or("").to_string();
            let display_name = tags
                .get("display-name")
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string())
                .unwrap_or_else(|| nick.clone());
            let id = tags.get("id").copied().unwrap_or("").to_string();
            let login = tags
                .get("login")
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string())
                .unwrap_or_else(|| nick.to_lowercase());
            Some(IrcEvent::Announcement(Announcement {
                id,
                ts: event_ts(&tags),
                login,
                display_name,
                color: tags
                    .get("color")
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_string()),
                badges: parse_badges(tags.get("badges").copied().unwrap_or("")),
                emotes: parse_emotes(tags.get("emotes").copied().unwrap_or("")),
                text,
                announcement_color: tags
                    .get("msg-param-color")
                    .filter(|c| !c.is_empty())
                    .unwrap_or(&"PRIMARY")
                    .to_string(),
            }))
        }
        "NOTICE" => {
            let text = rest
                .split_once(' ')
                .map(|(_, after)| after.trim_start().trim_start_matches(':').to_string())
                .unwrap_or_default();
            (!text.is_empty()).then_some(IrcEvent::Notice(text))
        }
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

    #[test]
    fn parses_announcement_usernotice() {
        let raw = "@msg-id=announcement;msg-param-color=BLUE;id=abc-1;display-name=KindlyCat;login=kindlycat;tmi-sent-ts=5;color=#B0FFA8 :tmi.twitch.tv USERNOTICE #kindly_kitten :hello all";
        match handle_line(raw) {
            Some(IrcEvent::Announcement(a)) => {
                assert_eq!(a.id, "abc-1");
                assert_eq!(a.ts, 5);
                assert_eq!(a.login, "kindlycat");
                assert_eq!(a.display_name, "KindlyCat");
                assert_eq!(a.color.as_deref(), Some("#B0FFA8"));
                assert_eq!(a.announcement_color, "BLUE");
                assert_eq!(a.text, "hello all");
            }
            other => panic!("unexpected: {other:?}"),
        }
        // Not an announcement: ignored.
        let raw = "@msg-id=sub :tmi.twitch.tv USERNOTICE #kindly_kitten :hi";
        assert!(handle_line(raw).is_none());
        // Announcement without text (empty trailing parameter).
        let raw = "@msg-id=announcement;id=abc-2 :tmi.twitch.tv USERNOTICE #kindly_kitten ";
        match handle_line(raw) {
            Some(IrcEvent::Announcement(a)) => {
                assert_eq!(a.announcement_color, "PRIMARY");
                assert_eq!(a.text, "");
            }
            other => panic!("unexpected: {other:?}"),
        }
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
        // Full chat clear (no user): ignored.
        let raw = "@room-id=1 :tmi.twitch.tv CLEARCHAT #chan";
        assert!(handle_line(raw).is_none());
    }
}
