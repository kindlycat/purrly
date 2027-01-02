//! Twitch OAuth (PKCE-enhanced Authorization Code Flow).

use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use futures_lite::io::{AsyncReadExt as _, AsyncWriteExt as _};
use http_client::{AsyncBody, HttpClient, Request, http};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use smol::net::{TcpListener, TcpStream};

// Baked in at build time from the `PURRLY_CLIENT_ID` entry in `.env`
// (see `build.rs`). Never commit the real value.
pub const CLIENT_ID: &str = env!("PURRLY_CLIENT_ID");
pub const REDIRECT_URI: &str = "http://localhost:3000";
/// What the user is asked to allow.
///
/// `whispers:read` is for whispers over IRC, the only ones that tell their
/// emotes. Twitch no longer documents either, so nothing may depend on it.
pub const SCOPES: &str = "chat:read chat:edit user:read:chat user:read:follows user:read:emotes channel:moderate moderator:manage:banned_users moderator:manage:chat_messages moderator:manage:automod moderator:manage:announcements moderator:manage:chat_settings moderator:manage:shield_mode moderator:manage:shoutouts moderator:manage:suspicious_users moderator:manage:warnings channel:edit:commercial channel:manage:broadcast channel:manage:moderators channel:manage:raids channel:manage:vips user:manage:blocked_users user:manage:chat_color user:manage:whispers whispers:read";

/// Those of [`SCOPES`] that receiving events from Twitch takes. Separate, so
/// that these keep coming to who has yet to allow the others.
pub const EVENT_SCOPES: &str = "user:read:follows channel:moderate moderator:manage:automod";

/// What the mobile apps ask for: those of [`SCOPES`] that reading and writing
/// in chat takes, [`MODERATION_SCOPES`], [`AUTOMOD_SCOPES`],
/// [`CLIP_SCOPES`] and [`BLOCK_SCOPES`].
pub const MOBILE_SCOPES: &str = "chat:read chat:edit user:read:chat user:read:follows user:read:emotes moderator:manage:banned_users moderator:manage:chat_messages moderator:manage:automod clips:edit user:manage:blocked_users";

/// Those of [`SCOPES`] that the block list takes.
pub const BLOCK_SCOPES: &str = "user:manage:blocked_users";

/// Those of [`SCOPES`] that pinning and deleting messages, timeouts and bans take.
pub const MODERATION_SCOPES: &str = "moderator:manage:banned_users moderator:manage:chat_messages";

/// What seeing and reviewing the messages that AutoMod holds takes.
pub const AUTOMOD_SCOPES: &str = "moderator:manage:automod";

/// What making a clip takes. The desktop app does not make any.
pub const CLIP_SCOPES: &str = "clips:edit";

/// Tokens obtained from Twitch.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tokens {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_at: u64,
    pub scopes: Vec<String>,
    /// When the user signed in (unix ms), kept when the tokens are refreshed;
    /// 0 for tokens saved before this was recorded. Tells the tokens of
    /// different sign-ins apart.
    #[serde(default)]
    pub sign_in: u64,
}

impl Tokens {
    /// Whether the access token has expired, or is about to.
    pub fn expired(&self) -> bool {
        self.expires_at <= crate::time::now_secs() + 60
    }

    /// Whether the user allowed all of `scopes`, which are separated by spaces.
    pub fn allow(&self, scopes: &str) -> bool {
        scopes
            .split_whitespace()
            .all(|scope| self.scopes.iter().any(|have| have == scope))
    }
}

#[derive(Debug, Deserialize)]
struct TokenResponse {
    access_token: String,
    refresh_token: Option<String>,
    expires_in: u64,
    scope: Option<serde_json::Value>,
}

fn scopes_of(v: Option<serde_json::Value>) -> Vec<String> {
    match v {
        Some(serde_json::Value::Array(a)) => a
            .into_iter()
            .filter_map(|x| x.as_str().map(String::from))
            .collect(),
        Some(serde_json::Value::String(s)) => s.split_whitespace().map(String::from).collect(),
        _ => Vec::new(),
    }
}

#[derive(Clone)]
pub struct PendingAuth {
    pub state: String,
    pub verifier: String,
    pub client_id: String,
    /// What the user is asked to allow.
    scopes: &'static str,
}

impl PendingAuth {
    pub fn new(client_id: String, scopes: &'static str) -> Self {
        // Separate values: the state is sent in the sign-in URL, the verifier
        // has to stay secret.
        let verifier = b64url(&random_bytes::<32>());
        let state = b64url(&random_bytes::<16>());
        Self {
            state,
            verifier,
            client_id,
            scopes,
        }
    }

