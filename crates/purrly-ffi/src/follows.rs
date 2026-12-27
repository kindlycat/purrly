//! The channels that the account follows and that are live.

use std::collections::HashSet;
use std::sync::Arc;

use http_client::{HttpClient, http::StatusCode};
use purrly_core::chat::names::NameStyle;
use purrly_core::net::retry::StatusError;
use purrly_core::twitch::FollowedStream;

use crate::account::Account;

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct LiveChannel {
    pub login: String,
    pub name: String,
    pub title: String,
    /// Empty when the streamer has not set one.
    pub game: String,
    pub viewers: u32,
    /// The address of a recent picture of the stream, 320 by 180 pixels.
    pub picture: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error, uniffi::Error)]
pub enum FollowsError {
    #[error("the channels could not be loaded")]
    Failed,
}

impl From<FollowedStream> for LiveChannel {
    fn from(stream: FollowedStream) -> Self {
        let picture = stream.thumbnail_url.replace("{width}", "320");
        Self {
            name: NameStyle::current().full(&stream.user_name, &stream.user_login),
            login: stream.user_login,
            title: stream.title,
            game: stream.game_name,
            viewers: stream.viewer_count.try_into().unwrap_or(u32::MAX),
            picture: picture.replace("{height}", "180"),
        }
    }
}

/// Which of the channels `logins` are live.
pub async fn live_among(
    account: &Arc<Account>,
    http: &Arc<dyn HttpClient>,
    logins: &[String],
) -> Result<Vec<String>, FollowsError> {
    let helix = account.helix(http).ok_or(FollowsError::Failed)?;
    let live = helix.live_streams(logins).await;
    let live = live.map_err(|_| FollowsError::Failed)?;
    Ok(live
        .into_iter()
        .map(|s| s.user_login.to_lowercase())
        .collect())
}

/// Of 100 channels each. More are not worth the wait.
const MAX_PAGES: usize = 10;

/// All of them, those with the most viewers first.
pub async fn live(
    account: &Arc<Account>,
    http: &Arc<dyn HttpClient>,
) -> Result<Vec<LiveChannel>, FollowsError> {
    let user = account.current().ok_or(FollowsError::Failed)?.id;
    let mut channels: Vec<LiveChannel> = Vec::new();
    // A channel may move to the next page between two requests.
    let mut seen = HashSet::new();
    let mut after = None;
    for _ in 0..MAX_PAGES {
        // Each time anew: its token may have been replaced.
        let helix = account.helix(http).ok_or(FollowsError::Failed)?;
        let page = match helix.followed_streams(&user, after.as_deref()).await {
            Ok(page) => page,
            Err(error) => {
                let status = error.downcast_ref::<StatusError>().map(|e| e.status);
                if status == Some(StatusCode::UNAUTHORIZED) {
                    // The sign-in may have ended, which the user should hear.
                    let (account, http) = (account.clone(), http.clone());
                    smol::spawn(async move { account.check(&http).await }).detach();
                }
                return Err(FollowsError::Failed);
            }
        };
        let new = page.streams.into_iter().map(LiveChannel::from);
        channels.extend(new.filter(|channel| seen.insert(channel.login.clone())));
        after = page.cursor;
        if after.is_none() {
            break;
        }
    }
    channels.sort_by_key(|channel| std::cmp::Reverse(channel.viewers));
    Ok(channels)
}
