//! The requests behind the chat commands.

use anyhow::Result;
use http_client::http::Method;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::{API, Data, Helix, PagedData};
use crate::twitch::oauth::urlencode;

/// A user the signed-in user blocked.
#[derive(Debug, Clone, Deserialize)]
pub struct BlockedUser {
    pub user_id: String,
    #[serde(default)]
    pub user_login: String,
    #[serde(default)]
    pub display_name: String,
}

/// A game or another category of streams.
#[derive(Debug, Clone, Deserialize)]
pub struct Category {
    pub id: String,
    pub name: String,
}

/// The address of `path` with `query`, whose values are encoded here.
fn url(path: &str, query: &[(&str, &str)]) -> String {
    let query: Vec<String> = query
        .iter()
        .map(|(key, value)| format!("{key}={}", urlencode(value)))
        .collect();
    format!("{API}/{path}?{}", query.join("&"))
}

/// The address of a request made in a channel as one of its moderators.
fn moderator_url(path: &str, channel: &str, me: &str) -> String {
    url(path, &[("broadcaster_id", channel), ("moderator_id", me)])
}

impl Helix {
    /// The users the signed-in user blocked (user:manage:blocked_users).
    pub async fn blocked_users(&self, me: &str) -> Result<Vec<BlockedUser>> {
        self.all_pages("users/blocks", me).await
    }

    /// The names of the moderators of the signed-in user's channel
    /// (channel:manage:moderators).
    pub async fn moderators(&self, me: &str) -> Result<Vec<String>> {
        self.role_names("moderation/moderators", me).await
    }

    /// The names of the VIPs of the signed-in user's channel
    /// (channel:manage:vips).
    pub async fn vips(&self, me: &str) -> Result<Vec<String>> {
        self.role_names("channels/vips", me).await
    }

    async fn role_names(&self, path: &str, me: &str) -> Result<Vec<String>> {
        #[derive(Deserialize)]
        struct User {
            user_name: String,
        }
        let users: Vec<User> = self.all_pages(path, me).await?;
        Ok(users.into_iter().map(|user| user.user_name).collect())
    }