    pub fn authorize_url(&self) -> String {
        let challenge = challenge_for(&self.verifier);
        let scope = urlencode(self.scopes);
        format!(
            "https://id.twitch.tv/oauth2/authorize?response_type=code&client_id={}&redirect_uri={}&scope={}&state={}&code_challenge={}&code_challenge_method=S256",
            self.client_id,
            urlencode(REDIRECT_URI),
            scope,
            self.state,
            challenge
        )
    }
}

/// Unpredictable bytes from the system.
fn random_bytes<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).expect("the system provides random numbers");
    bytes
}

fn b64url(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn challenge_for(verifier: &str) -> String {
    let digest = Sha256::digest(verifier.as_bytes());
    b64url(&digest)
}

pub fn urlencode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

/// The address of [`REDIRECT_URI`].
const LISTEN_ADDR: &str = "127.0.0.1:3000";

/// How long the user may take to authorize the app in the browser.
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// How long a browser may take to send its request.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// Waits for Twitch to send the browser back to the app and returns the
/// authorization code. Stops listening when it is done or dropped.
pub async fn wait_for_code(state: &str) -> Result<String, String> {
    let listener = listen(LISTEN_ADDR)
        .await
        .map_err(|e| format!("port 3000: {e}"))?;
    smol::future::or(redirected_code(listener, state), async {
        smol::Timer::after(SIGN_IN_TIMEOUT).await;
        Err("no answer from the browser".into())
    })
    .await
}

/// Listens on `addr`, waiting a moment for a sign-in cancelled just now to let
/// go of it.
async fn listen(addr: &str) -> std::io::Result<TcpListener> {
    let mut attempts = 0;
    loop {
        match TcpListener::bind(addr).await {
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse && attempts < 10 => {
                attempts += 1;
                smol::Timer::after(Duration::from_millis(100)).await;
            }
            result => return result,
        }
    }
}

/// Answers connections until one brings the result of the sign-in with this
/// `state`. Browsers open others too: for an icon, or in advance.
async fn redirected_code(listener: TcpListener, state: &str) -> Result<String, String> {
    let (tx, rx) = async_channel::unbounded();
    let changes = crate::net::online::changes();
    let accept = async {
        let addr = listener.local_addr().map(|addr| addr.to_string());
        let addr = addr.unwrap_or_else(|_| LISTEN_ADDR.into());
        let mut listener = Some(listener);
        loop {
            let Some(open) = &listener else {
                listener = listen(&addr).await.ok();
                if listener.is_none() {
                    smol::Timer::after(Duration::from_millis(100)).await;
                }
                continue;
            };
            let accepted = smol::future::or(async { Some(open.accept().await) }, async {
                let _ = changes.recv().await;
                None
            });
            let Some(accepted) = accepted.await else {
                // A phone may have closed it while the app was in the background.
                listener = None;
                continue;
            };
            match accepted {
                Ok((stream, _)) => {
                    let (state, tx) = (state.to_string(), tx.clone());
                    // Side by side, so that a silent one holds up nothing.
                    smol::spawn(async move {
                        if let Some(result) = answer_browser(stream, &state).await {
                            let _ = tx.send(result).await;
                        }
                    })
                    .detach();
                }
                Err(_) => {
                    smol::Timer::after(Duration::from_millis(100)).await;
                }
            }
        }
    };
    let result = async {
        rx.recv()
            .await
            .unwrap_or_else(|_| Err("stopped listening".into()))
    };
    smol::future::or(result, accept).await
}

/// Reads a request and answers it; see [`sign_in_result`].
async fn answer_browser(mut stream: TcpStream, state: &str) -> Option<Result<String, String>> {
    let read = async {
        let mut request = Vec::new();
        let mut buf = [0u8; 2048];
        // Only the first line matters.
        while !request.contains(&b'\n') && request.len() < 16 * 1024 {
            match stream.read(&mut buf).await {
                Ok(n) if n > 0 => request.extend_from_slice(&buf[..n]),
                _ => return None,
            }
        }
        Some(request)
    };
    let request = smol::future::or(read, async {
        smol::Timer::after(REQUEST_TIMEOUT).await;
        None
    })
    .await?;
    let request = String::from_utf8_lossy(&request);
    let result = sign_in_result(request.lines().next().unwrap_or(""), state);
    let status = match &result {
        Some(_) => "200 OK",
        None => "404 Not Found",
    };
    let body = result_page(result.as_ref());
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len(),
    );
    // Not longer than for the request: the result matters more.
    smol::future::or(
        async {
            let _ = stream.write_all(response.as_bytes()).await;
            let _ = stream.close().await;
        },
        async {
            smol::Timer::after(REQUEST_TIMEOUT).await;
        },
    )
    .await;
    result
}

