//! Twitch Helix API client: users, streams, clips, emotes, badges, moderation.

mod commands;

use std::collections::HashMap;
use std::sync::Arc;

use anyhow::{Context as _, Result};
use http_client::{AsyncBody, HttpClient, Request, http};
use serde::Deserialize;

use super::registry::{BadgeSet, Emote, EmoteImages};
use crate::net::retry::StatusError;

const API: &str = "https://api.twitch.tv/helix";

/// Whether `login` has the form of a Twitch login name.
pub fn is_valid_login(login: &str) -> bool {
    (1..=25).contains(&login.len())
        && login
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// What comes before the login in links to a part of a channel, such as
/// `twitch.tv/popout/<login>/chat`.
const CHANNEL_PAGES: &[&str] = &["popout", "moderator", "embed", "u"];

/// The pages of Twitch that look like a channel in a link.
const OTHER_PAGES: &[&str] = &[
    "bits",
    "collections",
    "directory",
    "downloads",
    "drops",
    "friends",
    "inventory",
    "jobs",
    "login",
    "p",
    "prime",
    "search",
    "settings",
    "signup",
    "store",
    "subscriptions",
    "team",
    "turbo",
    "videos",
    "wallet",
];

/// The login in what a user may enter as a channel: its name, with or without
/// `#` or `@`, or a link to its page. `None` when that is no valid name.
pub fn channel_login(input: &str) -> Option<String> {
    let input = input.trim().to_lowercase();
    let page = input
        .trim_start_matches("https://")
        .trim_start_matches("http://");
    let page = ["www.", "m."]
        .iter()
        .find_map(|prefix| page.strip_prefix(prefix))
        .unwrap_or(page);
    let login = match page.strip_prefix("twitch.tv/") {
        Some(path) => {
            let login = path
                .split(['?', '#'])
                .next()
                .unwrap_or("")
                .split('/')
                .find(|part| !CHANNEL_PAGES.contains(part))
                .unwrap_or("");
            if OTHER_PAGES.contains(&login) {
                return None;
            }
            login
        }
        None => input.trim_start_matches(['#', '@']),
    };
    is_valid_login(login).then(|| login.to_string())
}

#[cfg(test)]
#[test]
fn channel_names_and_links() {
    for input in [
        "kindlycat",
        " KindlyCat ",
        "#kindlycat",
        "@kindlycat",
        "twitch.tv/kindlycat",
        "https://www.twitch.tv/KindlyCat",
        "http://m.twitch.tv/kindlycat/about?x=1",
        "https://twitch.tv/kindlycat#chat",
        "https://www.twitch.tv/popout/kindlycat/chat?popout=",
        "https://www.twitch.tv/popout/moderator/kindlycat/chat",
        "https://www.twitch.tv/moderator/kindlycat",
        "https://www.twitch.tv/embed/kindlycat/chat?parent=x",
        "https://www.twitch.tv/kindlycat/video/123",
    ] {
        assert_eq!(
            channel_login(input).as_deref(),
            Some("kindlycat"),
            "{input}"
        );
    }
    for input in [
        "",
        "two words",
        "https://twitch.tv/",
        "https://www.twitch.tv/popout",
        "https://www.twitch.tv/videos/123",
        "https://www.twitch.tv/directory/following",
        "https://example.com/a",
        "m.x",
    ] {
        assert_eq!(channel_login(input), None, "{input}");
    }
}

#[cfg(test)]
#[test]
fn login_names() {
    assert!(is_valid_login("kindly_cat1"));
    assert!(!is_valid_login(""));
    assert!(!is_valid_login("two words"));
    assert!(!is_valid_login("https://twitch.tv/bob"));
    assert!(!is_valid_login("日本語"));
    assert!(!is_valid_login(&"a".repeat(26)));
}

#[derive(Debug, Clone, Deserialize)]
pub struct User {
    pub id: String,
    pub login: String,
    pub display_name: String,
    /// The address of the avatar.
    #[serde(default)]
    pub profile_image_url: String,
}

impl User {
    /// The name to show for the user.
    pub fn shown_name(&self) -> String {
        crate::chat::names::NameStyle::current().full(&self.display_name, &self.login)
    }
}

#[derive(Debug, Deserialize)]
struct Data<T> {
    data: T,
}

#[derive(Debug, Deserialize)]
struct PagedData<T> {
    data: T,
    #[serde(default)]
    pagination: Pagination,
}

#[derive(Debug, Default, Deserialize)]
struct Pagination {
    cursor: Option<String>,
}

/// A running stream (Helix `/streams`).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct LiveStream {
    pub user_login: String,
    pub user_name: String,
    /// Empty when the streamer has not set one.
    pub game_name: String,
    pub title: String,
}

