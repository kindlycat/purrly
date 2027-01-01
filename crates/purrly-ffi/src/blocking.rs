//! The block list of the account.

use std::sync::Arc;

use http_client::HttpClient;
use purrly_core::twitch::Helix;
use purrly_core::twitch::oauth::BLOCK_SCOPES;

use crate::Client;
use crate::account::{Account, Saved};
use crate::moderation::{ModerationError, error};

/// A user that the account blocked.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct Blocked {
    pub user_id: String,
    pub login: String,
    pub name: String,
}

#[uniffi::export]
impl Client {
    /// Blocks a user, or no longer. Their messages are then hidden in the open
    /// channels that the user does not moderate; those hidden so far do not come
    /// back when unblocked. `user_id` may be empty.
    pub async fn set_blocked(
        &self,
        user_id: String,
        login: String,
        blocked: bool,
    ) -> Result<(), ModerationError> {
        set_blocked(&self.account, &self.http, user_id, login, blocked).await
    }

    /// Whether the account blocked the user with this id, as far as it is known.
    pub fn is_blocked(&self, user_id: String) -> bool {
        self.account.blocked().contains(&user_id)
    }

    /// The users that the account blocked, as Twitch lists them. The chats use that
    /// list from now on, too: it may have changed elsewhere, such as on twitch.tv.
    pub async fn blocked_users(&self) -> Result<Vec<Blocked>, ModerationError> {
        blocked_users(&self.account, &self.http).await
    }
}

pub(crate) async fn blocked_users(
    account: &Arc<Account>,
    http: &Arc<dyn HttpClient>,
) -> Result<Vec<Blocked>, ModerationError> {
    let (current, helix) = allowed(account, http)?;
    let before = account.blocked();
    let users = helix.blocked_users(&current.id).await.map_err(error)?;
    let ids = users.iter().map(|user| user.user_id.clone()).collect();
    account.note_all_blocked(&current.id, &before, ids);
    let users = users.into_iter().map(|user| Blocked {
        user_id: user.user_id,
        login: user.user_login,
        name: user.display_name,
    });
    Ok(users.collect())
}

fn allowed(
    account: &Arc<Account>,
    http: &Arc<dyn HttpClient>,
) -> Result<(Saved, Helix), ModerationError> {
    let current = account.current().ok_or(ModerationError::SignedOut)?;
    if !current.tokens.allow(BLOCK_SCOPES) {
        return Err(ModerationError::NotAllowed);
    }
    let helix = account.helix(http).ok_or(ModerationError::SignedOut)?;
    Ok((current, helix))
}

pub(crate) async fn set_blocked(
    account: &Arc<Account>,
    http: &Arc<dyn HttpClient>,
    user_id: String,
    login: String,
    blocked: bool,
) -> Result<(), ModerationError> {
    let (current, helix) = allowed(account, http)?;
    let user_id = if user_id.is_empty() {
        let user = helix.user_by_login(&login).await.map_err(error)?;
        user.ok_or(ModerationError::Failed)?.id
    } else {
        user_id
    };
    helix.set_blocked(&user_id, blocked).await.map_err(error)?;
    account.note_blocked(&current.id, user_id, blocked);
    Ok(())
}
