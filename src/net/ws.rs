//! Blocking WebSocket client shared by the event connections (EventSub, 7TV).

use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

use tungstenite::Message;
use tungstenite::client::{IntoClientRequest, uri_mode};
use tungstenite::stream::{MaybeTlsStream, Mode};

pub type Socket = tungstenite::WebSocket<MaybeTlsStream<TcpStream>>;

/// How long the server may take to accept the connection, and then to answer
/// each step of the handshake.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Opens a WebSocket; `None` when that fails or the server stops answering.
/// The timeout keeps applying to reads until [`set_read_timeout`] changes it,
/// so waiting for the server's first message is limited too.
pub fn connect(url: &str) -> Option<Socket> {
    connect_within(url, CONNECT_TIMEOUT)
}

/// `tungstenite::connect` has no timeouts, so the TCP stream is opened here.
fn connect_within(url: &str, timeout: Duration) -> Option<Socket> {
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

/// Reads one text message and parses it as JSON; `None` on error/timeout.
pub fn read_json(ws: &mut Socket) -> Option<serde_json::Value> {
    loop {
        match ws.read() {
            Ok(Message::Text(text)) => return serde_json::from_str(&text).ok(),
            Ok(Message::Binary(bytes)) => return serde_json::from_slice(&bytes).ok(),
            Ok(Message::Ping(_)) | Ok(Message::Pong(_)) | Ok(Message::Frame(_)) => continue,
            Ok(Message::Close(_)) => return None,
            Err(_) => return None,
        }
    }
}

/// Sets the read timeout on the WebSocket's underlying TCP stream.
pub fn set_read_timeout(ws: &mut Socket, timeout: Duration) {
    match ws.get_mut() {
        MaybeTlsStream::Plain(stream) => {
            let _ = stream.set_read_timeout(Some(timeout));
        }
        MaybeTlsStream::Rustls(stream) => {
            let _ = stream.sock.set_read_timeout(Some(timeout));
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::sync::mpsc;

    /// Runs `f` on a thread, failing if it hangs.
    fn finishes<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || tx.send(f()));
        rx.recv_timeout(Duration::from_secs(10)).expect("hangs")
    }

    #[test]
    fn gives_up_on_a_server_that_does_not_answer() {
        // Connections are accepted by the system, but nobody answers them.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        for scheme in ["ws", "wss"] {
            let url = format!("{scheme}://{addr}/");
            let ws = finishes(move || connect_within(&url, Duration::from_millis(100)));
            assert!(ws.is_none(), "{scheme}");
        }
    }

    #[test]
    fn gives_up_waiting_for_the_first_message() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("ws://{}/", listener.local_addr().unwrap());
        let server =
            std::thread::spawn(move || tungstenite::accept(listener.accept().unwrap().0).unwrap());
        let message = finishes(move || {
            let mut ws = connect_within(&url, Duration::from_millis(500)).expect("connected");
            read_json(&mut ws)
        });
        assert!(message.is_none());
        drop(server.join().unwrap());
    }

    #[test]
    #[ignore = "needs the network"]
    fn connects_to_the_event_servers() {
        for url in ["wss://eventsub.wss.twitch.tv/ws", "wss://events.7tv.io/v3"] {
            let mut ws = connect(url).unwrap_or_else(|| panic!("{url}"));
            assert!(read_json(&mut ws).is_some(), "{url}");
        }
    }
}