/// A channel that a search found.
#[derive(Debug, Clone, Deserialize)]
pub struct FoundChannel {
    pub broadcaster_login: String,
    pub display_name: String,
    #[serde(default)]
    pub game_name: String,
    #[serde(default)]
    pub is_live: bool,
    /// The picture of the channel, not of the stream.
    #[serde(default)]
    pub thumbnail_url: String,
}

/// A followed channel, live or offline (Helix `/streams/followed`).
#[derive(Debug, Clone, Deserialize)]
pub struct FollowedStream {
    pub user_login: String,
    pub user_name: String,
    pub game_name: String,
    pub title: String,
    pub viewer_count: u64,
    pub thumbnail_url: String,
}

/// A channel that the user follows, live or not (Helix `/channels/followed`).
#[derive(Debug, Clone, Deserialize)]
pub struct FollowedChannel {
    pub broadcaster_id: String,
    pub broadcaster_login: String,
    pub broadcaster_name: String,
}

/// A part of a long list.
#[derive(Debug, Clone)]
pub struct Page<T> {
    pub items: Vec<T>,
    /// For the next part, if there is one.
    pub cursor: Option<String>,
}

/// One page of followed channels plus the cursor for the next page.
pub struct FollowedStreamsPage {
    pub streams: Vec<FollowedStream>,
    pub cursor: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Clip {
    pub title: String,
    pub broadcaster_name: String,
    pub creator_name: String,
    pub game_id: String,
    pub view_count: u64,
    pub created_at: String,
    pub thumbnail_url: String,
}

/// Replaces the access token it is called with (blocking; called on a 401) and
/// returns the new one, or `None` when there is no refresh token / the refresh
/// failed. Set on [`Helix`] so a request made after the access token's ~1
/// hour lifetime refreshes and retries once instead of failing with 401.
pub type TokenRefresher = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// Whether the `body` of a 401 says that the token was not granted a scope: a
/// refreshed one would not have it either.
fn lacks_scope(body: &[u8]) -> bool {
    String::from_utf8_lossy(body)
        .to_ascii_lowercase()
        .contains("scope")
}

fn pin_url(broadcaster_id: &str, moderator_id: &str, message_id: &str) -> String {
    format!(
        "{API}/chat/pins?broadcaster_id={}&moderator_id={}&message_id={}",
        crate::twitch::oauth::urlencode(broadcaster_id),
        crate::twitch::oauth::urlencode(moderator_id),
        crate::twitch::oauth::urlencode(message_id),
    )
}

/// The error, unless it is an answer with this status, which is as good as
/// success.
fn unless_status(error: anyhow::Error, status: http::StatusCode) -> Result<()> {
    match error.downcast_ref::<StatusError>() {
        Some(e) if e.status == status => Ok(()),
        _ => Err(error),
    }
}

pub(super) async fn read_response(
    resp: http::Response<AsyncBody>,
) -> Result<(http::StatusCode, Vec<u8>)> {
    use futures_lite::io::AsyncReadExt as _;
    let status = resp.status();
    let mut bytes = Vec::new();
    resp.into_body().read_to_end(&mut bytes).await?;
    Ok((status, bytes))
}

#[derive(Clone)]
pub struct Helix {
    client_id: String,
    token: String,
    http: Arc<dyn HttpClient>,
    /// Called on a 401 to get a fresh access token (and retry once).
    refresher: Option<TokenRefresher>,
}

impl Helix {
    pub fn new(
        client_id: impl Into<String>,
        token: impl Into<String>,
        http: Arc<dyn HttpClient>,
    ) -> Self {
        Self {
            client_id: client_id.into(),
            token: token.into(),
            http,
            refresher: None,
        }
    }

    /// Makes a 401 refresh the token via `refresher` and retry the request
    /// once (with the new token), so a stale token does not fail an action.
    pub fn with_refresher(mut self, refresher: TokenRefresher) -> Self {
        self.refresher = Some(refresher);
        self
    }

