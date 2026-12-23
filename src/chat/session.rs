//! Connecting a tab: IRC events, emotes, badges and live emote updates.

use std::sync::Arc;

use gpui_kit::http_client::HttpClient;
use gpui_kit::*;

use super::emote_sets::{
    AccountEmotesHandle, TwitchEmoteSets, cached_third_party, insert_cached_badges, insert_sets,
    registry_from_third_party,
};
use super::line::or_now;
use super::{ChatTab, ChatTabEvent, ConnectionState};
use crate::twitch::irc::{IrcClient, IrcEvent};
use crate::twitch::oauth::Tokens;
use crate::twitch::{EmoteRegistry, Helix};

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
        let irc = IrcClient::connect(channel.clone(), token.clone(), login.clone());
        let events = irc.events.clone();
        let recent_http = http.clone();
        tab.irc = Some(irc);
        tab.connection = ConnectionState::Connecting;
        tab.reconnected_task = None;
        // Unless already under way. What is sent from now until the connection
        // is up is fetched then.
        tab.load_history(login.as_deref(), recent_http.clone(), cx);
        // Install the disk-cached third-party emote sets and badges right
        // away, so recent messages render with emotes and emote autocomplete
        // works before any network call finishes. Reading the cached JSON
        // sets is done on a background thread so it does not block the first
        // frame (the sets can total several megabytes). The channel-scoped
        // sets need the broadcaster id; it is remembered from the previous
        // run so they load from cache before the user-by-login call returns.
        if !tab.cached_third_party.2.is_empty() {
            let mut cached = registry_from_third_party(&tab.cached_third_party);
            insert_cached_badges(&mut cached, tab.broadcaster_id.as_deref());
            if let Some(account) = account_emotes.borrow().as_deref() {
                account.apply_to(&mut cached);
            }
            tab.set_registry(cached, cx);
        } else {
            let broadcaster_id = tab
                .broadcaster_id
                .clone()
                .or_else(|| crate::config::channel_id(&tab.login));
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

        // Re-install cached emote/badge sets when a background refresh lands
        // (the startup check for new emotes), so they appear without a restart.
        if tab.refresh_task.is_none() {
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
                    let relevant = matches!(
                        file.as_str(),
                        "ffz_global.json"
                            | "bttv_global.json"
                            | "7tv_global.json"
                            | "global.badges.json"
                    ) || broadcaster_id.as_deref().is_some_and(|id| {
                        file == format!("ffz_room_{id}.json")
                            || file == format!("bttv_user_{id}.json")
                            || file == format!("7tv_user_{id}.json")
                            || file == format!("{id}.badges.json")
                    });
                    if !relevant {
                        continue;
                    }
                    tab.update(cx, |tab, cx| {
                        tab.refresh_cached_sets(broadcaster_id.as_deref(), cx)
                    });
                }
            });
            tab.refresh_task = Some(task);
        }

        // Load channel id, emotes and badges in the background once connected.
        if let Some(token) = token.clone()
            && !client_id.is_empty()
        {
            let helix = Helix::new(client_id.clone(), token.clone(), http.clone());
            cx.spawn(async move |weak, cx| {
                let Ok(user) = helix.user_by_login(&channel).await else {
                    return;
                };
                let Some(user) = user else { return };
                let broadcaster_id = user.id.clone();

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
                    crate::emotes::ffz::channel_emotes(&http, &broadcaster_id),
                    crate::emotes::bttv::channel_emotes(&http, &broadcaster_id),
                    crate::emotes::seventv::channel_emotes(&http, &broadcaster_id),
                    crate::emotes::ffz::global_emotes(&http),
                    crate::emotes::bttv::global_emotes(&http),
                    crate::emotes::seventv::global_emotes(&http),
                );
                let mut sets = (
                    g_ffz.unwrap_or_default(),
                    g_bttv.unwrap_or_default(),
                    g_seven.unwrap_or_default(),
                );
                sets.0.extend(ch_ffz.unwrap_or_default());
                sets.1.extend(ch_bttv.unwrap_or_default());
                sets.2.extend(ch_seven.unwrap_or_default());

                // 7TV emote set ids to subscribe to for live updates:
                // the global set and this channel's set.
                // set id -> emote-set cache file (for persisting live updates)
                let (global_id, channel_id) = futures::join!(
                    crate::emotes::seventv::global_set_id(&http),
                    crate::emotes::seventv::channel_set_id(&http, &broadcaster_id),
                );
                let mut seven_sets: Vec<(String, String)> = Vec::new();
                if let Ok(id) = global_id {
                    seven_sets.push((id, "7tv_global.json".to_string()));
                }
                if let Ok(id) = channel_id {
                    seven_sets.push((id, format!("7tv_user_{broadcaster_id}.json")));
                }

                cx.update(|cx| {
                    if let Some(tab) = weak.upgrade() {
                        tab.update(cx, |tab, cx| {
                            let mut registry = EmoteRegistry::default();
                            insert_sets(&mut registry, &sets);
                            use crate::twitch::TwitchEmoteScope;
                            registry.insert_emotes_scoped(
                                twitch_emotes.channel.clone(),
                                TwitchEmoteScope::Channel(channel.clone()),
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
                            tab.twitch_emotes = twitch_emotes;
                            for chunk in badges {
                                registry.insert_badges(chunk);
                            }
                            tab.set_registry(registry, cx);
                            tab.cached_third_party = sets;
                            tab.broadcaster_id = Some(broadcaster_id.clone());
                            let changed = crate::config::channel_id(&tab.login).as_deref()
                                != Some(broadcaster_id.as_str());
                            crate::config::remember_channel_id(&tab.login, &broadcaster_id);
                            if changed {
                                // Persist the remembered id (so the next start
                                // can load the channel's cached sets offline).
                                let mut config = crate::config::Config::read_file();
                                config
                                    .channel_ids
                                    .insert(tab.login.clone(), broadcaster_id.clone());
                                config.save();
                            }
                            cx.emit(ChatTabEvent::ChannelLoaded);
                            if !seven_sets.is_empty() && tab.seventv_task.is_none() {
                                let set_ids: Vec<String> =
                                    seven_sets.iter().map(|(id, _)| id.clone()).collect();
                                let updates = crate::emotes::seventv::connect_events(set_ids);
                                tab.seventv_task = Some(cx.spawn(async move |weak, cx| {
                                    while let Ok(update) = updates.recv().await {
                                        let cache_file =
                                            crate::emotes::seventv::cache_file_for_set(
                                                &seven_sets,
                                                &update.set_id,
                                            )
                                            .map(str::to_string);
                                        cx.update(|cx| {
                                            if let Some(tab) = weak.upgrade() {
                                                tab.update(cx, |tab, cx| {
                                                    tab.apply_seventv_update(
                                                        &update,
                                                        cache_file.as_deref(),
                                                        cx,
                                                    )
                                                });
                                            }
                                        });
                                    }
                                }));
                            }
                        });
                    }
                });
            })
            .detach();
        }

        cx.spawn(async move |weak, cx| {
            while let Ok(ev) = events.recv().await {
                cx.update(|cx| {
                    if let Some(tab) = weak.upgrade() {
                        tab.update(cx, |tab, cx| match ev {
                            IrcEvent::Connected => {
                                let after_drop = tab.dropped;
                                tab.set_connected(cx);
                                tab.catch_up_recent(after_drop, recent_http.clone(), cx);
                                cx.notify();
                            }
                            IrcEvent::SelfState {
                                color,
                                badges,
                                subscriber,
                                emote_sets,
                            } => {
                                if let Some(subscriber) = subscriber {
                                    tab.subscribed = Some(subscriber);
                                }
                                if let Some(sets) = emote_sets
                                    && tab.my_emote_sets != sets
                                {
                                    tab.my_emote_sets = sets;
                                    tab.registry_version = tab.registry_version.wrapping_add(1);
                                }
                                if let Some(color) = color {
                                    tab.my_color = Some(color.clone());
                                    if let Some(me) = tab.me.clone() {
                                        tab.set_user_color(me, &color);
                                    }
                                    tab.version = tab.version.wrapping_add(1);
                                }
                                // Only USERSTATE carries the channel badges
                                // (the write connection's GLOBALUSERSTATE has
                                // the account's global badges and would wipe
                                // them).
                                if let Some(badges) = badges {
                                    if !badges.is_empty() {
                                        tab.my_badges = badges;
                                    }
                                    if !tab.role_known {
                                        tab.role_known = true;
                                        cx.emit(ChatTabEvent::RoleKnown);
                                    }
                                }
                            }
                            IrcEvent::Disconnected(reason) => {
                                tab.dropped = true;
                                tab.reconnected_task = None;
                                tab.connection = ConnectionState::Disconnected(reason);
                                cx.notify();
                            }
                            IrcEvent::Message(msg) => {
                                if !msg.id.is_empty() && tab.announcement_ids.contains(&msg.id) {
                                    // Already rendered from EventSub.
                                    return;
                                }
                                tab.push_message(&msg, cx);
                            }
                            IrcEvent::Announcement(a) => {
                                if let Some(line) = tab.irc_announcement_line(&a) {
                                    tab.push_line(line, cx);
                                }
                            }
                            IrcEvent::UserNotice(notice) => {
                                if let Some(line) = tab.user_notice_line(&notice) {
                                    tab.notify_mention(&line, cx);
                                    tab.push_line(line, cx);
                                }
                            }
                            IrcEvent::ClearMsg { msg_id, ts } => {
                                if let Some(line) = tab.clear_message(&msg_id, or_now(ts)) {
                                    tab.push_line(line, cx);
                                }
                            }
                            IrcEvent::ClearChat {
                                login,
                                user_id,
                                duration,
                                ts,
                            } => {
                                if let Some(line) =
                                    tab.clear_user(&login, &user_id, duration, or_now(ts))
                                {
                                    tab.push_line(line, cx);
                                }
                            }
                            IrcEvent::Notice(text) => {
                                // Twitch answers a bad/expired token with this
                                // notice: the tab is stuck reconnecting with
                                // a dead token, so tell the app to refresh or
                                // prompt for sign-in instead of just showing
                                // the raw line.
                                if text.to_lowercase().contains("login authentication failed") {
                                    cx.emit(ChatTabEvent::AuthFailed);
                                }
                                tab.push_system(text, crate::time::now_ms(), cx);
                            }
                        });
                    }
                });
            }
        })
        .detach();
    });
}
