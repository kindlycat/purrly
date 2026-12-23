//! Twitch Helix API client (users, chat settings, emotes, badges) plus the
//! emote/badge lookup tables used by the chat renderer.

pub mod eventsub;
pub mod irc;
pub mod oauth;
pub mod recent;

use std::collections::HashMap;

use std::sync::Arc;

use anyhow::{Context as _, Result, anyhow};
use gpui_kit::http_client::{AsyncBody, HttpClient, Request, http};
use serde::Deserialize;

const API: &str = "https://api.twitch.tv/helix";

#[derive(Debug, Clone, Deserialize)]
pub struct User {
    pub id: String,
    pub login: String,
    pub display_name: String,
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

#[derive(Debug, Clone, Deserialize)]
pub struct Emote {
    pub id: String,
    pub name: String,
    pub images: EmoteImages,
    /// Twitch's emote type (`subscriptions`, `follower`, `globals`, `smilies`,
    /// `rewards`, ...); empty for third-party emotes.
    #[serde(default)]
    pub emote_type: String,
    /// The ID of the broadcaster who owns the emote; empty when unknown.
    #[serde(default)]
    pub owner_id: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct EmoteImages {
    pub url_2x: String,
}

#[derive(Debug, Clone, Deserialize, serde::Serialize)]
pub struct BadgeSet {
    pub set_id: String,
    pub versions: Vec<BadgeVersion>,
}

#[derive(Debug, Clone, Deserialize, serde::Serialize)]
pub struct BadgeVersion {
    pub id: String,
    pub image_url_4x: String,
}

/// Which Twitch emote set a Twitch emote belongs to: Twitch's global set, or
/// a channel's own set (sub/follower emotes; the live channel or the signed-in
/// user's own channel). Shown in the emote tooltip ("Twitch Global" /
/// "Twitch <channel>").
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TwitchEmoteScope {
    Global,
    /// The channel whose emote set this is, by login (empty when unknown).
    Channel(String),
}

#[derive(Debug, Default, Clone)]
pub struct EmoteRegistry {
    pub by_name: HashMap<String, Emote>,
    pub by_id: HashMap<String, Emote>,
    pub badges: HashMap<String, String>, // "set_id/version" -> image URL (4x source)
    /// Source image pixel size per emote name (aspect ratio for display);
    /// emotes without an entry are square.
    pub dims: HashMap<String, (u32, u32)>,
    /// Third-party zero-width emotes (drawn over the preceding emote), by name.
    pub zero_width: std::collections::HashSet<String>,
    /// Where each emote comes from (7TV / BTTV / FFZ / Twitch), by name.
    pub sources: HashMap<String, crate::emotes::EmoteSource>,
    /// For Twitch emotes: which Twitch set they belong to (global or a
    /// channel), by name. Absent for third-party emotes.
    pub twitch_scope: HashMap<String, TwitchEmoteScope>,
}

impl EmoteRegistry {
    /// Inserts Twitch emotes that all belong to `scope` (Twitch's global set,
    /// or one channel's own set).
    pub fn insert_emotes_scoped(&mut self, emotes: Vec<Emote>, scope: TwitchEmoteScope) {
        for e in emotes {
            // Twitch does not send emote dimensions; take the aspect ratio
            // from the cached image when it is on disk (third-party sets
            // carry their own, see `insert_third_party`).
            let e_url = crate::images::cache::animated_url(&e.images.url_2x);
            if !self.dims.contains_key(&e.name)
                && let Some(dims) = crate::images::cache::image_dims(&e_url)
            {
                self.dims.insert(e.name.clone(), dims);
            }
            self.sources
                .insert(e.name.clone(), crate::emotes::EmoteSource::Twitch);
            self.twitch_scope.insert(e.name.clone(), scope.clone());
            self.by_id.insert(e.id.clone(), e.clone());
            self.by_name.insert(e.name.clone(), e);
        }
    }