/// The page the browser shows for what [`sign_in_result`] returned.
fn result_page(result: Option<&Result<String, String>>) -> String {
    let (class, title, message) = match result {
        Some(Ok(_)) => (
            "done",
            "Sign-in completed",
            "You can close this page now and return to the app.",
        ),
        Some(Err(_)) => (
            "failed",
            "Sign-in not completed",
            "Purrly was not given access to your Twitch account.<br>You can try again in the app.",
        ),
        None => (
            "failed",
            "This sign-in is no longer active",
            "Start it again in the app.",
        ),
    };
    let icon = format!(
        "data:image/svg+xml;base64,{}",
        base64::engine::general_purpose::STANDARD
            .encode(include_bytes!("../../../../assets/icon.svg"))
    );
    include_str!("../../../../assets/sign-in.html")
        .replace("{icon}", &icon)
        .replace("{class}", class)
        .replace("{title}", title)
        .replace("{message}", message)
}

/// The authorization code, or why there is none, from the first line of a
/// request; `None` when it does not belong to the sign-in with this `state`.
fn sign_in_result(request_line: &str, state: &str) -> Option<Result<String, String>> {
    let target = request_line.split_whitespace().nth(1)?;
    let (_, query) = target.split_once('?')?;
    let value = |name: &str| {
        query
            .split('&')
            .filter_map(|pair| pair.split_once('='))
            .find(|(key, _)| *key == name)
            .map(|(_, value)| urldecode(value))
    };
    if value("state").as_deref() != Some(state) {
        return None;
    }
    if let Some(error) = value("error") {
        return Some(Err(format!("Authorization failed: {error}")));
    }
    value("code").map(Ok)
}

fn urldecode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' => {
                let digit = |at: usize| bytes.get(at).and_then(|b| char::from(*b).to_digit(16));
                if let (Some(high), Some(low)) = (digit(i + 1), digit(i + 2)) {
                    out.push((high * 16 + low) as u8);
                    i += 3;
                } else {
                    out.push(b'%');
                    i += 1;
                }
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Why Twitch gave no tokens.
#[derive(Debug)]
pub enum TokenError {
    /// Twitch refused the credentials: asking again would not help.
    Rejected(String),
    /// Anything else, such as a network error: they may still be good.
    Failed(String),
}

impl crate::net::retry::Retryable for TokenError {
    fn may_pass(&self) -> bool {
        matches!(self, Self::Failed(_))
    }
}

impl std::fmt::Display for TokenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (Self::Rejected(message) | Self::Failed(message)) = self;
        f.write_str(message)
    }
}

fn post_form(url: &str, body: String) -> Result<TokenResponse, TokenError> {
    let full = format!("https://id.twitch.tv{url}");
    let (status, text) = crate::net::http::post_form(&full, body).map_err(TokenError::Failed)?;
    parse_answer(status, &text)
}

fn parse_answer<T: serde::de::DeserializeOwned>(status: u16, text: &str) -> Result<T, TokenError> {
    match status {
        200..=299 => serde_json::from_str(text)
            .map_err(|e| TokenError::Failed(format!("token response: {e}"))),
        400 | 401 => Err(TokenError::Rejected(format!("HTTP {status}: {text}"))),
        _ => Err(TokenError::Failed(format!("HTTP {status}: {text}"))),
    }
}

/// Gets the tokens for the authorization code of `pending`.
pub async fn exchange_code(
    http: &Arc<dyn HttpClient>,
    pending: &PendingAuth,
    code: &str,
) -> Result<Tokens, TokenError> {
    let body = format!(
        "client_id={}&code={}&code_verifier={}&grant_type=authorization_code&redirect_uri={}",
        urlencode(&pending.client_id),
        urlencode(code),
        pending.verifier,
        urlencode(REDIRECT_URI),
    );
    let (status, text) = send_form(http, "/oauth2/token", body).await?;
    Ok(signed_in(parse_answer(status, &text)?))
}

