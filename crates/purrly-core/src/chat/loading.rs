//! Loading what a channel's chat needs: emotes, badges and recent messages.

use std::sync::Arc;

use http_client::{HttpClient, http::StatusCode};

#[cfg(doc)]
use super::emote_sets::cached_sets;
use super::emote_sets::{TwitchEmoteSets, share};
use crate::emotes::seventv::Topic;
use crate::net::retry::{Retryable as _, StatusError, or_nothing};
use crate::twitch::Helix;

/// The shortest time between two updates of a tab by chat events. Every update
/// redraws the chat, so a fast chat shows several messages at once; a message
/// after a pause shows immediately.
pub const EVENTS_INTERVAL: std::time::Duration = std::time::Duration::from_millis(100);

/// Waits for an event and returns it with all others that are there by then,
/// in order; `None` once the channel is closed and empty.
pub async fn next_batch<T>(events: &async_channel::Receiver<T>) -> Option<Vec<T>> {
    let mut batch = vec![events.recv().await.ok()?];
    while let Ok(event) = events.try_recv() {
        batch.push(event);
    }
    Some(batch)
}

/// Saves the third-party emotes that work everywhere on disk, unless they are
/// there. A channel does that too, but there may be none.
pub async fn fetch_global_sets(http: Arc<dyn HttpClient>) {
    ThirdParty::fetch(&http, None).await;
}

/// Waits until one of the global emote sets was fetched again, as told by
/// [`crate::emotes::on_cache_refreshed`]. `false` when none will be any more.
pub async fn global_sets_refreshed(refreshed: &async_channel::Receiver<String>) -> bool {
    while let Some(files) = next_batch(refreshed).await {
        if files.iter().any(|file| shown_in_channel(file, None)) {
            return true;
        }
    }
    false
}

/// Whether the cache file `file` holds emotes or badges shown in the channel
/// `broadcaster_id`: a global set or one of the channel's own.
pub fn shown_in_channel(file: &str, broadcaster_id: Option<&str>) -> bool {
    use crate::emotes::badge_cache_file;
    matches!(
        file,
        "ffz_global.json"
            | crate::emotes::ffz::SUBSCRIBERS_FILE
            | "bttv_global.json"
            | "7tv_global.json"
    ) || file == badge_cache_file("global")
        || broadcaster_id.is_some_and(|id| {
            file == format!("ffz_room_{id}.json")
                || file == format!("bttv_user_{id}.json")
                || file == format!("7tv_user_{id}.json")
                || file == badge_cache_file(id)
        })
}

/// What was freshly loaded for a channel, besides the third-party emote sets
/// and badges, which are saved on disk (see [`cached_sets`]).
pub struct ChannelData {
    pub broadcaster_id: String,
    /// `None` when they could not be loaded.
    pub twitch_emotes: Option<TwitchEmoteSets>,
    /// What to follow on 7TV for live updates, each with the cache file of its
    /// emotes (for persisting live updates).
    pub seven_topics: Vec<(Topic, String)>,
    /// How many of all these sets, those on disk included, failed to load for a
    /// reason that may pass.
    pub missing: usize,
}

/// Whether loading failed, and trying again may help.
fn may_come<T>(result: &anyhow::Result<T>) -> bool {
    result.as_ref().is_err_and(|e| e.may_pass())
}

/// An error worth a retry while `missing` sets are missing.
pub fn all_there(missing: usize) -> anyhow::Result<()> {
    match missing {
        0 => Ok(()),
        n => Err(anyhow::anyhow!("{n} emote or badge sets are missing")),
    }
}

/// What was loaded for the third-party emotes besides the sets themselves,
/// which are saved on disk.
pub struct ThirdParty {
    /// See [`ChannelData::seven_topics`].
    pub seven_topics: Vec<(Topic, String)>,
    /// See [`ChannelData::missing`].
    pub missing: usize,
}

impl ThirdParty {
    /// Loads the global emotes, and those of the channel if its id is known.
    pub async fn fetch(http: &Arc<dyn HttpClient>, broadcaster_id: Option<&str>) -> Self {
        use crate::emotes::{bttv, ffz, seventv};
        let global = async {
            let (ffz, bttv, seventv, followed) = futures::join!(
                ffz::global_emotes(http),
                bttv::global_emotes(http),
                seventv::global_emotes(http),
                seventv::global_topics(http),
            );
            let sets = [ffz, bttv, seventv];
            Self::found(sets, followed, "7tv_global.json".to_string())
        };
        let channel = async {
            let Some(id) = broadcaster_id else {
                return Self {
                    seven_topics: Vec::new(),
                    missing: 0,
                };
            };
            let (ffz, bttv, seventv, followed) = futures::join!(
                ffz::channel_emotes(http, id),
                bttv::channel_emotes(http, id),
                seventv::channel_emotes(http, id),
                seventv::channel_topics(http, id),
            );
            let sets = [ffz, bttv, seventv];
            Self::found(sets, followed, seventv::channel_file(id))
        };
        // All at the same time. Sets that are fresh on disk return at once.
        let (mut all, channel) = futures::join!(global, channel);
        all.seven_topics.extend(channel.seven_topics);
        all.missing += channel.missing;
        all
    }

    fn found(
        sets: [anyhow::Result<Vec<crate::emotes::Emote>>; 3],
        followed: anyhow::Result<Vec<Topic>>,
        seven_file: String,
    ) -> Self {
        let missing = sets.iter().filter(|set| may_come(set)).count();
        Self {
            missing: missing + may_come(&followed) as usize,
            seven_topics: followed
                .unwrap_or_default()
                .into_iter()
                .map(|topic| (topic, seven_file.clone()))
                .collect(),
        }
    }
}

