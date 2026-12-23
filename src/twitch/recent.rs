//! Recent messages from the recent-messages API
//! (<https://recent-messages.robotty.de>), used to prepopulate a channel's
//! chat on connect/reconnect.

use std::sync::Arc;

use anyhow::Result;
use gpui_kit::http_client::HttpClient;
use serde::Deserialize;

const API_BASE: &str = "https://recent-messages.robotty.de/api/v2/recent-messages/";

#[derive(Debug, Deserialize)]
struct RecentMessagesResponse {
    #[serde(default)]
    messages: Vec<String>,
}

/// The most messages to ask for.
const LIMIT: usize = 800;

/// How far a catch-up reaches back before the newest message already fetched,
/// so that none is missed at the boundary. Repeated ones are skipped.
const OVERLAP_MS: u64 = 5_000;

/// Fetches a channel's recent raw IRCv3 lines, oldest first, moderation events
/// included: the latest [`LIMIT`], or only those since `newest` (the
/// [`newest_time`] of an earlier fetch).
pub async fn fetch(
    http: &Arc<dyn HttpClient>,
    channel_login: &str,
    newest: Option<u64>,
) -> Result<Vec<String>> {
    let url = request_url(channel_login, newest);
    let parsed: RecentMessagesResponse = crate::emotes::get_json(http, &url).await?;
    Ok(parsed.messages)
}

fn request_url(channel_login: &str, newest: Option<u64>) -> String {
    let mut url = format!(
        "{API_BASE}{}?limit={LIMIT}&hide_moderation_messages=false&hide_moderated_messages=false",
        crate::twitch::oauth::urlencode(channel_login)
    );
    if let Some(newest) = newest {
        url.push_str(&format!("&after={}", newest.saturating_sub(OVERLAP_MS)));
    }
    url
}

/// When the API received the newest of `lines`, in unix ms.
pub fn newest_time(lines: &[String]) -> Option<u64> {
    lines
        .iter()
        .filter_map(|line| {
            let tags = line.strip_prefix('@')?.split(' ').next()?;
            tags.split(';')
                .find_map(|tag| tag.strip_prefix("rm-received-ts="))?
                .parse()
                .ok()
        })
        .max()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_catch_up_asks_only_for_newer_messages() {
        assert!(!request_url("chan", None).contains("after="));
        let lines = [
            "@id=a;rm-received-ts=1000000;x=y :a!a@a PRIVMSG #chan :hi".to_string(),
            "@rm-received-ts=1020000 :b!b@b PRIVMSG #chan :rm-received-ts=9999999".to_string(),
            ":b!b@b PRIVMSG #chan :no tags".to_string(),
        ];
        let newest = newest_time(&lines);
        assert_eq!(newest, Some(1_020_000));
        assert!(request_url("chan", newest).ends_with("&after=1015000"));
        assert_eq!(newest_time(&[]), None);
    }
}