/// The tokens of a sign-in that was completed just now.
fn signed_in(r: TokenResponse) -> Tokens {
    Tokens {
        access_token: r.access_token,
        refresh_token: r.refresh_token,
        expires_at: crate::time::now_secs() + r.expires_in,
        scopes: scopes_of(r.scope),
        sign_in: crate::time::now_ms(),
    }
}

/// A code that the user enters at twitch.tv/activate, on any device, to sign in
/// here.
#[derive(Deserialize)]
pub struct DeviceCode {
    /// What the user enters.
    pub user_code: String,
    /// What the app gets the tokens for. Secret.
    device_code: String,
    /// For how many seconds the code is good.
    expires_in: u64,
    /// How many seconds to wait before asking again whether it was entered.
    interval: u64,
}

/// Starts to sign in with a code.
pub async fn device_code(
    http: &Arc<dyn HttpClient>,
    client_id: &str,
    scopes: &str,
) -> Result<DeviceCode, TokenError> {
    let body = format!(
        "client_id={}&scopes={}",
        urlencode(client_id),
        urlencode(scopes)
    );
    let (status, text) = send_form(http, "/oauth2/device", body).await?;
    parse_answer(status, &text)
}

/// Waits until the user has entered `code`, and gets the tokens for it. Goes on
/// after network errors, until the code expires.
pub async fn wait_for_device(
    http: &Arc<dyn HttpClient>,
    client_id: &str,
    scopes: &str,
    code: &DeviceCode,
) -> Result<Tokens, TokenError> {
    let ends = crate::time::now_secs() + code.expires_in;
    let body = format!(
        "client_id={}&scopes={}&device_code={}&grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Adevice_code",
        urlencode(client_id),
        urlencode(scopes),
        urlencode(&code.device_code),
    );
    while crate::time::now_secs() < ends {
        smol::Timer::after(Duration::from_secs(code.interval)).await;
        let Ok((status, text)) = send_form(http, "/oauth2/token", body.clone()).await else {
            continue;
        };
        match parse_answer(status, &text) {
            Ok(tokens) => return Ok(signed_in(tokens)),
            Err(TokenError::Rejected(answer)) if !answer.contains("authorization_pending") => {
                return Err(TokenError::Rejected(answer));
            }
            Err(_) => {}
        }
    }
    Err(TokenError::Rejected("the code expired".into()))
}

async fn send_form(
    http: &Arc<dyn HttpClient>,
    path: &str,
    body: String,
) -> Result<(u16, String), TokenError> {
    let request = Request::builder()
        .method(http::Method::POST)
        .uri(format!("https://id.twitch.tv{path}"))
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(AsyncBody::from(body));
    answer(http, request).await
}

/// The status and body of the answer to `request`.
async fn answer(
    http: &Arc<dyn HttpClient>,
    request: Result<Request<AsyncBody>, http::Error>,
) -> Result<(u16, String), TokenError> {
    let failed = |e: String| TokenError::Failed(e);
    let request = request.map_err(|e| failed(e.to_string()))?;
    let answer = http.send(request).await;
    let answer = answer.map_err(|e| failed(format!("request: {e}")))?;
    let status = answer.status().as_u16();
    let mut text = String::new();
    let read = answer.into_body().read_to_string(&mut text).await;
    read.map_err(|e| failed(format!("read body: {e}")))?;
    Ok((status, text))
}

/// Whether Twitch still accepts the access token `token`. Apps have to ask when
/// they start and once an hour.
pub async fn is_valid(http: &Arc<dyn HttpClient>, token: &str) -> Result<bool, TokenError> {
    let request = Request::builder()
        .uri("https://id.twitch.tv/oauth2/validate")
        .header("Authorization", format!("OAuth {token}"))
        .body(AsyncBody::empty());
    match answer(http, request).await?.0 {
        200..=299 => Ok(true),
        401 => Ok(false),
        status => Err(TokenError::Failed(format!("HTTP {status}"))),
    }
}

/// Where the app keeps the tokens of the signed-in user.
pub trait TokenStore: Send + Sync {
    /// The saved tokens; `None` when signed out. Tokens from a sign-in must be
    /// here as soon as the app uses them.
    fn load(&self) -> Option<Tokens>;

    /// Saves `fresh`, obtained with the refresh token `used`, unless the saved
    /// tokens are no longer the ones it replaces: the user signed out or
    /// switched accounts during the request. Returns whether `fresh` is still
    /// wanted.
    ///
    /// `used` no longer works, so `fresh` must not be lost.
    fn replace(&self, used: &str, fresh: &Tokens) -> bool;
}