    /// Everything a list of the signed-in user's channel holds.
    async fn all_pages<T: DeserializeOwned + Send + 'static>(
        &self,
        path: &str,
        me: &str,
    ) -> Result<Vec<T>> {
        let first = url(path, &[("broadcaster_id", me), ("first", "100")]);
        let mut items = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..100 {
            let after = cursor.map(|c| format!("&after={}", urlencode(&c)));
            let page: PagedData<Vec<T>> = self
                .get_json(&format!("{first}{}", after.unwrap_or_default()))
                .await?;
            items.extend(page.data);
            cursor = page.pagination.cursor.filter(|c| !c.is_empty());
            if cursor.is_none() {
                break;
            }
        }
        Ok(items)
    }

    /// Blocks a user, or no longer (user:manage:blocked_users).
    pub async fn set_blocked(&self, user_id: &str, blocked: bool) -> Result<()> {
        let method = if blocked { Method::PUT } else { Method::DELETE };
        let url = url("users/blocks", &[("target_user_id", user_id)]);
        self.send_authorized(method, &url, None).await
    }

    /// Makes a user a moderator of the signed-in user's channel, or no longer
    /// (channel:manage:moderators).
    pub async fn set_moderator(&self, me: &str, user_id: &str, grant: bool) -> Result<()> {
        self.set_role("moderation/moderators", me, user_id, grant)
            .await
    }

    /// Makes a user a VIP of the signed-in user's channel, or no longer
    /// (channel:manage:vips).
    pub async fn set_vip(&self, me: &str, user_id: &str, grant: bool) -> Result<()> {
        self.set_role("channels/vips", me, user_id, grant).await
    }

    async fn set_role(&self, path: &str, me: &str, user_id: &str, grant: bool) -> Result<()> {
        let method = if grant { Method::POST } else { Method::DELETE };
        let url = url(path, &[("broadcaster_id", me), ("user_id", user_id)]);
        self.send_authorized(method, &url, None).await
    }

    /// Sends a whisper (user:manage:whispers).
    pub async fn whisper(&self, me: &str, user_id: &str, message: &str) -> Result<()> {
        let url = url("whispers", &[("from_user_id", me), ("to_user_id", user_id)]);
        let body = json!({ "message": message });
        self.send_authorized(Method::POST, &url, Some(body)).await
    }

    /// Changes the color of the signed-in user's name (user:manage:chat_color).
    pub async fn set_name_color(&self, me: &str, color: &str) -> Result<()> {
        let url = url("chat/color", &[("user_id", me), ("color", color)]);
        self.send_authorized(Method::PUT, &url, None).await
    }

    /// Warns a user, who can't chat until accepting it
    /// (moderator:manage:warnings).
    pub async fn warn(&self, channel: &str, me: &str, user_id: &str, reason: &str) -> Result<()> {
        let url = moderator_url("moderation/warnings", channel, me);
        let body = json!({ "data": { "user_id": user_id, "reason": reason } });
        self.send_authorized(Method::POST, &url, Some(body)).await
    }

    /// Deletes all messages in a chat (moderator:manage:chat_messages).
    pub async fn clear_chat(&self, channel: &str, me: &str) -> Result<()> {
        let url = moderator_url("moderation/chat", channel, me);
        self.send_authorized(Method::DELETE, &url, None).await
    }

    /// Turns Shield Mode on or off (moderator:manage:shield_mode).
    pub async fn set_shield_mode(&self, channel: &str, me: &str, on: bool) -> Result<()> {
        let url = moderator_url("moderation/shield_mode", channel, me);
        let body = json!({ "is_active": on });
        self.send_authorized(Method::PUT, &url, Some(body)).await
    }

    /// Changes the given chat settings (moderator:manage:chat_settings).
    pub async fn update_chat_settings(
        &self,
        channel: &str,
        me: &str,
        settings: Value,
    ) -> Result<()> {
        let url = moderator_url("chat/settings", channel, me);
        self.send_authorized(Method::PATCH, &url, Some(settings))
            .await
    }

    /// Sends an announcement (moderator:manage:announcements).
    pub async fn announce(
        &self,
        channel: &str,
        me: &str,
        message: &str,
        color: &str,
    ) -> Result<()> {
        let url = moderator_url("chat/announcements", channel, me);
        let body = json!({ "message": message, "color": color });
        self.send_authorized(Method::POST, &url, Some(body)).await
    }

    /// Recommends a streamer to the viewers (moderator:manage:shoutouts).
    pub async fn shoutout(&self, channel: &str, me: &str, user_id: &str) -> Result<()> {
        let url = url(
            "chat/shoutouts",
            &[
                ("from_broadcaster_id", channel),
                ("to_broadcaster_id", user_id),
                ("moderator_id", me),
            ],
        );
        self.send_authorized(Method::POST, &url, None).await
    }

    /// Gives a user a suspicious `status` (`ACTIVE_MONITORING` or
    /// `RESTRICTED`), or takes it away (moderator:manage:suspicious_users).
    pub async fn set_suspicious(
        &self,
        channel: &str,
        me: &str,
        user_id: &str,
        status: Option<&str>,
    ) -> Result<()> {
        const PATH: &str = "moderation/suspicious_users";
        let Some(status) = status else {
            let url = url(
                PATH,
                &[
                    ("broadcaster_id", channel),
                    ("moderator_id", me),
                    ("user_id", user_id),
                ],
            );
            return self.send_authorized(Method::DELETE, &url, None).await;
        };
        let body = json!({ "user_id": user_id, "status": status });
        self.send_authorized(Method::POST, &moderator_url(PATH, channel, me), Some(body))
            .await
    }

    /// Starts the countdown to a raid (channel:manage:raids).
    pub async fn start_raid(&self, me: &str, user_id: &str) -> Result<()> {
        let url = url(
            "raids",
            &[("from_broadcaster_id", me), ("to_broadcaster_id", user_id)],
        );
        self.send_authorized(Method::POST, &url, None).await
    }

    /// Cancels a raid that has not started (channel:manage:raids).
    pub async fn cancel_raid(&self, me: &str) -> Result<()> {
        let url = url("raids", &[("broadcaster_id", me)]);
        self.send_authorized(Method::DELETE, &url, None).await
    }

    /// Runs an ad break and returns its length in seconds, which Twitch may
    /// have shortened (channel:edit:commercial).
    pub async fn start_commercial(&self, me: &str, secs: u64) -> Result<u64> {
        #[derive(Deserialize)]
        struct Commercial {
            length: u64,
        }
        let body = json!({ "broadcaster_id": me, "length": secs });
        let url = format!("{API}/channels/commercial");
        let answer = self
            .send_authorized_for_body(Method::POST, &url, Some(body))
            .await?;
        let started: Data<Vec<Commercial>> = serde_json::from_slice(&answer)?;
        Ok(started.data.first().map_or(secs, |c| c.length))
    }

    /// Marks the current moment of a stream (channel:manage:broadcast).
    pub async fn create_marker(&self, channel: &str, description: &str) -> Result<()> {
        let mut body = json!({ "user_id": channel });
        if !description.is_empty() {
            body["description"] = description.into();
        }
        let url = format!("{API}/streams/markers");
        self.send_authorized(Method::POST, &url, Some(body)).await
    }

    /// Changes properties of the signed-in user's channel, such as `title` and
    /// `game_id` (channel:manage:broadcast).
    pub async fn update_channel(&self, me: &str, properties: Value) -> Result<()> {
        let url = url("channels", &[("broadcaster_id", me)]);
        self.send_authorized(Method::PATCH, &url, Some(properties))
            .await
    }

    /// The category called exactly `name`.
    pub async fn category_named(&self, name: &str) -> Result<Option<Category>> {
        let found: Data<Vec<Category>> = self.get_json(&url("games", &[("name", name)])).await?;
        Ok(found.data.into_iter().next())
    }

    /// The categories matching `query`, best first.
    pub async fn search_categories(&self, query: &str) -> Result<Vec<Category>> {
        let url = url("search/categories", &[("query", query), ("first", "100")]);
        let found: Data<Vec<Category>> = self.get_json(&url).await?;
        Ok(found.data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_in_addresses_are_encoded() {
        assert_eq!(
            url("chat/color", &[("user_id", "1"), ("color", "#9146FF")]),
            format!("{API}/chat/color?user_id=1&color=%239146FF")
        );
    }
}
