//! WebSocket client shared by the event connections (EventSub, 7TV, Hermes).

use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

use async_channel::Receiver;
use tungstenite::client::{IntoClientRequest, uri_mode};
use tungstenite::stream::{MaybeTlsStream, Mode};
use tungstenite::{Error, Message};

use super::online;

/// How long the server may take to accept the connection, and then to answer
/// each step of the handshake.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// How long the server may take to answer when the connection is checked after
/// the network changed.
const CHECK_TIMEOUT: Duration = Duration::from_secs(5);

/// A connection up for at least this long was fine: when it is lost, the next
/// attempts start again with short waits.
const STABLE_SESSION: Duration = Duration::from_secs(60);

pub struct Connection {
    ws: tungstenite::WebSocket<MaybeTlsStream<TcpStream>>,
    /// The connection's TCP stream, to wait for data without blocking.
    tcp: smol::Async<TcpStream>,
    /// How long the server may stay silent.
    silence_limit: Duration,
    /// When the server has been silent for too long.
    deadline: Instant,
    changes: Receiver<online::Change>,
}

/// Opens a WebSocket; `None` when that fails or the server stops answering.
pub async fn connect(url: &str) -> Option<Connection> {
    connect_within(url, CONNECT_TIMEOUT).await
}

async fn connect_within(url: &str, timeout: Duration) -> Option<Connection> {
    let url = url.to_string();
    let changes = online::changes();
    let ws = smol::unblock(move || open(&url, timeout)).await?;
    let tcp = match ws.get_ref() {
        MaybeTlsStream::Plain(stream) => stream,
        MaybeTlsStream::Rustls(stream) => &stream.sock,
        _ => return None,
    };
    // Both share one non-blocking mode.
    let tcp = smol::Async::new(tcp.try_clone().ok()?).ok()?;
    Some(Connection {
        ws,
        tcp,
        silence_limit: timeout,
        deadline: Instant::now() + timeout,
        changes,
    })
}

/// `tungstenite::connect` has no timeouts, so the TCP stream is opened here.
fn open(url: &str, timeout: Duration) -> Option<tungstenite::WebSocket<MaybeTlsStream<TcpStream>>> {
    let request = url.into_client_request().ok()?;
    let uri = request.uri();
    let default_port = match uri_mode(uri).ok()? {
        Mode::Plain => 80,
        Mode::Tls => 443,
    };
    // An IPv6 address is in brackets in a URL.
    let host = uri.host()?.trim_matches(['[', ']']);
    let stream = (host, uri.port_u16().unwrap_or(default_port))
        .to_socket_addrs()
        .ok()?
        .find_map(|addr| TcpStream::connect_timeout(&addr, timeout).ok())?;
    stream.set_nodelay(true).ok()?;
    stream.set_read_timeout(Some(timeout)).ok()?;
    stream.set_write_timeout(Some(timeout)).ok()?;
    let (ws, _response) = tungstenite::client_tls(request, stream).ok()?;
    Some(ws)
}

impl Connection {
    /// Changes how long the server may stay silent before the connection
    /// counts as lost. Until then it is as long as for connecting.
    pub fn set_silence_limit(&mut self, limit: Duration) {
        self.silence_limit = limit;
        self.deadline = Instant::now() + limit;
    }

    /// Waits for a message and parses it as JSON, skipping any that is not;
    /// `None` when the connection is lost. No message is lost when the wait is cancelled.
    pub async fn read_json(&mut self) -> Option<serde_json::Value> {
        enum Wake {
            Readable(std::io::Result<()>),
            Silent,
            NetworkChanged(online::Change),
        }
        loop {
            match self.ws.read() {
                Ok(message) => {
                    self.deadline = Instant::now() + self.silence_limit;
                    let parsed = match message {
                        Message::Text(text) => serde_json::from_str(&text),
                        Message::Binary(bytes) => serde_json::from_slice(&bytes),
                        Message::Close(_) => return None,
                        Message::Ping(_) | Message::Pong(_) | Message::Frame(_) => continue,
                    };
                    match parsed {
                        Ok(value) => return Some(value),
                        Err(_) => continue,
                    }
                }
                Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(_) => return None,
            }
            let wake = smol::future::or(
                async { Wake::Readable(self.tcp.readable().await) },
                smol::future::or(
                    async {
                        smol::Timer::at(self.deadline).await;
                        Wake::Silent
                    },
                    async {
                        match self.changes.recv().await {
                            Ok(change) => Wake::NetworkChanged(change),
                            Err(_) => smol::future::pending().await,
                        }
                    },
                ),
            )
            .await;
            match wake {
                Wake::Readable(Ok(())) => {}
                Wake::Readable(Err(_)) | Wake::Silent => return None,
                Wake::NetworkChanged(online::Change::Renew) => return None,
                // It may be dead without the system knowing: ask for an answer.
                Wake::NetworkChanged(online::Change::Check) => {
                    self.deadline = self.deadline.min(Instant::now() + CHECK_TIMEOUT);
                    if !self.send(Message::Ping(Default::default())).await {
                        return None;
                    }
                }
            }
        }
    }

    /// Returns whether the message was sent.
    pub async fn send_json(&mut self, value: &serde_json::Value) -> bool {
        self.send(Message::text(value.to_string())).await
    }

