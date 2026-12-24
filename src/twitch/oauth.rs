//! Twitch OAuth (PKCE-enhanced Authorization Code Flow).

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

// Baked in at build time from the `PURRLY_CLIENT_ID` entry in `.env`
// (see `build.rs`). Never commit the real value.
pub const CLIENT_ID: &str = env!("PURRLY_CLIENT_ID");
pub const REDIRECT_URI: &str = "http://localhost:3000";
pub const SCOPES: &str = "chat:read chat:edit user:read:chat user:read:follows user:read:emotes channel:moderate moderator:manage:banned_users moderator:manage:chat_messages moderator:manage:automod";

/// Whether `scopes` include every scope the app asks for (a token obtained
/// before scopes were added lacks the new ones until signing in again).
pub fn has_required_scopes(scopes: &[String]) -> bool {
    SCOPES
        .split_whitespace()
        .all(|required| scopes.iter().any(|have| have == required))
}

/// Tokens obtained from Twitch.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Tokens {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_at: u64,
    pub scopes: Vec<String>,
}

impl Tokens {
    /// Whether the access token has expired, or is about to.
    pub fn expired(&self) -> bool {
        self.expires_at <= crate::time::now_secs() + 60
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

pub struct PendingAuth {
    pub state: String,
    pub verifier: String,
    pub client_id: String,
}

impl PendingAuth {
    pub fn new(client_id: String) -> Self {
        let mut rnd = [0u8; 32];
        if std::fs::File::open("/dev/urandom")
            .and_then(|mut f| {
                use std::io::Read;
                f.read_exact(&mut rnd)
            })
            .is_err()
        {
            // No /dev/urandom (Windows): fall back to std's per-process random
            // keys, hashed into distinct bytes so the verifier is not all zeros.
            use sha2::Digest as _;
            for chunk in rnd.chunks_mut(8) {
                let a = std::collections::hash_map::RandomState::new();
                let b = std::collections::hash_map::RandomState::new();
                let digest = sha2::Sha256::digest(format!("{a:?}{b:?}").as_bytes());
                chunk.copy_from_slice(&digest[..chunk.len()]);
            }
        }
        let verifier = b64url(&rnd);
        let state = b64url(&rnd[..16]);
        Self {
            state,
            verifier,
            client_id,
        }
    }

    pub fn authorize_url(&self) -> String {
        let challenge = challenge_for(&self.verifier);
        let scope = urlencode(SCOPES);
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

/// Runs the loopback server, waits for the redirect, and exchanges the code
/// for tokens. Call on a background thread.
pub fn wait_for_code_and_exchange(pending: &PendingAuth) -> Result<Tokens, String> {
    let listener =
        std::net::TcpListener::bind("127.0.0.1:3000").map_err(|e| format!("port 3000: {e}"))?;
    let (mut stream, _) = listener
        .accept()
        .map_err(|e| format!("accept failed: {e}"))?;
    use std::io::{Read, Write};
    let mut buf = [0u8; 8192];
    let n = stream.read(&mut buf).unwrap_or(0);
    let req = String::from_utf8_lossy(&buf[..n]);
    let line = req.lines().next().unwrap_or("");
    let target = line.split_whitespace().nth(1).unwrap_or("/");
    let query = target.split_once('?').map(|(_, q)| q).unwrap_or("");
    let mut code = None;
    let mut state = None;
    let mut error = None;
    for pair in query.split('&') {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        let v = urldecode(v);
        match k {
            "code" => code = Some(v),
            "state" => state = Some(v),
            "error" => error = Some(v),
            _ => {}
        }
    }
    let body = "<html><body style=\"font-family:sans-serif;padding:2rem\"><h2>Purrly</h2><p>You can close this tab and return to the app.</p><script> window.close();</script></body></html>";
    let resp = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.len(),
        body
    );
    let _ = stream.write_all(resp.as_bytes());

    if let Some(err) = error {
        return Err(format!("Authorization failed: {err}"));
    }
    if state.as_deref() != Some(pending.state.as_str()) {
        return Err("Authorization state mismatch".into());
    }
    let code = code.ok_or("No authorization code in redirect")?;
    exchange_code(&pending.client_id, &code, &pending.verifier)
}

fn urldecode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                    out.push(v);
                    i += 3;
                    continue;
                }
                out.push(b'%');
                i += 1;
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
    parse_token_response(status, &text)
}

fn parse_token_response(status: u16, text: &str) -> Result<TokenResponse, TokenError> {
    match status {
        200..=299 => serde_json::from_str(text)
            .map_err(|e| TokenError::Failed(format!("token response: {e}"))),
        400 | 401 => Err(TokenError::Rejected(format!("HTTP {status}: {text}"))),
        _ => Err(TokenError::Failed(format!("HTTP {status}: {text}"))),
    }
}

fn exchange_code(client_id: &str, code: &str, verifier: &str) -> Result<Tokens, String> {
    let body = format!(
        "client_id={}&code={}&code_verifier={}&grant_type=authorization_code&redirect_uri={}",
        urlencode(client_id),
        urlencode(code),
        verifier,
        urlencode(REDIRECT_URI),
    );
    let r = post_form("/oauth2/token", body).map_err(|e| e.to_string())?;
    Ok(Tokens {
        access_token: r.access_token,
        refresh_token: r.refresh_token,
        expires_at: crate::time::now_secs() + r.expires_in,
        scopes: scopes_of(r.scope),
    })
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
/// otherwise; `None` when the refresh failed (so a caller reacting to a 401
/// knows not to retry the request with the same token). Blocks on the network:
/// call it on a background thread.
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
/// Blocks on the network: call it on a background thread.
pub fn replace_rejected(client_id: &str, rejected: &Tokens) -> Result<Tokens, TokenError> {
    refresh_saved_unless(client_id, |saved| {
        saved.access_token != rejected.access_token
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
    let saved = crate::config::Config::read_file()
        .tokens
        .ok_or_else(changed)?;
    if good(&saved) {
        return Ok(saved);
    }
    let used = saved
        .refresh_token
        .ok_or_else(|| TokenError::Rejected("no refresh token".into()))?;
    let fresh = refresh(client_id, &used)?;
    if store_refreshed(&crate::config::config_path(), &used, &fresh) {
        Ok(fresh)
    } else {
        Err(changed())
    }
}

/// Saves `fresh`, obtained with the refresh token `used`, unless the saved
/// tokens are no longer the ones it replaces: the user signed out or switched
/// accounts during the request. Returns whether `fresh` is still wanted.
fn store_refreshed(path: &std::path::Path, used: &str, fresh: &Tokens) -> bool {
    let mut wanted = false;
    let _ = crate::config::Config::update_file(path, |config| {
        wanted = config
            .tokens
            .as_ref()
            .is_some_and(|t| t.refresh_token.as_deref() == Some(used));
        if wanted {
            config.tokens = Some(fresh.clone());
        }
    });
    wanted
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
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    fn tokens(name: &str) -> Tokens {
        Tokens {
            access_token: format!("access-{name}"),
            refresh_token: Some(name.to_string()),
            expires_at: 0,
            scopes: Vec::new(),
        }
    }

    #[test]
    fn refresh_does_not_undo_a_sign_out_or_account_switch() {
        let dir = std::env::temp_dir().join(format!("purrly-refresh-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("config.json");
        let save = |t: Option<Tokens>| Config::update_file(&path, |c| c.tokens = t).unwrap();
        let saved = || {
            let bytes = std::fs::read(&path).unwrap();
            let config: Config = serde_json::from_slice(&bytes).unwrap();
            config.tokens.and_then(|t| t.refresh_token)
        };

        save(Some(tokens("old")));
        assert!(store_refreshed(&path, "old", &tokens("new")));
        assert_eq!(saved().as_deref(), Some("new"));

        save(Some(tokens("other-account")));
        assert!(!store_refreshed(&path, "old", &tokens("new")));
        assert_eq!(saved().as_deref(), Some("other-account"));

        save(None);
        assert!(!store_refreshed(&path, "old", &tokens("new")));
        assert_eq!(saved(), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn only_a_refusal_counts_as_rejected() {
        let refused = r#"{"status":400,"message":"Invalid refresh token"}"#;
        for status in [400, 401] {
            assert!(matches!(
                parse_token_response(status, refused),
                Err(TokenError::Rejected(_))
            ));
        }
        for status in [200, 429, 500, 503] {
            assert!(matches!(
                parse_token_response(status, "<html>not json</html>"),
                Err(TokenError::Failed(_))
            ));
        }
    }
}
