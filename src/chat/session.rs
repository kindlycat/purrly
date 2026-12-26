//! Connecting a tab: IRC events, emotes, badges and live emote updates.

use std::sync::Arc;

use gpui_kit::http_client::{HttpClient, http::StatusCode};
use gpui_kit::*;

use super::emote_sets::{AccountEmotesHandle, TwitchEmoteSets, cached_sets, share};
use super::line::or_now;
use super::{ChatTab, ChatTabEvent, ConnectionState, is_blocked};
use crate::emotes::seventv::Topic;
use crate::net::retry::{Retryable as _, StatusError, or_nothing, retry};
use crate::twitch::Helix;
use crate::twitch::irc::{IrcClient, IrcEvent};
use crate::twitch::oauth::{self, Tokens};

/// Spawn the IRC connection and API loading for a tab. Returns a task that
/// feeds events into the entity.
pub fn start(
    tab: &Entity<ChatTab>,
    cx: &mut App,
    http: Arc<dyn HttpClient>,
    client_id: String,
    tokens: Option<Tokens>,
    login: Option<String>,
    account_emotes: AccountEmotesHandle,
) {
    tab.update(cx, |tab, cx| {
        let channel = tab.login.clone();
        let token = tokens.as_ref().map(|t| t.access_token.clone());
        let irc = IrcClient::connect(channel, tokens, login.clone());
        let events = irc.events.clone();
        let recent_http = http.clone();
        tab.irc = Some(irc);
        tab.connection = ConnectionState::Connecting;
        tab.reconnected_task = None;
        // Unless already under way. What is sent from now until the connection
        // is up is fetched then.
        tab.load_history(login.as_deref(), recent_http.clone(), cx);
        tab.account_emotes = account_emotes;
        if tab.sets_loaded {
            let account = tab.account_emotes.borrow().clone();
            tab.apply_account_emotes(account.as_deref(), cx);
        } else {
            tab.reload_sets(cx);
        }
        tab.watch_cache_refreshes(cx);

        // Load channel id, emotes and badges in the background once connected.
        if let Some(token) = token
            && !client_id.is_empty()
        {
            // Loading may go on for longer than the token lasts.
            let helix =
                Helix::new(client_id, token, http.clone()).with_refresher(oauth::refresher());
            tab.load_channel(helix, http, cx);
        } else {
            tab.load_third_party(http, cx);
        }

        tab.events_task = Some(cx.spawn(async move |weak, cx| {
            while let Some(batch) = next_batch(&events).await {
                cx.update(|cx| {
                    if let Some(tab) = weak.upgrade() {
                        tab.update(cx, |tab, cx| {
                            for ev in batch {
                                tab.handle_irc_event(ev, recent_http.clone(), cx);
                            }
                        });
                    }
                });
                cx.background_executor().timer(EVENTS_INTERVAL).await;
            }
        }));
    });
}

/// The shortest time between two updates of a tab by chat events. Every update
/// redraws the chat, so a fast chat shows several messages at once; a message
/// after a pause shows immediately.
const EVENTS_INTERVAL: std::time::Duration = std::time::Duration::from_millis(100);