    /// The token to retry with after the answer `status` with `body`: a new one
    /// from `refresher` when Twitch rejected ours. `None` when that failed, or
    /// would not help.
    async fn token_for_retry(&self, status: http::StatusCode, body: &[u8]) -> Option<String> {
        if status != http::StatusCode::UNAUTHORIZED || lacks_scope(body) {
            return None;
        }
        let refresher = self.refresher.clone()?;
        let rejected = self.token.clone();
        smol::unblock(move || refresher(&rejected)).await
    }

    async fn send_get(&self, url: &str, token: &str) -> Result<http::Response<AsyncBody>> {
        let req = Request::builder()
            .method(http::Method::GET)
            .uri(url)
            .header("Client-Id", &self.client_id)
            .header("Authorization", format!("Bearer {token}"))
            .body(AsyncBody::empty())?;
        self.http.send(req).await
    }

    /// The answer is parsed on a background thread: the account's emotes are
    /// up to 50 long ones.
    async fn get_json<T: serde::de::DeserializeOwned + Send + 'static>(
        &self,
        url: &str,
    ) -> Result<T> {
        let (mut status, mut bytes) = read_response(self.send_get(url, &self.token).await?).await?;
        if let Some(token) = self.token_for_retry(status, &bytes).await {
            (status, bytes) = read_response(self.send_get(url, &token).await?).await?;
        }
        if !status.is_success() {
            let body = String::from_utf8_lossy(&bytes).into_owned();
            return Err(StatusError { status, body }.into());
        }
        smol::unblock(move || {
            serde_json::from_slice(&bytes).with_context(|| {
                format!(
                    "bad json: {}",
                    String::from_utf8_lossy(&bytes[..bytes.len().min(200)])
                )
            })
        })
        .await
    }

    async fn send_authorized_once(
        &self,
        method: &http::Method,
        url: &str,
        token: &str,
        json_body: Option<&serde_json::Value>,
    ) -> Result<http::Response<AsyncBody>> {
        let has_body = json_body.is_some();
        let body = match json_body {
            Some(v) => AsyncBody::from(v.to_string()),
            None => AsyncBody::empty(),
        };
        let mut builder = Request::builder()
            .method(method.clone())
            .uri(url)
            .header("Client-Id", &self.client_id)
            .header("Authorization", format!("Bearer {token}"));
        if has_body {
            builder = builder.header("Content-Type", "application/json");
        } else if matches!(
            *method,
            http::Method::POST | http::Method::PUT | http::Method::PATCH
        ) {
            // Servers may refuse these without a length.
            builder = builder.header("Content-Length", "0");
        }
        let req = builder.body(body)?;
        self.http.send(req).await
    }

    /// Sends a Helix request that carries no user token-scoped JSON response
    /// (DELETE / POST with an optional JSON body); an error for any non-2xx.
    /// A 401 refreshes the token (when a refresher is set) and retries once.
    async fn send_authorized(
        &self,
        method: http::Method,
        url: &str,
        json_body: Option<serde_json::Value>,
    ) -> Result<()> {
        self.send_authorized_for_body(method, url, json_body)
            .await?;
        Ok(())
    }

    /// [`Self::send_authorized`], returning the body of the response.
    async fn send_authorized_for_body(
        &self,
        method: http::Method,
        url: &str,
        json_body: Option<serde_json::Value>,
    ) -> Result<Vec<u8>> {
        let resp = self
            .send_authorized_once(&method, url, &self.token, json_body.as_ref())
            .await?;
        let (mut status, mut bytes) = read_response(resp).await?;
        if let Some(token) = self.token_for_retry(status, &bytes).await {
            let resp = self
                .send_authorized_once(&method, url, &token, json_body.as_ref())
                .await?;
            (status, bytes) = read_response(resp).await?;
        }
        if !status.is_success() {
            let body = String::from_utf8_lossy(&bytes[..bytes.len().min(300)]).into_owned();
            return Err(StatusError { status, body }.into());
        }
        Ok(bytes)
    }

    /// The message pinned in a channel that `moderator_id`, the signed-in user,
    /// moderates (moderator:manage:chat_messages).
    pub async fn pinned_message(
        &self,
        broadcaster_id: &str,
        moderator_id: &str,
    ) -> Result<Option<super::pins::PinnedMessage>> {
        let url = format!(
            "{API}/chat/pins?broadcaster_id={}&moderator_id={}",
            crate::twitch::oauth::urlencode(broadcaster_id),
            crate::twitch::oauth::urlencode(moderator_id),
        );
        super::pins::PinnedMessage::from_helix(&self.get_json(&url).await?)
    }