    /// The pixel size of emote `name`, for aspect-ratio scaling. Twitch
    /// sends no dimensions, so those are read (once) from the cached image
    /// file; `None` while the image has not been downloaded yet.
    pub fn emote_dims(&self, name: &str) -> Option<(u32, u32)> {
        if let Some(dims) = self.dims.get(name) {
            return Some(*dims);
        }
        let url = crate::images::cache::animated_url(&self.by_name.get(name)?.images.url_2x);
        crate::images::cache::image_dims(&url)
    }

    /// Inserts third-party (7TV / BTTV / FFZ) emotes, keeping their source
    /// image dimensions and zero-width flag.
    pub fn insert_third_party(&mut self, emotes: Vec<crate::emotes::Emote>) {
        for e in emotes {
            if e.width > 0 && e.height > 0 {
                self.dims.insert(e.name.clone(), (e.width, e.height));
            }
            if e.zero_width {
                self.zero_width.insert(e.name.clone());
            }
            self.sources.insert(e.name.clone(), e.source());
            self.twitch_scope.remove(&e.name);
            let emote = Emote {
                id: e.id,
                name: e.name.clone(),
                images: EmoteImages { url_2x: e.url },
                emote_type: String::new(),
                owner_id: String::new(),
            };
            self.by_id.insert(emote.id.clone(), emote.clone());
            self.by_name.insert(emote.name.clone(), emote);
        }
    }

    /// Inserts or replaces a single third-party (live-updated 7TV) emote.
    /// A previous emote with the same id under another name is renamed.
    pub fn upsert_third_party(&mut self, e: crate::emotes::Emote) {
        if let Some(old) = self.by_id.get(&e.id).cloned()
            && old.name != e.name
        {
            self.remove_third_party_emote(&e.id, &old.name);
        }
        if e.width > 0 && e.height > 0 {
            self.dims.insert(e.name.clone(), (e.width, e.height));
        }
        if e.zero_width {
            self.zero_width.insert(e.name.clone());
        } else {
            self.zero_width.remove(&e.name);
        }
        self.sources.insert(e.name.clone(), e.source());
        self.twitch_scope.remove(&e.name);
        let emote = Emote {
            id: e.id,
            name: e.name.clone(),
            images: EmoteImages { url_2x: e.url },
            emote_type: String::new(),
            owner_id: String::new(),
        };
        self.by_id.insert(emote.id.clone(), emote.clone());
        self.by_name.insert(emote.name.clone(), emote);
    }

    /// Which Twitch emote set `name` belongs to (global / a channel), when it
    /// is a known Twitch emote.
    pub fn twitch_scope_of(&self, name: &str) -> Option<&TwitchEmoteScope> {
        self.twitch_scope.get(name)
    }

    /// Where emote `name` comes from; falls back to the image host when no
    /// source was recorded (e.g. a registry built before sources were kept).
    pub fn source_of(&self, name: &str) -> Option<crate::emotes::EmoteSource> {
        if let Some(source) = self.sources.get(name) {
            return Some(*source);
        }
        let url = &self.by_name.get(name)?.images.url_2x;
        Some(crate::emotes::source_from_url(url))
    }

    /// Removes every Twitch emote (global, account-wide and channel sets),
    /// keeping third-party emotes and badges. Used to rebuild the Twitch part
    /// of the registry from the account store and the channel's own set when
    /// the account's emotes change (login / logout / F5).
    pub fn remove_twitch_emotes(&mut self) {
        let names: Vec<String> = self
            .by_name
            .iter()
            .filter(|(name, _)| self.source_of(name) == Some(crate::emotes::EmoteSource::Twitch))
            .map(|(name, _)| name.clone())
            .collect();
        for name in names {
            if let Some(e) = self.by_name.remove(&name) {
                self.by_id.remove(&e.id);
            }
            self.dims.remove(&name);
            self.zero_width.remove(&name);
            self.sources.remove(&name);
            self.twitch_scope.remove(&name);
        }
    }