/// Waits for an event and returns it with all others that are there by then,
/// in order; `None` once the channel is closed and empty.
async fn next_batch<T>(events: &async_channel::Receiver<T>) -> Option<Vec<T>> {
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

impl ChatTab {
    /// Installs the third-party emote sets and badges saved on disk, so that
    /// messages render with emotes before any network call finishes. The
    /// channel's own sets need its id, which is remembered from the previous
    /// run. Read in the background: the sets can total several megabytes.
    pub(super) fn reload_sets(&mut self, cx: &mut Context<Self>) {
        let id = self.known_broadcaster_id();
        self.sets_task = Some(cx.spawn(async move |weak, cx| {
            let sets = smol::unblock(move || cached_sets(id.as_deref())).await;
            cx.update(|cx| {
                if let Some(tab) = weak.upgrade() {
                    tab.update(cx, |tab, cx| {
                        tab.sets_task = None;
                        tab.install_sets(sets, cx);
                    });
                }
            });
        }));
    }

    /// The channel's id: loaded, or remembered from the previous run.
    fn known_broadcaster_id(&self) -> Option<String> {
        self.broadcaster_id
            .clone()
            .or_else(|| crate::config::channel_id(&self.login))
    }

    /// Installs the saved emote/badge sets again when a background refresh
    /// changed them (the startup check), so that new emotes appear and removed
    /// ones go without a restart.
    fn watch_cache_refreshes(&mut self, cx: &mut Context<Self>) {
        if self.refresh_task.is_some() {
            return;
        }
        let refreshed = crate::emotes::on_cache_refreshed();
        self.refresh_task = Some(cx.spawn(async move |weak, cx| {
            while let Some(files) = next_batch(&refreshed).await {
                let Some(tab) = weak.upgrade() else { break };
                tab.update(cx, |tab, cx| {
                    let id = tab.known_broadcaster_id();
                    // Only the sets relevant to this tab need re-applying.
                    if files.iter().any(|f| shown_in_channel(f, id.as_deref())) {
                        tab.reload_sets(cx);
                    }
                });
            }
        }));
    }

    /// Looks up the channel's id, then loads its emotes and badges, again as
    /// long as some are missing for a reason that may pass.
    fn load_channel(&mut self, helix: Helix, http: Arc<dyn HttpClient>, cx: &mut Context<Self>) {
        let channel = self.login.clone();
        self.load_task = Some(cx.spawn(async move |weak, cx| {
            let user = retry(|| helix.user_by_login(&channel), || true).await;
            // Without an answer, whether the user exists stays as it was.
            let Some(user) = user else { return };
            let user_missing = user.is_none();
            let _ = weak.update(cx, |tab, cx| {
                if tab.user_missing != user_missing {
                    tab.user_missing = user_missing;
                    cx.notify();
                }
            });
            let Some(user) = user else { return };
            let missing = std::cell::Cell::new(usize::MAX);
            let load = || {
                let (helix, http, id) = (helix.clone(), http.clone(), user.id.clone());
                // In the background: the sets are read from large files.
                let fetch = cx
                    .background_executor()
                    .spawn(async move { ChannelData::fetch(&helix, &http, id).await });
                let (weak, missing, cx) = (weak.clone(), &missing, cx.clone());
                async move {
                    let data = fetch.await;
                    let still_missing = data.missing;
                    // Shown at once, and then whenever there is more.
                    if still_missing < missing.replace(still_missing) {
                        cx.update(|cx| {
                            if let Some(tab) = weak.upgrade() {
                                tab.update(cx, |tab, cx| tab.install_channel(data, cx));
                            }
                        });
                    }
                    all_there(still_missing)
                }
            };
            retry(load, || weak.upgrade().is_some()).await;
        }));
    }

    /// Loads what needs no account: the third-party emotes, again as long as
    /// some are missing for a reason that may pass. The channel's own ones need
    /// its id, which is only known if the channel was open while signed in.
    fn load_third_party(&mut self, http: Arc<dyn HttpClient>, cx: &mut Context<Self>) {
        let id = self.known_broadcaster_id();
        self.load_task = Some(cx.spawn(async move |weak, cx| {
            let missing = std::cell::Cell::new(usize::MAX);
            let load = || {
                let (http, id) = (http.clone(), id.clone());
                let fetch = cx
                    .background_executor()
                    .spawn(async move { ThirdParty::fetch(&http, id.as_deref()).await });
                let (weak, missing, cx) = (weak.clone(), &missing, cx.clone());
                async move {
                    let found = fetch.await;
                    let still_missing = found.missing;
                    if still_missing < missing.replace(still_missing) {
                        let _ = weak.update(&mut cx.clone(), |tab, cx| {
                            tab.reload_sets(cx);
                            tab.watch_seventv(found.seven_topics, cx);
                        });
                    }
                    all_there(still_missing)
                }
            };
            retry(load, || weak.upgrade().is_some()).await;
        }));
    }

    /// Installs freshly loaded emotes and badges, and starts following the
    /// channel's live 7TV updates.
    fn install_channel(&mut self, data: ChannelData, cx: &mut Context<Self>) {
        let ChannelData {
            broadcaster_id,
            twitch_emotes,
            seven_topics,
            missing: _,
        } = data;
        if let Some(emotes) = twitch_emotes {
            self.twitch_emotes = emotes;
        }
        self.broadcaster_id = Some(broadcaster_id.clone());
        let changed =
            crate::config::channel_id(&self.login).as_deref() != Some(broadcaster_id.as_str());
        crate::config::remember_channel_id(&self.login, &broadcaster_id);
        if changed {
            // Persist the remembered id (so the next start
            // can load the channel's cached sets offline).
            let login = self.login.clone();
            smol::unblock(move || {
                let path = crate::config::config_path();
                let _ = crate::config::Config::update_file(&path, |config| {
                    config.channel_ids.insert(login, broadcaster_id);
                });
            })
            .detach();
        }
        self.reload_sets(cx);
        cx.emit(ChatTabEvent::ChannelLoaded);
        self.watch_seventv(seven_topics, cx);
    }

    /// Applies live updates of what was `found` on 7TV, unless already following
    /// it. A set followed so far is only given up for another one.
    fn watch_seventv(&mut self, found: Vec<(Topic, String)>, cx: &mut Context<Self>) {
        let mut seven_topics = found;
        for set in &self.seven_topics {
            if !seven_topics.iter().any(|(_, file)| *file == set.1) {
                seven_topics.push(set.clone());
            }
        }
        seven_topics.sort();
        if self.seven_topics != seven_topics {
            self.seven_topics = seven_topics.clone();
            let watch = crate::emotes::seventv::watch(&cx.http_client(), seven_topics);
            self.seventv_task = Some(cx.spawn(async move |weak, cx| {
                while let Ok(update) = watch.updates.recv().await {
                    cx.update(|cx| {
                        if let Some(tab) = weak.upgrade() {
                            tab.update(cx, |tab, cx| tab.apply_seventv_update(&update, cx));
                        }
                    });
                }
            }));
        }
    }

    /// Applies one event of the IRC connection.
    fn handle_irc_event(
        &mut self,
        ev: IrcEvent,
        recent_http: Arc<dyn HttpClient>,
        cx: &mut Context<Self>,
    ) {
        match ev {
            IrcEvent::Connected => {
                let after_drop = self.dropped;
                self.set_connected(cx);
                self.catch_up_recent(after_drop, recent_http, cx);
                if after_drop {
                    cx.emit(ChatTabEvent::Reconnected);
                }
                cx.notify();
            }
            IrcEvent::SelfState {
                color,
                badges,
                subscriber,
                emote_sets,
            } => {
                if let Some(subscriber) = subscriber {
                    self.subscribed = Some(subscriber);
                }
                if let Some(sets) = emote_sets
                    && self.my_emote_sets != sets
                {
                    self.my_emote_sets = sets;
                    self.registry_version = self.registry_version.wrapping_add(1);
                }
                if let Some(color) = color {
                    self.my_color = Some(color.clone());
                    if let Some(me) = self.me.clone() {
                        self.set_user_color(me, &color);
                    }
                    self.version = self.version.wrapping_add(1);
                }
                // Only USERSTATE carries the channel badges
                // (the write connection's GLOBALUSERSTATE has
                // the account's global badges and would wipe
                // them).
                if let Some(badges) = badges {
                    let could_moderate = self.can_moderate();
                    self.my_badges = badges;
                    if !self.role_known || (!could_moderate && self.can_moderate()) {
                        self.role_known = true;
                        cx.emit(ChatTabEvent::RoleKnown);
                    }
                }
            }
            IrcEvent::Disconnected(reason) => {
                self.dropped = true;
                self.reconnected_task = None;
                self.connection = ConnectionState::Disconnected(reason);
                cx.notify();
            }
            IrcEvent::Message(msg) => self.push_message(&msg, cx),
            IrcEvent::Announcement(a) if is_blocked(&a.message.user_id, cx) => {}
            IrcEvent::UserNotice(notice) if is_blocked(&notice.message.user_id, cx) => {}
            IrcEvent::Announcement(a) => {
                if let Some(line) = self.announcement_line(&a) {
                    self.notify_mention(&line, cx);
                    self.push_line(line, cx);
                }
            }
            IrcEvent::UserNotice(notice) => {
                if let Some(line) = self.user_notice_line(&notice) {
                    self.notify_mention(&line, cx);
                    self.push_line(line, cx);
                }
            }
            IrcEvent::ClearMsg { msg_id, ts } => {
                if let Some(line) = self.clear_message(&msg_id, or_now(ts)) {
                    self.push_line(line, cx);
                }
            }
            IrcEvent::ClearChat {
                login,
                user_id,
                duration,
                ts,
            } => {
                if let Some(line) = self.clear_user(&login, &user_id, duration, or_now(ts)) {
                    self.push_line(line, cx);
                }
            }
            IrcEvent::ClearAll { ts } => {
                if let Some(line) = self.clear_all(or_now(ts)) {
                    self.push_line(line, cx);
                }
            }
            IrcEvent::Notice(text) => {
                self.push_system(text, crate::time::now_ms(), cx);
            }
            IrcEvent::Unsent(text) => {
                self.unsent = true;
                self.push_system(format!("Not sent: {text}"), crate::time::now_ms(), cx);
            }
            IrcEvent::Whisper(whisper) => cx.emit(ChatTabEvent::Whisper(std::rc::Rc::new(whisper))),
            IrcEvent::TokenRejected(token) => cx.emit(ChatTabEvent::AuthFailed(token)),
        }
    }
}

/// Whether the cache file `file` holds emotes or badges shown in the channel
/// `broadcaster_id`: a global set or one of the channel's own.
fn shown_in_channel(file: &str, broadcaster_id: Option<&str>) -> bool {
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
/// and badges, which are saved on disk (see [`ChatTab::reload_sets`]).
struct ChannelData {
    broadcaster_id: String,
    /// `None` when they could not be loaded.
    twitch_emotes: Option<TwitchEmoteSets>,
    /// What to follow on 7TV for live updates, each with the cache file of its
    /// emotes (for persisting live updates).
    seven_topics: Vec<(Topic, String)>,
    /// How many of all these sets, those on disk included, failed to load for a
    /// reason that may pass.
    missing: usize,
}

/// Whether loading failed, and trying again may help.
fn may_come<T>(result: &anyhow::Result<T>) -> bool {
    result.as_ref().is_err_and(|e| e.may_pass())
}

/// An error worth a retry while `missing` sets are missing.
fn all_there(missing: usize) -> anyhow::Result<()> {
    match missing {
        0 => Ok(()),
        n => Err(anyhow::anyhow!("{n} emote or badge sets are missing")),
    }
}

/// What was loaded for the third-party emotes besides the sets themselves,
/// which are saved on disk.
struct ThirdParty {
    /// See [`ChannelData::seven_topics`].
    seven_topics: Vec<(Topic, String)>,
    /// See [`ChannelData::missing`].
    missing: usize,
}

impl ThirdParty {
    /// Loads the global emotes, and those of the channel if its id is known.
    async fn fetch(http: &Arc<dyn HttpClient>, broadcaster_id: Option<&str>) -> Self {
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
    async fn fetch(helix: &Helix, http: &Arc<dyn HttpClient>, broadcaster_id: String) -> Self {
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

#[cfg(test)]
mod tests {
    use super::shown_in_channel;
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
}