    /// Pins this message until the stream ends, in place of the one pinned so far
    /// (moderator:manage:chat_messages). Not an error if it is pinned already.
    pub async fn pin_message(
        &self,
        broadcaster_id: &str,
        moderator_id: &str,
        message_id: &str,
    ) -> Result<()> {
        let method = http::Method::PUT;
        self.set_pinned(method, broadcaster_id, moderator_id, message_id)
            .await
            .or_else(|e| unless_status(e, http::StatusCode::CONFLICT))
    }

    /// Unpins this message (moderator:manage:chat_messages). Not an error if it
    /// is not pinned any more.
    pub async fn unpin_message(
        &self,
        broadcaster_id: &str,
        moderator_id: &str,
        message_id: &str,
    ) -> Result<()> {
        let method = http::Method::DELETE;
        self.set_pinned(method, broadcaster_id, moderator_id, message_id)
            .await
            .or_else(|e| unless_status(e, http::StatusCode::NOT_FOUND))
    }

    /// Unpins this pinned message after `secs` from now, 30 to 1800, or when the
    /// stream ends (moderator:manage:chat_messages).
    pub async fn set_pin_duration(
        &self,
        broadcaster_id: &str,
        moderator_id: &str,
        message_id: &str,
        secs: Option<u64>,
    ) -> Result<()> {
        let mut url = pin_url(broadcaster_id, moderator_id, message_id);
        if let Some(secs) = secs {
            url.push_str(&format!("&duration_seconds={secs}"));
        }
        self.send_authorized(http::Method::PATCH, &url, None).await
    }

    async fn set_pinned(
        &self,
        method: http::Method,
        broadcaster_id: &str,
        moderator_id: &str,
        message_id: &str,
    ) -> Result<()> {
        let url = pin_url(broadcaster_id, moderator_id, message_id);
        self.send_authorized(method, &url, None).await
    }

    /// Deletes a chat message (moderator:manage:chat_messages).
    pub async fn delete_chat_message(
        &self,
        broadcaster_id: &str,
        moderator_id: &str,
        message_id: &str,
    ) -> Result<()> {
        let url = format!(
            "{API}/moderation/chat?broadcaster_id={}&moderator_id={}&message_id={}",
            crate::twitch::oauth::urlencode(broadcaster_id),
            crate::twitch::oauth::urlencode(moderator_id),
            crate::twitch::oauth::urlencode(message_id),
        );
        self.send_authorized(http::Method::DELETE, &url, None).await
    }

    /// Bans a user (no duration) or puts them in a timeout (`duration_secs`
    /// seconds) (moderator:manage:banned_users).
    pub async fn ban_chat_user(
        &self,
        broadcaster_id: &str,
        moderator_id: &str,
        user_id: &str,
        duration_secs: Option<u64>,
        reason: Option<&str>,
    ) -> Result<()> {
        let url = format!(
            "{API}/moderation/bans?broadcaster_id={}&moderator_id={}",
            crate::twitch::oauth::urlencode(broadcaster_id),
            crate::twitch::oauth::urlencode(moderator_id),
        );
        let mut data = serde_json::Map::new();
        data.insert("user_id".into(), serde_json::json!(user_id));
        if let Some(duration) = duration_secs {
            data.insert("duration".into(), serde_json::json!(duration));
        }
        if let Some(reason) = reason.filter(|r| !r.is_empty()) {
            data.insert("reason".into(), serde_json::json!(reason));
        }
        let body = serde_json::json!({ "data": data });
        self.send_authorized(http::Method::POST, &url, Some(body))
            .await
    }

    /// Unbans a user or removes a timeout (moderator:manage:banned_users).
    pub async fn unban_chat_user(
        &self,
        broadcaster_id: &str,
        moderator_id: &str,
        user_id: &str,
    ) -> Result<()> {
        let url = format!(
            "{API}/moderation/bans?broadcaster_id={}&moderator_id={}&user_id={}",
            crate::twitch::oauth::urlencode(broadcaster_id),
            crate::twitch::oauth::urlencode(moderator_id),
            crate::twitch::oauth::urlencode(user_id),
        );
        self.send_authorized(http::Method::DELETE, &url, None).await
    }

