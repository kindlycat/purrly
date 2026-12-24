//! The EventSub session: live state of the channels, AutoMod holds and
//! announcements.

use std::sync::Arc;

use gpui_kit::*;

use super::App;
use super::account::refresh_saved_tokens;
use crate::chat::ChatTab;
use crate::net::retry::retry;
use crate::twitch::oauth;

/// EventSub subsystem state (one WebSocket session for all topics: AutoMod
/// review, chat notifications, stream online/offline).
#[derive(Default)]
pub(super) struct LiveEvents {
    /// The signed-in user's id.
    pub(super) user_id: Option<String>,
    /// The current session id.
    pub(super) session: Option<String>,
    /// The generation of the running listener (bumped to stop it on sign-out /
    /// re-sign-in).
    pub(super) generation: u64,
    /// Channels (broadcaster ids) and event types subscribed to in the current
    /// EventSub session.
    pub(super) subscribed: std::collections::HashSet<(String, &'static str)>,
}

/// What to do with an AutoMod-held message (the header buttons).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum AutoModAction {
    /// Post the held message.
    Allow,
    /// Refuse the held message.
    Deny,
    /// Deny the held message and ban its sender.
    Ban,
}

impl App {
    /// Stops the EventSub listener (sign-out / token loss): bumps the
    /// generation so the running listener exits, and clears the session.
    /// `start_eventsub` opens a fresh session.
    pub(super) fn stop_eventsub(&mut self, cx: &mut Context<Self>) {
        self.live_events.generation = self.live_events.generation.wrapping_add(1);
        self.live_events.user_id = None;
        self.live_events.session = None;
        self.live_events.subscribed.clear();
        self.clear_live(cx);
    }

    /// Starts the EventSub listener (when signed in with a token that has
    /// the needed scopes): resolves the user id and connects to EventSub;
    /// the listener stops when superseded (`LiveEvents::generation` changes) or the
    /// app is dropped. Covers all EventSub topics for the open tabs.
    pub(super) fn start_eventsub(&mut self, cx: &mut Context<Self>) {
        self.live_events.generation = self.live_events.generation.wrapping_add(1);
        let generation = self.live_events.generation;
        self.live_events.user_id = None;
        self.live_events.session = None;
        self.live_events.subscribed.clear();
        // Refresh an expired token before opening the EventSub session, so
        // subscriptions are not created with a stale token.
        let Some(expired) = self.expired_tokens() else {
            self.open_eventsub(generation, cx);
            return;
        };
        cx.spawn(async move |weak, cx| {
            let fresh = smol::unblock(move || oauth::force_fresh(oauth::CLIENT_ID, expired)).await;
            cx.update(|cx| {
                if let Some(app) = weak.upgrade() {
                    app.update(cx, |this, cx| {
                        if this.live_events.generation == generation {
                            this.adopt_tokens(fresh.as_ref());
                            this.open_eventsub(generation, cx);
                        }
                    });
                }
            });
        })
        .detach();
    }

