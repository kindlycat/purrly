//! Recent messages from the recent-messages API
//! (<https://recent-messages.robotty.de>), used to prepopulate a channel's
//! chat on connect/reconnect.

use std::sync::Arc;

use anyhow::{Context as _, Result, anyhow};
use gpui_kit::http_client::{AsyncBody, HttpClient, Request, http};
use serde::Deserialize;

const API_BASE: &str = "https://recent-messages.robotty.de/api/v2/recent-messages/";

#[derive(Debug, Deserialize)]
struct RecentMessagesResponse {
    #[serde(default)]
    messages: Vec<String>,
}

/// Fetches the most recent `limit` raw IRCv3 lines for a channel, oldest
/// first. Moderation messages (clearchat/clearmsg) are omitted.
pub async fn fetch(
    http: &Arc<dyn HttpClient>,
    channel_login: &str,
    limit: usize,
) -> Result<Vec<String>> {
    let url = format!(
        "{API_BASE}{}?limit={limit}&hide_moderation_messages=false&hide_moderated_messages=false",
        crate::oauth::urlencode(channel_login)
    );
    let req = Request::builder()
        .method(http::Method::GET)
        .uri(&url)
        .header("User-Agent", concat!("purrly/", env!("CARGO_PKG_VERSION")))
        .body(AsyncBody::empty())?;
    let resp = http.send(req).await?;
    let status = resp.status();
    let mut body = resp.into_body();
    use futures_lite::io::AsyncReadExt as _;
    let mut bytes = Vec::new();
    body.read_to_end(&mut bytes).await?;
    if !status.is_success() {
        return Err(anyhow!(
            "recent messages HTTP {status}: {}",
            String::from_utf8_lossy(&bytes[..bytes.len().min(200)])
        ));
    }
    let parsed: RecentMessagesResponse =
        serde_json::from_slice(&bytes).context("bad recent messages json")?;
    Ok(parsed.messages)
}
