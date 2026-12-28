//! The GraphQL API that twitch.tv itself uses, without signing in. It is not
//! documented, so it may stop working at any time. The user's token must never
//! be sent to it.

use std::sync::Arc;

use anyhow::{Context as _, Result};
use http_client::{AsyncBody, HttpClient, Request, http};
use serde_json::{Value, json};

use super::helix::read_response;
use crate::net::retry::StatusError;

/// The client id of twitch.tv, the same for everyone. GraphQL and Hermes refuse
/// those of other apps.
pub(super) const WEB_CLIENT_ID: &str = "kimne78kx3ncx6brgo4mv6wki5h1ko";
const GQL_URL: &str = "https://gql.twitch.tv/gql";

/// The whole answer, which may hold errors next to the data or instead of it.
pub(super) async fn ask(
    http: &Arc<dyn HttpClient>,
    query: &str,
    variables: Value,
) -> Result<Value> {
    let body = json!({ "query": query, "variables": variables });
    let request = Request::builder()
        .method(http::Method::POST)
        .uri(GQL_URL)
        .header("Client-Id", WEB_CLIENT_ID)
        .header("Content-Type", "application/json")
        .body(AsyncBody::from(body.to_string()))?;
    let (status, bytes) = read_response(http.send(request).await?).await?;
    if !status.is_success() {
        let body = String::from_utf8_lossy(&bytes[..bytes.len().min(200)]).into_owned();
        return Err(StatusError { status, body }.into());
    }
    serde_json::from_slice(&bytes).context("bad json from GraphQL")
}

pub(super) fn text_of(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_string()
}

pub(super) fn unix_ms(value: &Value) -> Option<u64> {
    let time = value.as_str()?.parse::<jiff::Timestamp>().ok()?;
    u64::try_from(time.as_millisecond()).ok()
}