    /// Allows or denies a message held by AutoMod (`action`: `ALLOW` or
    /// `DENY`); `moderator_id` is the signed-in moderator's user id
    /// (moderator:manage:automod).
    pub async fn manage_automod_message(
        &self,
        moderator_id: &str,
        msg_id: &str,
        action: &str,
    ) -> Result<()> {
        let body = serde_json::json!({
            "user_id": moderator_id,
            "msg_id": msg_id,
            "action": action,
        });
        self.send_authorized(
            http::Method::POST,
            &format!("{API}/moderation/automod/message"),
            Some(body),
        )
        .await
    }

    /// Lists this client's EventSub subscriptions, following pagination.
    pub async fn eventsub_subscriptions(&self) -> Result<Vec<serde_json::Value>> {
        let mut out = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..20 {
            let mut url = format!("{API}/eventsub/subscriptions");
            if let Some(c) = &cursor {
                url.push_str(&format!("?after={}", crate::twitch::oauth::urlencode(c)));
            }
            let data: serde_json::Value = self.get_json(&url).await?;
            if let Some(arr) = data["data"].as_array() {
                out.extend(arr.iter().cloned());
            }
            cursor = data["pagination"]["cursor"].as_str().map(str::to_string);
            if cursor.as_deref().is_none_or(str::is_empty) {
                break;
            }
        }
        Ok(out)
    }

    /// Deletes an EventSub subscription by id.
    pub async fn delete_eventsub_subscription(&self, id: &str) -> Result<()> {
        let url = format!(
            "{API}/eventsub/subscriptions?id={}",
            crate::twitch::oauth::urlencode(id)
        );
        self.send_authorized(http::Method::DELETE, &url, None).await
    }

    /// Creates an EventSub WebSocket subscription for the given session.
    pub async fn create_eventsub_subscription(
        &self,
        sub_type: &str,
        version: &str,
        condition: serde_json::Value,
        session_id: &str,
    ) -> Result<()> {
        let body = serde_json::json!({
            "type": sub_type,
            "version": version,
            "condition": condition,
            "transport": { "method": "websocket", "session_id": session_id },
        });
        self.send_authorized(
            http::Method::POST,
            &format!("{API}/eventsub/subscriptions"),
            Some(body),
        )
        .await
    }

    /// The streams of the channels currently streaming (Helix `/streams`,
    /// which returns only live channels).
    pub async fn live_streams(&self, logins: &[String]) -> Result<Vec<LiveStream>> {
        let mut live = Vec::new();
        for chunk in logins.chunks(100) {
            let q = chunk
                .iter()
                .map(|l| format!("user_login={}", crate::twitch::oauth::urlencode(l)))
                .collect::<Vec<_>>()
                .join("&");
            // Only 20 streams are returned by default.
            let url = format!("{API}/streams?first=100&{q}");
            let data: Data<Vec<LiveStream>> = self.get_json(&url).await?;
            live.extend(data.data);
        }
        Ok(live)
    }

    /// Live channels the signed-in user follows (`user:read:follows`), one
    /// page at a time; `after` is the previous page's cursor.
    pub async fn followed_streams(
        &self,
        user_id: &str,
        after: Option<&str>,
    ) -> Result<FollowedStreamsPage> {
        let mut url = format!(
            "{API}/streams/followed?user_id={}&first=100",
            crate::twitch::oauth::urlencode(user_id)
        );
        if let Some(cursor) = after {
            url.push_str(&format!(
                "&after={}",
                crate::twitch::oauth::urlencode(cursor)
            ));
        }
        let data: PagedData<Vec<FollowedStream>> = self.get_json(&url).await?;
        Ok(FollowedStreamsPage {
            streams: data.data,
            cursor: data.pagination.cursor.filter(|c| !c.is_empty()),
        })
    }

    /// All channels the signed-in user follows (`user:read:follows`), the
    /// latest follow first.
    pub async fn followed_channels(
        &self,
        user_id: &str,
        after: Option<&str>,
    ) -> Result<Page<FollowedChannel>> {
        let url = format!(
            "{API}/channels/followed?user_id={}&first=100",
            crate::twitch::oauth::urlencode(user_id)
        );
        self.page(url, after).await
    }

    /// The channels whose name or description fits `query`, live or not.
    pub async fn search_channels(
        &self,
        query: &str,
        after: Option<&str>,
    ) -> Result<Page<FoundChannel>> {
        let url = format!(
            "{API}/search/channels?first=30&query={}",
            crate::twitch::oauth::urlencode(query)
        );
        self.page(url, after).await
    }