    async fn send(&mut self, message: Message) -> bool {
        let mut sent = self.ws.send(message);
        loop {
            match sent {
                Ok(()) => return true,
                // Kept by the WebSocket: only the rest has to be written.
                Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(_) => return false,
            }
            let writable = smol::future::or(async { self.tcp.writable().await.is_ok() }, async {
                smol::Timer::after(CHECK_TIMEOUT).await;
                false
            });
            if !writable.await {
                return false;
            }
            sent = self.ws.flush();
        }
    }
}

/// The waits between attempts to connect.
pub struct Backoff {
    delay: Duration,
    changes: Receiver<online::Change>,
}

impl Default for Backoff {
    fn default() -> Self {
        Self::new()
    }
}

impl Backoff {
    const MIN: Duration = Duration::from_secs(1);
    const MAX: Duration = Duration::from_secs(30);

    pub fn new() -> Self {
        Self {
            delay: Self::MIN,
            changes: online::changes(),
        }
    }

    pub fn reset(&mut self) {
        self.delay = Self::MIN;
    }

    /// Waits after a session that started at `started`: longer each time, but
    /// only until the network changes.
    pub async fn wait(&mut self, started: Instant) {
        if started.elapsed() >= STABLE_SESSION {
            self.reset();
        }
        if online::sleep(self.delay, &self.changes).await {
            self.reset();
        } else {
            self.delay = (self.delay * 2).min(Self::MAX);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    /// Runs `f`, failing if it hangs.
    fn finishes<T>(f: impl Future<Output = T>) -> T {
        smol::block_on(smol::future::or(f, async {
            smol::Timer::after(Duration::from_secs(10)).await;
            panic!("hangs")
        }))
    }

    type Server = tungstenite::WebSocket<TcpStream>;

    /// A connection to a server running `serve`.
    async fn connected(
        timeout: Duration,
        serve: impl FnOnce(Server) + Send + 'static,
    ) -> Connection {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("ws://{}/", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            serve(tungstenite::accept(listener.accept().unwrap().0).unwrap())
        });
        connect_within(&url, timeout).await.expect("connected")
    }

    #[test]
    fn gives_up_on_a_server_that_does_not_answer() {
        // Connections are accepted by the system, but nobody answers them.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        for scheme in ["ws", "wss"] {
            let url = format!("{scheme}://{addr}/");
            let ws = finishes(connect_within(&url, Duration::from_millis(100)));
            assert!(ws.is_none(), "{scheme}");
        }
    }

    #[test]
    fn gives_up_waiting_for_the_first_message() {
        finishes(async {
            let (done, wait) = std::sync::mpsc::channel::<()>();
            let mut ws = connected(Duration::from_millis(500), move |server| {
                let _ = wait.recv();
                drop(server);
            })
            .await;
            assert!(ws.read_json().await.is_none());
            drop(done);
        });
    }

    #[test]
    fn talks_to_a_server() {
        finishes(async {
            let mut ws = connected(CONNECT_TIMEOUT, |mut server| {
                while let Ok(message) = server.read() {
                    if message.is_text() {
                        std::thread::sleep(Duration::from_millis(50));
                        server.send(message).unwrap();
                    }
                }
            })
            .await;
            // Large enough to be sent and received in parts.
            for size in [1, 5_000_000] {
                let value = serde_json::json!({ "text": "a".repeat(size) });
                assert!(ws.send_json(&value).await);
                assert_eq!(ws.read_json().await, Some(value));
            }
        });
    }

    #[test]
    fn a_malformed_message_does_not_end_the_connection() {
        finishes(async {
            let mut ws = connected(CONNECT_TIMEOUT, |mut server| {
                server.send(Message::text("{\"cut\": ")).unwrap();
                server.send(Message::binary(vec![0xff, 0x00])).unwrap();
                server.send(Message::text("{\"n\": 1}")).unwrap();
                let _ = server.close(None);
                while server.read().is_ok() {}
            })
            .await;
            assert_eq!(ws.read_json().await, Some(serde_json::json!({ "n": 1 })));
            // A real end is still noticed.
            assert_eq!(ws.read_json().await, None);
        });
    }

    #[test]
    fn a_network_change_uncovers_a_dead_connection() {
        let lost_after_change = async |alive: bool| {
            let (done, wait) = std::sync::mpsc::channel::<()>();
            let mut ws = connected(Duration::from_secs(60), move |mut server| {
                // Reading answers pings.
                while alive && server.read().is_ok() {}
                let _ = wait.recv();
            })
            .await;
            let lost = smol::future::or(async { ws.read_json().await.is_none() }, async {
                online::announce();
                smol::Timer::after(CHECK_TIMEOUT + Duration::from_secs(1)).await;
                false
            })
            .await;
            drop(done);
            lost
        };
        finishes(async {
            let (alive, dead) = futures::join!(lost_after_change(true), lost_after_change(false));
            assert!(!alive && dead);
        });
    }

    #[test]
    #[ignore = "needs the network"]
    fn connects_to_the_event_servers() {
        for url in ["wss://eventsub.wss.twitch.tv/ws", "wss://events.7tv.io/v3"] {
            finishes(async {
                let mut ws = connect(url).await.unwrap_or_else(|| panic!("{url}"));
                assert!(ws.read_json().await.is_some(), "{url}");
            });
        }
    }
}
