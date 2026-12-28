//! Connecting a tab: IRC events, emotes, badges and live emote updates.

use std::sync::Arc;

use gpui_kit::http_client::HttpClient;
use gpui_kit::*;

use super::emote_sets::cached_sets;
use super::loading::{
    ChannelData, EVENTS_INTERVAL, ThirdParty, all_there, next_batch, shown_in_channel,
};
use super::{AccountEmotesHandle, ChatTab, ChatTabEvent, ConnectionState, blocked_users};
use crate::emotes::seventv::Topic;
use crate::net::retry::retry;
use crate::twitch::Helix;
use crate::twitch::irc::{IrcClient, IrcEvent};
use crate::twitch::oauth::{self, Tokens};
use crate::twitch::pins::{self, Moderator};
use crate::twitch::{polls, predictions};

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
        tab.irc = Some(irc);
        tab.connection = ConnectionState::Connecting;
        tab.reconnected_task = None;
        // Unless already under way. What is sent from now until the connection
        // is up is fetched then.
        tab.load_history(login.as_deref(), http.clone(), cx);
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
                                tab.handle_irc_event(ev, cx);
                            }
                        });
                    }
                });
                cx.background_executor().timer(EVENTS_INTERVAL).await;
            }
        }));
    });
}

/// Applies the `changes` of a prediction or poll to the tab, and redraws it every
/// second while the time left is shown, until `shown_until`: then it goes away.
fn show_rounds<T: 'static>(
    changes: async_channel::Receiver<Option<T>>,
    shown_until: fn(&ChatTab, &gpui_kit::App) -> Option<u64>,
    apply: fn(&mut ChatTab, Option<T>),
    cx: &mut Context<ChatTab>,
) -> Task<()> {
    cx.spawn(async move |weak, cx| {
        loop {
            let Ok(until) = weak.read_with(cx, shown_until) else {
                return;
            };
            let second = async {
                let Some(until) = until else {
                    return smol::future::pending().await;
                };
                let left = until.saturating_sub(crate::time::now_ms());
                let wait = std::time::Duration::from_millis(left.clamp(1, 1000));
                cx.background_executor().timer(wait).await;
                None
            };
            let change = async { Some(changes.recv().await) };
            let change = match smol::future::or(change, second).await {
                Some(Ok(change)) => Some(change),
                Some(Err(_)) => return,
                None => None,
            };
            let _ = weak.update(cx, |tab, cx| {
                if let Some(change) = change {
                    apply(tab, change);
                }
                cx.notify();
            });
        }
    })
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

    /// Shows the message pinned in the channel with this id and its changes,
    /// unless already doing so.
    pub(super) fn follow_pin(&mut self, channel_id: String, cx: &mut Context<Self>) {
        if self
            .pin_task
            .as_ref()
            .is_some_and(|(id, _)| *id == channel_id)
        {
            return;
        }
        let http = cx.http_client();
        let changes = pins::follow(http, channel_id.clone(), self.pin_moderator.clone());
        let task = cx.spawn(async move |weak, cx| {
            while let Ok(pin) = changes.recv().await {
                let _ = weak.update(cx, |tab, cx| {
                    tab.state.set_pin(pin);
                    cx.notify();
                });
            }
        });
        self.pin_task = Some((channel_id, task));
    }

    /// Shows the prediction of the channel with this id and its changes, unless
    /// already doing so.
    pub(super) fn follow_prediction(&mut self, channel_id: String, cx: &mut Context<Self>) {
        let followed = self.prediction_task.as_ref();
        if followed.is_some_and(|(id, _)| *id == channel_id) {
            return;
        }
        let changes = predictions::follow(cx.http_client(), channel_id.clone());
        let task = show_rounds(
            changes,
            |tab, cx| tab.shown_prediction(cx)?.shown_until(),
            |tab, prediction| {
                if let Some(new) = &prediction {
                    let was_over = tab.prediction.as_ref().map(|p| p.status.is_over());
                    tab.collapse_result(&new.id, new.status.is_over(), was_over);
                }
                tab.state.prediction = prediction;
            },
            cx,
        );
        self.prediction_task = Some((channel_id, task));
    }

    /// Shows the poll of the channel with this id and its changes, unless already
    /// doing so.
    pub(super) fn follow_poll(&mut self, channel_id: String, cx: &mut Context<Self>) {
        let followed = self.poll_task.as_ref();
        if followed.is_some_and(|(id, _)| *id == channel_id) {
            return;
        }
        let changes = polls::follow(cx.http_client(), channel_id.clone());
        let task = show_rounds(
            changes,
            |tab, cx| tab.shown_poll(cx)?.shown_until(),
            |tab, poll| {
                if let Some(new) = &poll {
                    let was_over = tab.poll.as_ref().map(|p| p.status.is_over());
                    tab.collapse_result(&new.id, new.status.is_over(), was_over);
                }
                tab.state.poll = poll;
            },
            cx,
        );
        self.poll_task = Some((channel_id, task));
    }

    /// Collapses the prediction or poll with this id when its result comes, so
    /// that it starts like a new card.
    fn collapse_result(&mut self, id: &str, is_over: bool, was_over: Option<bool>) {
        if is_over && was_over != Some(true) {
            self.expanded_rounds.remove(id);
        }
    }

    /// Loads the pinned message as `moderator` from now on.
    pub fn follow_pin_as(&mut self, moderator: Moderator, cx: &mut Context<Self>) {
        let user_id = Some(&moderator.user_id);
        if self.pin_moderator.as_ref().map(|m| &m.user_id) == user_id {
            return;
        }
        self.pin_moderator = Some(moderator);
        if let Some((channel_id, _)) = self.pin_task.take() {
            self.follow_pin(channel_id, cx);
        }
    }

    /// Applies one event of the IRC connection.
    fn handle_irc_event(&mut self, event: IrcEvent, cx: &mut Context<Self>) {
        let changes = self.state.apply(event, blocked_users(cx));
        self.show(changes, cx);
    }
}