static TOKEN_STORE: std::sync::OnceLock<Box<dyn TokenStore>> = std::sync::OnceLock::new();

/// Sets where the tokens are kept. Without it, none can be refreshed.
pub fn set_token_store(store: impl TokenStore + 'static) {
    let _ = TOKEN_STORE.set(Box::new(store));
}

/// Serializes refreshes process-wide: Twitch rotates the refresh token on
/// every refresh, so two concurrent refreshes of the same saved token would
/// race — the loser gets `Invalid refresh token` and, worse, may overwrite
/// the winner's fresh tokens with a dead pair.
fn refresh_lock() -> &'static std::sync::Mutex<()> {
    static LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| std::sync::Mutex::new(()))
}

/// Usable tokens: `tokens` as they are when not expired, refreshed ones
/// otherwise; `None` when the refresh failed. Blocks on the network: call it on
/// a background thread.
pub fn force_fresh(client_id: &str, tokens: Tokens) -> Option<Tokens> {
    if !tokens.expired() {
        return Some(tokens);
    }
    refresh_expired(client_id).ok()
}

/// The saved tokens, refreshed first when they are expired. Blocks on the
/// network: call it on a background thread.
pub fn refresh_expired(client_id: &str) -> Result<Tokens, TokenError> {
    refresh_saved_unless(client_id, |saved| !saved.expired())
}

/// Replaces tokens Twitch refused to accept, whatever their expiry says.
/// `rejected` is the access token. Blocks on the network: call it on a
/// background thread.
pub fn replace_rejected(client_id: &str, rejected: &str) -> Result<Tokens, TokenError> {
    refresh_saved_unless(client_id, |saved| {
        saved.access_token != rejected && !saved.expired()
    })
}

/// Replaces the access token a [`Helix`](crate::twitch::Helix) client uses once
/// Twitch rejects it.
pub fn refresher() -> crate::twitch::TokenRefresher {
    Arc::new(|rejected| {
        let fresh = replace_rejected(CLIENT_ID, rejected).ok()?;
        Some(fresh.access_token)
    })
}

/// Refreshes the saved tokens and persists the new ones while the lock is
/// held, so concurrent callers see them instead of replaying the old refresh
/// token. Saved tokens that are already `good` (another thread refreshed them
/// while we waited for the lock) are returned as they are.
fn refresh_saved_unless(
    client_id: &str,
    good: impl Fn(&Tokens) -> bool,
) -> Result<Tokens, TokenError> {
    let changed = || TokenError::Failed("signed out or switched accounts".into());
    if client_id.is_empty() {
        return Err(TokenError::Failed("no client id".into()));
    }
    let _guard = refresh_lock().lock().unwrap_or_else(|e| e.into_inner());
    let store = TOKEN_STORE.get().ok_or_else(changed)?;
    let saved = store.load().ok_or_else(changed)?;
    if good(&saved) {
        return Ok(saved);
    }
    let sign_in = saved.sign_in;
    let used = saved
        .refresh_token
        .ok_or_else(|| TokenError::Rejected("no refresh token".into()))?;
    let fresh = Tokens {
        sign_in,
        ..refresh(client_id, &used)?
    };
    if store.replace(&used, &fresh) {
        Ok(fresh)
    } else {
        Err(changed())
    }
}

