//! Connecting a tab: IRC events, emotes, badges and live emote updates.

use std::sync::Arc;

use gpui_kit::http_client::HttpClient;
use gpui_kit::*;

use super::emote_sets::{
    AccountEmotesHandle, ThirdPartySets, TwitchEmoteSets, cached_third_party, insert_cached_badges,
    insert_sets, registry_from_third_party,
};
use super::line::or_now;
use super::{ChatTab, ChatTabEvent, ConnectionState};
use crate::net::retry::retry;
use crate::twitch::irc::{IrcClient, IrcEvent};
use crate::twitch::oauth::Tokens;
use crate::twitch::{BadgeSet, EmoteRegistry, Helix};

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
        tab.install_cached_sets(&account_emotes, cx);
        tab.watch_cache_refreshes(cx);

        // Load channel id, emotes and badges in the background once connected.
        if let Some(token) = token
            && !client_id.is_empty()
        {
            let helix = Helix::new(client_id, token, http.clone());
            tab.load_channel(helix, http, account_emotes, cx);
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

impl ChatTab {
    /// Installs the disk-cached third-party emote sets and badges right
    /// away, so recent messages render with emotes and emote autocomplete
    /// works before any network call finishes. Reading the cached JSON
    /// sets is done on a background thread so it does not block the first
    /// frame (the sets can total several megabytes). The channel-scoped
    /// sets need the broadcaster id; it is remembered from the previous
    /// run so they load from cache before the user-by-login call returns.
    fn install_cached_sets(
        &mut self,
        account_emotes: &AccountEmotesHandle,
        cx: &mut Context<Self>,
    ) {
        if !self.cached_third_party.2.is_empty() {
            let mut cached = registry_from_third_party(&self.cached_third_party);
            insert_cached_badges(&mut cached, self.broadcaster_id.as_deref());
            if let Some(account) = account_emotes.borrow().as_deref() {
                account.apply_to(&mut cached);
            }
            self.set_registry(cached, cx);
        } else {
            let broadcaster_id = self
                .broadcaster_id
                .clone()
                .or_else(|| crate::config::channel_id(&self.login));
            let account_emotes = account_emotes.clone();
            cx.spawn(async move |weak, cx| {
                let sets = smol::unblock(move || {
                    let sets = cached_third_party(broadcaster_id.as_deref());
                    let mut registry = registry_from_third_party(&sets);
                    insert_cached_badges(&mut registry, broadcaster_id.as_deref());
                    (sets, registry)
                })
                .await;
                cx.update(|cx| {
                    if let Some(tab) = weak.upgrade() {
                        tab.update(cx, |tab, cx| {
                            if tab.cached_third_party.2.is_empty() {
                                tab.cached_third_party = sets.0;
                                tab.set_registry(sets.1, cx);
                                let account = account_emotes.borrow().clone();
                                tab.apply_account_emotes(account.as_deref(), cx);
                            }
                        });
                    }
                });
            })
            .detach();
        }
    }

    /// Re-installs cached emote/badge sets when a background refresh lands
    /// (the startup check for new emotes), so they appear without a restart.
    fn watch_cache_refreshes(&mut self, cx: &mut Context<Self>) {
        if self.refresh_task.is_none() {
            let refreshed = crate::emotes::on_cache_refreshed();
            let task = cx.spawn(async move |weak, cx| {
                while let Ok(file) = refreshed.recv().await {
                    let Some(tab) = weak.upgrade() else { break };
                    let broadcaster_id = tab.read_with(cx, |t, _| {
                        t.broadcaster_id
                            .clone()
                            .or_else(|| crate::config::channel_id(&t.login))
                    });
                    // Only the sets relevant to this tab need re-applying.
                    if !shown_in_channel(&file, broadcaster_id.as_deref()) {
                        continue;
                    }
                    tab.update(cx, |tab, cx| {
                        tab.refresh_cached_sets(broadcaster_id.as_deref(), cx)
                    });
                }
            });
            self.refresh_task = Some(task);
        }
    }

    /// Looks up the channel's id, then loads its emotes and badges.
    fn load_channel(
        &mut self,
        helix: Helix,
        http: Arc<dyn HttpClient>,
        account_emotes: AccountEmotesHandle,
        cx: &mut Context<Self>,
    ) {
        let channel = self.login.clone();
        self.load_task = Some(cx.spawn(async move |weak, cx| {
            let user = retry(|| helix.user_by_login(&channel), || true).await;
            let Some(user) = user.flatten() else { return };
            let data = ChannelData::fetch(&helix, &http, user.id).await;
            cx.update(|cx| {
                if let Some(tab) = weak.upgrade() {
                    tab.update(cx, |tab, cx| tab.install_channel(data, &account_emotes, cx));
                }
            });
        }));
    }

    /// Installs freshly loaded emotes and badges, and starts following the
    /// channel's live 7TV updates.
    fn install_channel(
        &mut self,
        data: ChannelData,
        account_emotes: &AccountEmotesHandle,
        cx: &mut Context<Self>,
    ) {
        let ChannelData {
            broadcaster_id,
            twitch_emotes,
            badges,
            sets,
            seven_sets,
        } = data;
        let mut registry = EmoteRegistry::default();
        insert_sets(&mut registry, &sets);
        use crate::twitch::TwitchEmoteScope;
        registry.insert_emotes_scoped(
            twitch_emotes.channel.clone(),
            TwitchEmoteScope::Channel(self.login.clone()),
        );
        // The account-wide Twitch emotes (globals and every
        // emote the account can use across all channels) come
        // from the shared store, not from a per-tab fetch.
        // Read the latest store (it may have loaded while
        // this channel's request was in flight).
        let account = account_emotes.borrow().clone();
        if let Some(account) = account.as_deref() {
            account.apply_to(&mut registry);
        }
        self.twitch_emotes = twitch_emotes;
        for chunk in badges {
            registry.insert_badges(chunk);
        }
        self.set_registry(registry, cx);
        self.cached_third_party = sets;
        self.broadcaster_id = Some(broadcaster_id.clone());
        let changed =
            crate::config::channel_id(&self.login).as_deref() != Some(broadcaster_id.as_str());
        crate::config::remember_channel_id(&self.login, &broadcaster_id);
        if changed {
            // Persist the remembered id (so the next start
            // can load the channel's cached sets offline).
            let mut config = crate::config::Config::read_file();
            config
                .channel_ids
                .insert(self.login.clone(), broadcaster_id.clone());
            config.save();
        }
        cx.emit(ChatTabEvent::ChannelLoaded);
        self.watch_seventv(seven_sets, cx);
    }

    /// Applies live updates of the 7TV `seven_sets`, unless already following.
    fn watch_seventv(&mut self, seven_sets: Vec<(String, String)>, cx: &mut Context<Self>) {
        if !seven_sets.is_empty() && self.seventv_task.is_none() {
            let set_ids: Vec<String> = seven_sets.iter().map(|(id, _)| id.clone()).collect();
            let updates = crate::emotes::seventv::connect_events(set_ids);
            self.seventv_task = Some(cx.spawn(async move |weak, cx| {
                while let Ok(update) = updates.recv().await {
                    let cache_file =
                        crate::emotes::seventv::cache_file_for_set(&seven_sets, &update.set_id)
                            .map(str::to_string);
                    cx.update(|cx| {
                        if let Some(tab) = weak.upgrade() {
                            tab.update(cx, |tab, cx| {
                                tab.apply_seventv_update(&update, cache_file.as_deref(), cx)
                            });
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
                    if !badges.is_empty() {
                        self.my_badges = badges;
                    }
                    if !self.role_known {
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
            IrcEvent::Message(msg) => {
                if !msg.id.is_empty() && self.announcement_ids.contains(&msg.id) {
                    // Already rendered from EventSub.
                    return;
                }
                self.push_message(&msg, cx);
            }
            IrcEvent::Announcement(a) => {
                if let Some(line) = self.irc_announcement_line(&a) {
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
            IrcEvent::Notice(text) => {
                self.push_system(text, crate::time::now_ms(), cx);
            }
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
        "ffz_global.json" | "bttv_global.json" | "7tv_global.json"
    ) || file == badge_cache_file("global")
        || broadcaster_id.is_some_and(|id| {
            file == format!("ffz_room_{id}.json")
                || file == format!("bttv_user_{id}.json")
                || file == format!("7tv_user_{id}.json")
                || file == badge_cache_file(id)
        })
}

/// A channel's emotes and badges, freshly loaded.
struct ChannelData {
    broadcaster_id: String,
    twitch_emotes: TwitchEmoteSets,
    /// Global badges, then the channel's.
    badges: [Vec<BadgeSet>; 2],
    sets: ThirdPartySets,
    /// 7TV emote set ids to subscribe to for live updates, each with its
    /// emote-set cache file (for persisting live updates).
    seven_sets: Vec<(String, String)>,
}

impl ChannelData {
    async fn fetch(helix: &Helix, http: &Arc<dyn HttpClient>, broadcaster_id: String) -> Self {
        // Twitch native emotes for this channel and its badges. The
        // account-wide Twitch emotes come from the shared
        // `account_emotes` store instead of being fetched per tab.
        let (twitch_emotes, badges) = futures::join!(
            async {
                TwitchEmoteSets {
                    channel: helix
                        .channel_emotes(&broadcaster_id)
                        .await
                        .unwrap_or_default(),
                }
            },
            async {
                let channel_id = broadcaster_id.clone();
                let helix_g = helix.clone();
                let helix_c = helix.clone();
                let bc = broadcaster_id.clone();
                let (global, channel_b) = futures::join!(
                    crate::emotes::load_badges("global", move || async move {
                        helix_g.global_badges().await
                    }),
                    crate::emotes::load_badges(&channel_id, move || async move {
                        helix_c.channel_badges(&bc).await
                    }),
                );
                [global.unwrap_or_default(), channel_b.unwrap_or_default()]
            },
        );

        // Global and channel-scoped third-party fetches all run
        // concurrently; fresh cache hits return at once.
        let (ch_ffz, ch_bttv, ch_seven, g_ffz, g_bttv, g_seven) = futures::join!(
            crate::emotes::ffz::channel_emotes(http, &broadcaster_id),
            crate::emotes::bttv::channel_emotes(http, &broadcaster_id),
            crate::emotes::seventv::channel_emotes(http, &broadcaster_id),
            crate::emotes::ffz::global_emotes(http),
            crate::emotes::bttv::global_emotes(http),
            crate::emotes::seventv::global_emotes(http),
        );
        let mut sets = (
            g_ffz.unwrap_or_default(),
            g_bttv.unwrap_or_default(),
            g_seven.unwrap_or_default(),
        );
        sets.0.extend(ch_ffz.unwrap_or_default());
        sets.1.extend(ch_bttv.unwrap_or_default());
        sets.2.extend(ch_seven.unwrap_or_default());

        // The global 7TV set and this channel's set.
        let (global_id, channel_id) = futures::join!(
            crate::emotes::seventv::global_set_id(http),
            crate::emotes::seventv::channel_set_id(http, &broadcaster_id),
        );
        let mut seven_sets: Vec<(String, String)> = Vec::new();
        if let Ok(id) = global_id {
            seven_sets.push((id, "7tv_global.json".to_string()));
        }
        if let Ok(id) = channel_id {
            seven_sets.push((id, format!("7tv_user_{broadcaster_id}.json")));
        }

        Self {
            broadcaster_id,
            twitch_emotes,
            badges,
            sets,
            seven_sets,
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