    /// Removes a third-party emote (e.g. pulled from a 7TV emote set) when
    /// `id` still belongs to it (a same-named emote from another source is
    /// left alone).
    pub fn remove_third_party_emote(&mut self, id: &str, name: &str) {
        self.by_id.remove(id);
        if self.by_name.get(name).is_some_and(|e| e.id == id) {
            self.by_name.remove(name);
            self.dims.remove(name);
            self.zero_width.remove(name);
            self.sources.remove(name);
            self.twitch_scope.remove(name);
        }
    }

    pub fn insert_badges(&mut self, sets: Vec<BadgeSet>) {
        for set in sets {
            for v in set.versions {
                self.badges
                    // 4x source: drawn at 18 logical px it stays crisp on
                    // high-density displays (72px downscaled to the physical
                    // pixel box).
                    .insert(format!("{}/{}", set.set_id, v.id), v.image_url_4x.clone());
            }
        }
    }

    pub fn badge_url(&self, set: &str, version: &str) -> Option<&str> {
        self.badges
            .get(&format!("{set}/{version}"))
            .map(|s| s.as_str())
    }
}

/// Refreshes the user's access token (blocking; called on a 401) and returns
/// the new token, or `None` when there is no refresh token / the refresh
/// failed. Set on [`Helix`] so a request made after the access token's ~1
/// hour lifetime refreshes and retries once instead of failing with 401.
pub type TokenRefresher = Arc<dyn Fn() -> Option<String> + Send + Sync>;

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

    /// The token to use for a retry after a 401: the refreshed one from
    /// `refresher`, or `None` when no refresh is possible.
    async fn refreshed_token(&self) -> Option<String> {
        let refresher = self.refresher.clone()?;
        smol::unblock(move || refresher()).await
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

    async fn get_json<T: serde::de::DeserializeOwned>(&self, url: &str) -> Result<T> {
        use futures_lite::io::AsyncReadExt as _;
        let mut resp = self.send_get(url, &self.token).await?;
        if resp.status() == http::StatusCode::UNAUTHORIZED
            && let Some(token) = self.refreshed_token().await
        {
            resp = self.send_get(url, &token).await?;
        }
        let status = resp.status();
        let mut body = resp.into_body();
        let mut bytes = Vec::new();
        body.read_to_end(&mut bytes).await?;
        if !status.is_success() {
            return Err(anyhow!(
                "HTTP {status}: {}",
                String::from_utf8_lossy(&bytes)
            ));
        }
        serde_json::from_slice(&bytes).with_context(|| {
            format!(
                "bad json: {}",
                String::from_utf8_lossy(&bytes[..bytes.len().min(200)])
            )
        })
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
        use futures_lite::io::AsyncReadExt as _;
        let mut resp = self
            .send_authorized_once(&method, url, &self.token, json_body.as_ref())
            .await?;
        if resp.status() == http::StatusCode::UNAUTHORIZED
            && let Some(token) = self.refreshed_token().await
        {
            resp = self
                .send_authorized_once(&method, url, &token, json_body.as_ref())
                .await?;
        }
        let status = resp.status();
        let mut body = resp.into_body();
        let mut bytes = Vec::new();
        body.read_to_end(&mut bytes).await?;
        if !status.is_success() {
            return Err(anyhow!(
                "HTTP {status}: {}",
                String::from_utf8_lossy(&bytes[..bytes.len().min(300)])
            ));
        }
        Ok(())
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

    /// The logins of the channels currently streaming (Helix `/streams`,
    /// which returns only live channels).
    pub async fn live_streams(&self, logins: &[String]) -> Result<Vec<String>> {
        #[derive(Deserialize)]
        struct Stream {
            user_login: String,
        }
        let mut live = Vec::new();
        for chunk in logins.chunks(100) {
            let q = chunk
                .iter()
                .map(|l| format!("user_login={}", crate::twitch::oauth::urlencode(l)))
                .collect::<Vec<_>>()
                .join("&");
            let url = format!("{API}/streams?{q}");
            let data: Data<Vec<Stream>> = self.get_json(&url).await?;
            live.extend(data.data.into_iter().map(|s| s.user_login));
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
