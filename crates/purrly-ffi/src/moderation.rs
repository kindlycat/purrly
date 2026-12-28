//! What moderators do about a message and its sender.

use std::sync::Arc;

use http_client::HttpClient;
use purrly_core::command::parse_duration;
use purrly_core::net::retry::StatusError;
use purrly_core::twitch::Helix;
use purrly_core::twitch::oauth::MODERATION_SCOPES;

use crate::account::Account;

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum Moderation {
    /// Pins the message with this id until the stream ends, in place of the one
    /// pinned so far.
    Pin { message: String },
    /// Deletes the message with this id.
    Delete { message: String },
    /// Mutes a user for so many seconds; see `timeout_secs`. `user_id` may be
    /// empty.
    Timeout {
        login: String,
        user_id: String,
        secs: u64,
    },
    /// Bans a user for good. `user_id` may be empty.
    Ban { login: String, user_id: String },
    /// Ends the ban or timeout of a user. `user_id` may be empty.
    Unban { login: String, user_id: String },
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, uniffi::Error)]
pub enum ModerationError {
    #[error("not signed in")]
    SignedOut,
    /// The user signed in before the app asked for this. They have to sign in
    /// again.
    #[error("the sign-in does not allow it")]
    NotAllowed,
    /// Twitch does not do it, for a `reason` in English.
    #[error("refused: {reason}")]
    Refused { reason: String },
    #[error("it could not be done")]
    Failed,
}

/// The longest that Twitch takes: two weeks.
const MAX_TIMEOUT_SECS: u64 = 14 * 24 * 60 * 60;

/// The seconds of a typed timeout: a number of them, or like `10m` or `1h30m`.
/// `None` if it is no duration that Twitch takes.
#[uniffi::export]
pub fn timeout_secs(typed: String) -> Option<u64> {
    parse_duration(&typed).filter(|secs| (1..=MAX_TIMEOUT_SECS).contains(secs))
}

/// Does it in the channel with the id `channel`.
pub async fn moderate(
    account: &Arc<Account>,
    http: &Arc<dyn HttpClient>,
    channel: &str,
    action: Moderation,
) -> Result<(), ModerationError> {
    let current = account.current().ok_or(ModerationError::SignedOut)?;
    if !current.tokens.allow(MODERATION_SCOPES) {
        return Err(ModerationError::NotAllowed);
    }
    let helix = account.helix(http).ok_or(ModerationError::SignedOut)?;
    let done = run(&helix, channel, &current.id, action).await;
    done.map_err(|error| match refusal(&error) {
        Some(reason) => ModerationError::Refused { reason },
        None => ModerationError::Failed,
    })
}

async fn run(helix: &Helix, channel: &str, me: &str, action: Moderation) -> anyhow::Result<()> {
    enum Change {
        Ban(Option<u64>),
        Unban,
    }
    let (login, user_id, change) = match action {
        Moderation::Pin { message } => return helix.pin_message(channel, me, &message).await,
        Moderation::Delete { message } => {
            return helix.delete_chat_message(channel, me, &message).await;
        }
        Moderation::Timeout {
            login,
            user_id,
            secs,
        } => (login, user_id, Change::Ban(Some(secs))),
        Moderation::Ban { login, user_id } => (login, user_id, Change::Ban(None)),
        Moderation::Unban { login, user_id } => (login, user_id, Change::Unban),
    };
    let user_id = if user_id.is_empty() {
        let user = helix.user_by_login(&login).await?;
        user.ok_or_else(|| anyhow::anyhow!("no user {login}"))?.id
    } else {
        user_id
    };
    match change {
        Change::Ban(secs) => helix.ban_chat_user(channel, me, &user_id, secs, None).await,
        Change::Unban => helix.unban_chat_user(channel, me, &user_id).await,
    }
}

/// Why Twitch does not do it, unless it may when it is tried again.
fn refusal(error: &anyhow::Error) -> Option<String> {
    let error = error.downcast_ref::<StatusError>()?;
    if !matches!(error.status.as_u16(), 400 | 403 | 404 | 409) {
        return None;
    }
    let body: serde_json::Value = serde_json::from_str(&error.body).ok()?;
    let reason = body["message"].as_str()?;
    (!reason.is_empty()).then(|| reason.to_string())
}