fn refresh(client_id: &str, refresh_token: &str) -> Result<Tokens, TokenError> {
    let body = format!(
        "client_id={}&grant_type=refresh_token&refresh_token={}",
        urlencode(client_id),
        urlencode(refresh_token),
    );
    let r = post_form("/oauth2/token", body)?;
    Ok(Tokens {
        access_token: r.access_token,
        // Twitch may omit the refresh token when it is unchanged.
        refresh_token: r.refresh_token.or_else(|| Some(refresh_token.to_string())),
        expires_at: crate::time::now_secs() + r.expires_in,
        scopes: scopes_of(r.scope),
        // Known to the caller.
        sign_in: 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_any_query_value() {
        assert_eq!(urldecode("a%20b+c%2F"), "a b c/");
        // Malformed: kept as it is.
        for text in ["%", "%2", "%zz", "%+1", "%é", "100%é1"] {
            assert_eq!(urldecode(text), text.replace('+', " "), "{text}");
        }
    }

    #[test]
    fn takes_only_the_result_of_its_own_sign_in() {
        let result = |line: &str| sign_in_result(line, "s1");
        assert_eq!(
            result("GET /?code=abc&scope=x&state=s1 HTTP/1.1"),
            Some(Ok("abc".into()))
        );
        assert!(matches!(
            result("GET /?error=access_denied&state=s1 HTTP/1.1"),
            Some(Err(e)) if e.contains("access_denied")
        ));
        for line in [
            "",
            "GET /favicon.ico HTTP/1.1",
            "GET / HTTP/1.1",
            "GET /?code=abc&state=old HTTP/1.1",
            "GET /?code=abc HTTP/1.1",
        ] {
            assert_eq!(result(line), None, "{line}");
        }
    }

    #[test]
    fn page_tells_how_the_sign_in_went() {
        let done = result_page(Some(&Ok("abc".into())));
        let denied = result_page(Some(&Err("access_denied".into())));
        let stale = result_page(None);
        assert!(done.contains("Sign-in completed"));
        assert!(denied.contains("Sign-in not completed"));
        assert!(stale.contains("no longer active"));
        for page in [done, denied, stale] {
            for name in ["icon", "class", "title", "message"] {
                assert!(!page.contains(&format!("{{{name}}}")), "{name}");
            }
        }
    }

    #[test]
    fn waits_through_stray_connections_and_frees_the_port() {
        use std::io::{Read as _, Write as _};
        smol::block_on(async {
            let listener = listen("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let browser = smol::unblock(move || {
                // Opened in advance, never used.
                let idle = std::net::TcpStream::connect(addr).unwrap();
                let request = |line: &str| {
                    let mut stream = std::net::TcpStream::connect(addr).unwrap();
                    write!(stream, "{line}\r\nHost: localhost\r\n\r\n").unwrap();
                    let mut answer = String::new();
                    let _ = stream.read_to_string(&mut answer);
                    answer
                };
                let icon = request("GET /favicon.ico HTTP/1.1");
                let done = request("GET /?code=abc&state=s1 HTTP/1.1");
                drop(idle);
                (icon, done)
            });
            let (code, (icon, done)) = futures::join!(redirected_code(listener, "s1"), browser);
            assert_eq!(code, Ok("abc".into()));
            assert!(icon.starts_with("HTTP/1.1 404"), "{icon}");
            assert!(done.starts_with("HTTP/1.1 200"), "{done}");

            // Listens anew when the app comes back from the background.
            let listener = listen(&addr.to_string()).await.unwrap();
            let browser = smol::unblock(move || {
                std::thread::sleep(Duration::from_millis(50));
                crate::net::online::announce();
                std::thread::sleep(Duration::from_millis(200));
                let mut stream = std::net::TcpStream::connect(addr).unwrap();
                write!(stream, "GET /?code=later&state=s1 HTTP/1.1\r\n\r\n").unwrap();
                let _ = stream.read_to_string(&mut String::new());
            });
            let (code, ()) = futures::join!(redirected_code(listener, "s1"), browser);
            assert_eq!(code, Ok("later".into()));

            // A sign-in that is dropped lets the next one listen.
            let waiting = redirected_code(listen(&addr.to_string()).await.unwrap(), "s2");
            assert!(smol::future::poll_once(waiting).await.is_none());
            assert!(listen(&addr.to_string()).await.is_ok());
        });
    }

    #[test]
    fn sign_in_secrets_are_random_and_unrelated() {
        let a = PendingAuth::new("id".into(), SCOPES);
        let b = PendingAuth::new("id".into(), SCOPES);
        assert_ne!(a.verifier, b.verifier);
        assert_ne!(a.state, b.state);
        // The shortest verifier PKCE allows is 43 characters.
        assert_eq!(a.verifier.len(), 43);
        // The URL gives away the state, which must say nothing about the
        // verifier (the last character holds padding bits).
        assert!(!a.verifier.starts_with(&a.state[..a.state.len() - 1]));
        assert!(!a.authorize_url().contains(&a.verifier));
    }

    #[test]
    fn only_a_refusal_counts_as_rejected() {
        let refused = r#"{"status":400,"message":"Invalid refresh token"}"#;
        for status in [400, 401] {
            assert!(matches!(
                parse_answer::<TokenResponse>(status, refused),
                Err(TokenError::Rejected(_))
            ));
        }
        for status in [200, 429, 500, 503] {
            assert!(matches!(
                parse_answer::<TokenResponse>(status, "<html>not json</html>"),
                Err(TokenError::Failed(_))
            ));
        }
    }
}
