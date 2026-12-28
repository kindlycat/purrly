//! The channels that the account follows and that are live, and the search for
//! others.

use std::collections::HashSet;
use std::sync::Arc;

use http_client::{HttpClient, http::StatusCode};
use purrly_core::chat::names::NameStyle;
use purrly_core::net::retry::StatusError;
use purrly_core::twitch::FollowedStream;
use purrly_core::twitch::FoundChannel;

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

/// The sign-in may have ended if `error` says so, which the user should hear.
fn check_sign_in(error: &anyhow::Error, account: &Arc<Account>, http: &Arc<dyn HttpClient>) {
    let status = error.downcast_ref::<StatusError>().map(|e| e.status);
    if status == Some(StatusCode::UNAUTHORIZED) {
        let (account, http) = (account.clone(), http.clone());
        smol::spawn(async move { account.check(&http).await }).detach();
    }
}

/// A channel to suggest while its name is typed.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ChannelSuggestion {
    pub login: String,
    pub name: String,
    /// What was streamed last. May be empty.
    pub game: String,
    pub live: bool,
    /// The address of the channel's picture.
    pub picture: String,
}

impl From<FoundChannel> for ChannelSuggestion {
    fn from(channel: FoundChannel) -> Self {
        Self {
            name: NameStyle::current().full(&channel.display_name, &channel.broadcaster_login),
            login: channel.broadcaster_login,
            game: channel.game_name,
            live: channel.is_live,
            picture: channel.thumbnail_url,
        }
    }
}

/// Channels that fit `query`, the best first.
pub async fn search(
    account: &Arc<Account>,
    http: &Arc<dyn HttpClient>,
    query: &str,
) -> Result<Vec<ChannelSuggestion>, FollowsError> {
    let helix = account.helix(http).ok_or(FollowsError::Failed)?;
    let mut found = helix.search_channels(query, None).await.map_err(|error| {
        check_sign_in(&error, account, http);
        FollowsError::Failed
    })?;
    sort_found(&mut found.items, query);
    let channels = found.items.into_iter().map(ChannelSuggestion::from);
    Ok(channels.collect())
}

/// Twitch also finds channels by their description, often before those whose
/// name begins with what was typed.
fn sort_found(found: &mut [FoundChannel], query: &str) {
    let query = query.to_lowercase();
    found.sort_by_key(|channel| {
        let login = channel.broadcaster_login.to_lowercase();
        let fits =
            login.starts_with(&query) || channel.display_name.to_lowercase().starts_with(&query);
        (login != query, !fits, !channel.is_live)
    });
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
                check_sign_in(&error, account, http);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn found_channels_that_begin_with_the_query_come_first() {
        let channel = |login: &str, is_live| FoundChannel {
            broadcaster_login: login.into(),
            display_name: login.into(),
            game_name: String::new(),
            is_live,
            thumbnail_url: String::new(),
        };
        let mut found = vec![
            channel("the_cat", true),
            channel("cats", false),
            channel("catlive", true),
            channel("cat", false),
        ];
        sort_found(&mut found, "Cat");
        let logins: Vec<_> = found.iter().map(|c| c.broadcaster_login.as_str()).collect();
        assert_eq!(logins, ["cat", "catlive", "cats", "the_cat"]);
    }
}