    /// The part of the list at `url` that follows the cursor `after`.
    async fn page<T: serde::de::DeserializeOwned + Send + 'static>(
        &self,
        mut url: String,
        after: Option<&str>,
    ) -> Result<Page<T>> {
        if let Some(cursor) = after {
            url.push_str("&after=");
            url.push_str(&crate::twitch::oauth::urlencode(cursor));
        }
        let data: PagedData<Vec<T>> = self.get_json(&url).await?;
        let cursor = data.pagination.cursor.filter(|c| !c.is_empty());
        Ok(Page {
            // An empty part is the last, whatever Twitch says.
            cursor: cursor.filter(|_| !data.data.is_empty()),
            items: data.data,
        })
    }

    pub async fn user_by_login(&self, login: &str) -> Result<Option<User>> {
        let url = format!(
            "{API}/users?login={}",
            crate::twitch::oauth::urlencode(login)
        );
        let data: Data<Vec<User>> = self.get_json(&url).await?;
        Ok(data.data.into_iter().next())
    }

    pub async fn current_user(&self) -> Result<Option<User>> {
        let url = format!("{API}/users");
        let data: Data<Vec<User>> = self.get_json(&url).await?;
        Ok(data.data.into_iter().next())
    }

    /// Looks up users by id (Helix `/users?id=...`, up to 100 per call),
    /// returning id -> user. Used to resolve emote owner ids to channel logins.
    pub async fn users_by_ids(&self, ids: &[String]) -> Result<HashMap<String, User>> {
        let mut out = HashMap::new();
        for chunk in ids.chunks(100) {
            let q = chunk
                .iter()
                .map(|id| format!("id={}", crate::twitch::oauth::urlencode(id)))
                .collect::<Vec<_>>()
                .join("&");
            let url = format!("{API}/users?{q}");
            let data: Data<Vec<User>> = self.get_json(&url).await?;
            for user in data.data {
                out.insert(user.id.clone(), user);
            }
        }
        Ok(out)
    }

    /// Metadata for one clip, by its slug (id).
    pub async fn clip(&self, slug: &str) -> Result<Option<Clip>> {
        let url = format!("{API}/clips?id={}", crate::twitch::oauth::urlencode(slug));
        let data: Data<Vec<Clip>> = self.get_json(&url).await?;
        Ok(data.data.into_iter().next())
    }

    /// Makes a clip of what a live channel has just shown, and returns its slug
    /// (clips:edit). Twitch may take a few seconds to have it ready.
    pub async fn create_clip(&self, broadcaster_id: &str) -> Result<String> {
        #[derive(Deserialize)]
        struct Created {
            id: String,
        }
        let url = format!(
            "{API}/clips?broadcaster_id={}",
            crate::twitch::oauth::urlencode(broadcaster_id)
        );
        let bytes = self
            .send_authorized_for_body(http::Method::POST, &url, None)
            .await?;
        let data: Data<Vec<Created>> = serde_json::from_slice(&bytes)?;
        let clip = data.data.into_iter().next().context("no clip was made")?;
        Ok(clip.id)
    }

    /// The name of a game (category) by its id.
    pub async fn game_name(&self, id: &str) -> Result<Option<String>> {
        #[derive(Deserialize)]
        struct Game {
            name: String,
        }
        let url = format!("{API}/games?id={}", crate::twitch::oauth::urlencode(id));
        let data: Data<Vec<Game>> = self.get_json(&url).await?;
        Ok(data.data.into_iter().next().map(|g| g.name))
    }

    pub async fn global_emotes(&self) -> Result<Vec<Emote>> {
        let data: Data<Vec<Emote>> = self.get_json(&format!("{API}/chat/emotes/global")).await?;
        Ok(data.data)
    }

    pub async fn channel_emotes(&self, broadcaster_id: &str) -> Result<Vec<Emote>> {
        let data: Data<Vec<Emote>> = self
            .get_json(&format!(
                "{API}/chat/emotes?broadcaster_id={broadcaster_id}"
            ))
            .await?;
        Ok(data.data)
    }

    /// Emotes available to `user_id` across all channels (Helix
    /// `/chat/emotes/user`): Twitch's global emotes, the user's own channel
    /// emotes, and the sub emotes of every channel they are subscribed to
    /// (filtered by tier). Paginated; the image URL is built from the
    /// response's `template` (the items carry no image fields). `broadcaster_id`
    /// adds that broadcaster's follower emotes to the first page when the user
    /// follows them.
    pub async fn user_emotes(
        &self,
        user_id: &str,
        broadcaster_id: Option<&str>,
    ) -> Result<Vec<Emote>> {
        #[derive(Debug, Deserialize)]
        struct UserEmote {
            id: String,
            name: String,
            #[serde(default)]
            emote_type: String,
            #[serde(default)]
            owner_id: String,
        }
        #[derive(Debug, Deserialize)]
        struct Page {
            data: Vec<UserEmote>,
            template: String,
            #[serde(default)]
            pagination: Pagination,
        }
        let mut out = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..50 {
            let mut url = format!(
                "{API}/chat/emotes/user?user_id={}",
                crate::twitch::oauth::urlencode(user_id)
            );
            if let Some(bc) = broadcaster_id {
                url.push_str(&format!(
                    "&broadcaster_id={}",
                    crate::twitch::oauth::urlencode(bc)
                ));
            }
            if let Some(c) = &cursor {
                url.push_str(&format!("&after={}", crate::twitch::oauth::urlencode(c)));
            }
            let page: Page = self.get_json(&url).await?;
            for e in page.data {
                // Build the 2x CDN URL from the template: `static` (the
                // renderer upgrades static to the animated `default` when
                // available), dark theme, 2x scale.
                let url_2x = page
                    .template
                    .replace("{{id}}", &e.id)
                    .replace("{{format}}", "static")
                    .replace("{{theme_mode}}", "dark")
                    .replace("{{scale}}", "2.0");
                out.push(Emote {
                    id: e.id,
                    name: e.name,
                    images: EmoteImages { url_2x },
                    emote_type: e.emote_type,
                    owner_id: e.owner_id,
                });
            }
            cursor = page.pagination.cursor.filter(|c| !c.is_empty());
            if cursor.is_none() {
                break;
            }
        }
        Ok(out)
    }

    pub async fn global_badges(&self) -> Result<Vec<BadgeSet>> {
        let data: Data<Vec<BadgeSet>> = self.get_json(&format!("{API}/chat/badges/global")).await?;
        Ok(data.data)
    }

    pub async fn channel_badges(&self, broadcaster_id: &str) -> Result<Vec<BadgeSet>> {
        let data: Data<Vec<BadgeSet>> = self
            .get_json(&format!(
                "{API}/chat/badges?broadcaster_id={broadcaster_id}"
            ))
            .await?;
        Ok(data.data)
    }
}