impl ChannelData {
    pub async fn fetch(helix: &Helix, http: &Arc<dyn HttpClient>, broadcaster_id: String) -> Self {
        // The channel's own Twitch emotes; the account's come from the shared
        // `account_emotes` store instead of being fetched per tab.
        let channel_emotes = helix.channel_emotes(&broadcaster_id);
        let (global_helix, channel_helix) = (helix.clone(), helix.clone());
        let id = broadcaster_id.clone();
        // All at the same time. Sets that are fresh on disk return at once.
        let (channel_emotes, global_badges, channel_badges, third_party) = futures::join!(
            channel_emotes,
            crate::emotes::load_badges("global", move || {
                let helix = global_helix.clone();
                async move { helix.global_badges().await }
            }),
            crate::emotes::load_badges(&broadcaster_id, move || {
                let (helix, id) = (channel_helix.clone(), id.clone());
                async move { helix.channel_badges(&id).await }
            }),
            ThirdParty::fetch(http, Some(&broadcaster_id)),
        );
        let missing = [
            may_come(&channel_emotes),
            may_come(&global_badges),
            may_come(&channel_badges),
        ];
        let missing = missing.into_iter().filter(|missing| *missing).count();
        // A refused token says nothing about the emotes: the loaded ones stay.
        let twitch_emotes = match channel_emotes {
            Err(e)
                if e.downcast_ref::<StatusError>()
                    .is_some_and(|e| e.status == StatusCode::UNAUTHORIZED) =>
            {
                None
            }
            emotes => or_nothing(emotes).ok(),
        }
        .map(|emotes| TwitchEmoteSets {
            channel: share(emotes),
        });
        Self {
            broadcaster_id,
            twitch_emotes,
            seven_topics: third_party.seven_topics,
            missing: missing + third_party.missing,
        }
    }
}

/// Fetches the raw recent messages of `channel` that came after `newest`, the
/// latest `limit` at most. Tries a few times: right after a reconnect the
/// network may not be fully back.
pub async fn fetch_recent(
    http: &Arc<dyn HttpClient>,
    channel: &str,
    newest: Option<u64>,
    limit: usize,
) -> Option<Vec<String>> {
    let attempt = || crate::twitch::recent::fetch(http, channel, newest, limit);
    try_a_few_times(attempt, &RECENT_RETRY_DELAYS).await
}

/// Waits between attempts to fetch recent messages after a failure.
const RECENT_RETRY_DELAYS: [std::time::Duration; 4] = [
    std::time::Duration::from_secs(1),
    std::time::Duration::from_secs(2),
    std::time::Duration::from_secs(4),
    std::time::Duration::from_secs(8),
];

/// Runs `attempt` until it succeeds, again after each of `delays`. `None` when
/// all attempts failed, or as soon as one failed in a way that would repeat.
async fn try_a_few_times<T, Fut>(
    mut attempt: impl FnMut() -> Fut,
    delays: &[std::time::Duration],
) -> Option<T>
where
    Fut: Future<Output = anyhow::Result<T>>,
{
    let mut delays = delays.iter();
    loop {
        match attempt().await {
            Ok(value) => return Some(value),
            Err(e) if !e.may_pass() => return None,
            Err(_) => smol::Timer::after(*delays.next()?).await,
        };
    }
}

#[cfg(test)]
mod tests {
    use super::{shown_in_channel, try_a_few_times};
    use crate::emotes::badge_cache_file;

    #[test]
    fn channel_shows_global_and_own_sets_only() {
        for file in ["7tv_global.json", &badge_cache_file("global")] {
            assert!(shown_in_channel(file, None), "{file}");
            assert!(shown_in_channel(file, Some("1")), "{file}");
        }
        for file in ["ffz_room_1.json", &badge_cache_file("1")] {
            assert!(shown_in_channel(file, Some("1")), "{file}");
            assert!(!shown_in_channel(file, Some("2")), "{file}");
            assert!(!shown_in_channel(file, None), "{file}");
        }
    }

    #[test]
    fn events_waiting_together_come_as_one_batch() {
        smol::block_on(async {
            let (tx, rx) = async_channel::unbounded();
            for n in 1..=3 {
                tx.send(n).await.unwrap();
            }
            assert_eq!(super::next_batch(&rx).await, Some(vec![1, 2, 3]));
            tx.send(4).await.unwrap();
            drop(tx);
            assert_eq!(super::next_batch(&rx).await, Some(vec![4]));
            assert_eq!(super::next_batch(&rx).await, None);
        });
    }

    #[test]
    fn only_errors_that_may_pass_are_tried_again() {
        use http_client::http::StatusCode;
        let attempts = |error: fn() -> anyhow::Error, failures: usize| {
            let mut attempts = 0;
            let result = smol::block_on(try_a_few_times(
                || {
                    attempts += 1;
                    let failed = attempts <= failures;
                    std::future::ready(if failed { Err(error()) } else { Ok(()) })
                },
                &[std::time::Duration::ZERO; 4],
            ));
            (result, attempts)
        };
        let offline = || anyhow::anyhow!("no route to host");
        let missing = || {
            anyhow::Error::from(crate::net::retry::StatusError {
                status: StatusCode::NOT_FOUND,
                body: String::new(),
            })
        };
        assert_eq!(attempts(offline, 0), (Some(()), 1));
        assert_eq!(attempts(offline, 2), (Some(()), 3));
        assert_eq!(attempts(offline, 9), (None, 5));
        assert_eq!(attempts(missing, 9), (None, 1));
    }
}