    /// [`Self::start_eventsub`], once the saved token had its chance to be
    /// refreshed.
    fn open_eventsub(&mut self, generation: u64, cx: &mut Context<Self>) {
        let Some(tokens) = self.sync_tokens() else {
            self.clear_live(cx);
            return;
        };
        if !oauth::has_required_scopes(&tokens.scopes) {
            return;
        }
        // The EventSub session also serves the live status (stream.online /
        // stream.offline), and the initial `/streams` check needs no extra
        // scope beyond a valid user token.
        self.check_live(cx);
        let helix = self.helix_authed().unwrap();
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let me = retry(
                || helix.current_user(),
                || {
                    cx.update(|cx| {
                        weak.upgrade()
                            .is_some_and(|app| app.read(cx).live_events.generation == generation)
                    })
                },
            )
            .await;
            let Some(me) = me.flatten() else {
                return;
            };
            let installed = cx.update(|cx| {
                let Some(app) = weak.upgrade() else {
                    return false;
                };
                app.update(cx, |this, _| {
                    if this.live_events.generation != generation {
                        return;
                    }
                    this.live_events.user_id = Some(me.id.clone());
                });
                true
            });
            if !installed {
                return;
            }
            let events = crate::twitch::eventsub::connect_events();
            while let Ok(event) = events.recv().await {
                let alive = cx.update(|cx| {
                    let Some(app) = weak.upgrade() else {
                        return false;
                    };
                    let mut ours = false;
                    app.update(cx, |this, cx| {
                        if this.live_events.generation != generation {
                            return;
                        }
                        ours = true;
                        this.handle_eventsub_event(event, cx);
                    });
                    ours
                });
                if !alive {
                    break;
                }
            }
        })
        .detach();
    }

    /// Handles any EventSub event (AutoMod holds/updates, chat notifications,
    /// stream online/offline) on the app's context.
    fn handle_eventsub_event(
        &mut self,
        event: crate::twitch::eventsub::Event,
        cx: &mut Context<Self>,
    ) {
        use crate::chat::AutoModStatus;
        use crate::twitch::eventsub::{CHANNEL_TOPICS, Event, MODERATOR_TOPICS};
        match event {
            Event::Session(session_id) => {
                self.live_events.session = Some(session_id.clone());
                self.live_events.subscribed.clear();
                // Subscriptions from earlier sessions (a previous run or a
                // dropped WebSocket) are stale: they linger as
                // `websocket_disconnected` and count against the client's
                // subscription limit, so delete the ones not for this session.
                if let Some(tokens) = self.sync_tokens() {
                    let http = self.http.clone();
                    let sid = session_id.clone();
                    cx.spawn(async move |_, _cx| {
                        let helix = crate::twitch::Helix::new(
                            oauth::CLIENT_ID,
                            tokens.access_token.clone(),
                            http,
                        )
                        .with_refresher(Arc::new(refresh_saved_tokens));
                        let Ok(subs) = helix.eventsub_subscriptions().await else {
                            return;
                        };
                        for sub in subs {
                            let Some(id) = sub["id"].as_str() else {
                                continue;
                            };
                            let is_ours = CHANNEL_TOPICS
                                .iter()
                                .chain(MODERATOR_TOPICS)
                                .any(|(topic, _)| sub["type"] == *topic);
                            let sub_session = sub["transport"]["session_id"].as_str();
                            if is_ours && sub_session != Some(sid.as_str()) {
                                let _ = helix.delete_eventsub_subscription(id).await;
                            }
                        }
                    })
                    .detach();
                }
                let all: Vec<String> = self
                    .tabs
                    .iter()
                    .filter_map(|t| t.read(cx).broadcaster_id.clone())
                    .collect();
                self.subscribe(CHANNEL_TOPICS, &all, &session_id, cx);
                // AutoMod only for channels we may moderate (role known).
                let ids: Vec<String> = self
                    .tabs
                    .iter()
                    .filter(|t| t.read(cx).role_known() && t.read(cx).can_moderate())
                    .filter_map(|t| t.read(cx).broadcaster_id.clone())
                    .collect();
                self.subscribe(MODERATOR_TOPICS, &ids, &session_id, cx);
            }
            Event::AutoModHold(hold) => {
                let Some(tab) = self.tab_by_login(&hold.broadcaster_login, cx) else {
                    return;
                };
                tab.update(cx, |tab, cx| tab.push_automod(&hold, cx));
            }
            Event::AutoModUpdate(update) => {
                let status = match update.status.as_str() {
                    "approved" => AutoModStatus::Allowed,
                    "denied" => AutoModStatus::Denied,
                    _ => return,
                };
                let Some(tab) = self.tab_by_login(&update.broadcaster_login, cx) else {
                    return;
                };
                tab.update(cx, |tab, cx| {
                    tab.set_automod_status(&update.message_id, status, cx)
                });
            }
            Event::Announcement(ann) => {
                let Some(tab) = self.tab_by_login(&ann.broadcaster_login, cx) else {
                    return;
                };
                tab.update(cx, |tab, cx| tab.push_announcement(&ann, cx));
            }
            Event::StreamOnline { broadcaster_login } => {
                self.set_tab_live(&broadcaster_login, true, cx);
            }
            Event::StreamOffline { broadcaster_login } => {
                self.set_tab_live(&broadcaster_login, false, cx);
            }
        }
    }

    /// Clears the live dot on every tab (signed out, or a token that cannot
    /// read stream status).
    fn clear_live(&mut self, cx: &mut Context<Self>) {
        for tab in &self.tabs {
            tab.update(cx, |tab, cx| tab.set_live(false, cx));
        }
        self.changed(cx);
    }

    fn tab_by_login(&self, login: &str, cx: &Context<Self>) -> Option<Entity<ChatTab>> {
        self.tabs
            .iter()
            .find(|t| t.read(cx).login.eq_ignore_ascii_case(login))
            .cloned()
    }

    /// Marks the tab for `login` live or offline (the live dot).
    fn set_tab_live(&mut self, login: &str, live: bool, cx: &mut Context<Self>) {
        let Some(tab) = self.tab_by_login(login, cx) else {
            return;
        };
        tab.update(cx, |tab, cx| tab.set_live(live, cx));
        self.changed(cx);
    }

    /// Checks which open channels are currently streaming (Helix `/streams`,
    /// which returns only live channels) and sets the live dot on their tabs.
    /// Best effort: on error the dots stay as they are (EventSub events
    /// still keep them up to date).
    pub(super) fn check_live(&mut self, cx: &mut Context<Self>) {
        let Some(helix) = self.helix_authed() else {
            return;
        };
        let logins: Vec<String> = self.tabs.iter().map(|t| t.read(cx).login.clone()).collect();
        if logins.is_empty() {
            return;
        }
        let generation = self.live_events.generation;
        cx.spawn(async move |weak, cx| {
            let Ok(live) = helix.live_streams(&logins).await else {
                return;
            };
            cx.update(|cx| {
                let Some(app) = weak.upgrade() else {
                    return;
                };
                app.update(cx, |this, cx| {
                    if this.live_events.generation != generation {
                        return;
                    }
                    for tab in &this.tabs {
                        let login = tab.read(cx).login.clone();
                        let is_live = live.iter().any(|l| l.eq_ignore_ascii_case(&login));
                        tab.update(cx, |tab, cx| tab.set_live(is_live, cx));
                    }
                    this.changed(cx);
                });
            });
        })
        .detach();
    }

    /// Creates the EventSub subscriptions to `topics` in the channels
    /// `broadcaster_ids` (once per session). Failures are ignored.
    pub(super) fn subscribe(
        &mut self,
        topics: &'static [crate::twitch::eventsub::Topic],
        broadcaster_ids: &[String],
        session_id: &str,
        cx: &mut Context<Self>,
    ) {
        let (Some(helix), Some(user_id)) = (self.helix_authed(), self.live_events.user_id.clone())
        else {
            return;
        };
        for broadcaster_id in broadcaster_ids {
            for &(topic, version) in topics {
                if !self
                    .live_events
                    .subscribed
                    .insert((broadcaster_id.clone(), topic))
                {
                    continue;
                }
                let helix = helix.clone();
                let session_id = session_id.to_string();
                let condition = crate::twitch::eventsub::condition(topic, broadcaster_id, &user_id);
                cx.spawn(async move |_, _| {
                    let _ = helix
                        .create_eventsub_subscription(topic, version, condition, &session_id)
                        .await;
                })
                .detach();
            }
        }
    }

    /// Allows or denies a held AutoMod message (Helix "Manage Held AutoMod
    /// Messages"); the line is updated on success, a notice is added on
    /// failure.
    pub(super) fn automod_action(
        &mut self,
        msg_id: &str,
        action: AutoModAction,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self
            .tabs
            .iter()
            .find(|t| t.read(cx).has_automod(msg_id))
            .cloned()
        else {
            return;
        };
        let (Some(helix), Some(user_id)) = (self.helix_authed(), self.live_events.user_id.clone())
        else {
            tab.update(cx, |tab, cx| {
                tab.add_notice(
                    "You must be signed in to manage AutoMod messages.".into(),
                    cx,
                )
            });
            self.changed(cx);
            return;
        };
        let broadcaster_id = tab.read(cx).broadcaster_id.clone();
        let target_user_id = tab
            .read(cx)
            .lines
            .iter()
            .find(|l| l.automod.as_ref().is_some_and(|a| a.msg_id == msg_id))
            .map(|l| l.user_id.clone())
            .unwrap_or_default();
        let msg_id = msg_id.to_string();
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let result: anyhow::Result<()> = async {
                match action {
                    AutoModAction::Allow => {
                        helix
                            .manage_automod_message(&user_id, &msg_id, "ALLOW")
                            .await
                    }
                    AutoModAction::Deny => {
                        helix
                            .manage_automod_message(&user_id, &msg_id, "DENY")
                            .await
                    }
                    AutoModAction::Ban => {
                        let broadcaster_id = broadcaster_id
                            .ok_or_else(|| anyhow::anyhow!("channel is not loaded yet"))?;
                        // The held message is denied; the sender is banned.
                        let _ = helix
                            .manage_automod_message(&user_id, &msg_id, "DENY")
                            .await;
                        helix
                            .ban_chat_user(&broadcaster_id, &user_id, &target_user_id, None, None)
                            .await
                    }
                }
            }
            .await;
            cx.update(|cx| {
                if let Some(app) = weak.upgrade() {
                    app.update(cx, |this, cx| {
                        this.sync_tokens();
                        match result {
                            Ok(()) => {
                                let status = match action {
                                    AutoModAction::Allow => crate::chat::AutoModStatus::Allowed,
                                    AutoModAction::Deny | AutoModAction::Ban => {
                                        crate::chat::AutoModStatus::Denied
                                    }
                                };
                                tab.update(cx, |tab, cx| {
                                    tab.set_automod_status(&msg_id, status, cx)
                                });
                            }
                            Err(e) => {
                                let verb = match action {
                                    AutoModAction::Allow => "allow",
                                    AutoModAction::Deny => "deny",
                                    AutoModAction::Ban => "ban",
                                };
                                tab.update(cx, |tab, cx| {
                                    tab.add_notice(
                                        format!("Failed to {verb} AutoMod message: {e}"),
                                        cx,
                                    )
                                });
                            }
                        }
                        this.changed(cx);
                    });
                }
            });
        })
        .detach();
    }
}