#[cfg(test)]
mod retry_tests {
    use super::*;
    use std::sync::Mutex;

    /// Accepts only the token `fresh`; refuses others with this body.
    struct FakeTwitch(&'static str);

    impl HttpClient for FakeTwitch {
        fn user_agent(&self) -> Option<&http::HeaderValue> {
            None
        }

        fn proxy(&self) -> Option<&http_client::Url> {
            None
        }

        fn send(
            &self,
            req: http::Request<AsyncBody>,
        ) -> futures::future::BoxFuture<'static, Result<http::Response<AsyncBody>>> {
            let (status, body) = match req.headers()["Authorization"].to_str() {
                Ok("Bearer fresh") => (200, r#"{"data":[]}"#),
                _ => (401, self.0),
            };
            Box::pin(async move {
                Ok(http::Response::builder()
                    .status(status)
                    .body(AsyncBody::from(body.to_string()))?)
            })
        }
    }

    /// Whether a request with the token `old` succeeds when it is refused with
    /// `body`, and which tokens were to be replaced.
    fn request(body: &'static str) -> (bool, Vec<String>) {
        let replaced = Arc::new(Mutex::new(Vec::new()));
        let seen = replaced.clone();
        let helix = Helix::new("id", "old", Arc::new(FakeTwitch(body))).with_refresher(Arc::new(
            move |rejected: &str| {
                seen.lock().unwrap().push(rejected.to_string());
                Some("fresh".into())
            },
        ));
        let ok = smol::block_on(helix.current_user()).is_ok();
        (ok, replaced.lock().unwrap().clone())
    }

    #[test]
    fn a_rejected_token_is_replaced() {
        assert_eq!(
            request(r#"{"status":401,"message":"Invalid OAuth token"}"#),
            (true, vec!["old".to_string()])
        );
        // A new token would lack the scope too.
        assert_eq!(
            request(r#"{"status":401,"message":"Missing scope: user:read:emotes"}"#),
            (false, vec![])
        );
    }
}
