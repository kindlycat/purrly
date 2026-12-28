//! The EventSub session (AutoMod holds and whispers) and the live state of the channels.

use std::time::Duration;

use gpui_kit::*;

use super::App;
use super::account::account_id;
use crate::chat::ChatTab;
use crate::config;
use crate::net::retry::retry;
use crate::twitch::eventsub::Topic;
use crate::twitch::oauth;
use crate::twitch::pins::Moderator;

/// How often the live state of the channels is checked.
const LIVE_CHECK_INTERVAL: Duration = Duration::from_secs(15);

/// EventSub subsystem state (one WebSocket session for all channels).
#[derive(Default)]
pub(super) struct LiveEvents {
    /// The signed-in user's id.
    pub(super) user_id: Option<String>,
    /// The current session id.
    pub(super) session: Option<String>,
    /// The generation of the running listener (bumped to stop it on sign-out /
    /// re-sign-in).
    pub(super) generation: u64,
    /// Channels (broadcaster ids; the user's own id for whispers) and event
    /// types subscribed to in the current EventSub session, and whether Twitch
    /// has answered.
    pub(super) subscribed: std::collections::HashMap<(String, Topic), bool>,
    /// How many live checks were started.
    live_checks: u64,
    /// The number of the last live check whose answer was used.
    last_live_check: u64,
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
    /// app is dropped.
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
        if !tokens.allow(oauth::EVENT_SCOPES) {
            return;
        }
        self.keep_checking_live(generation, cx);
        let helix = self.helix_authed().unwrap();
        let saved_id = self.config.user_id.clone();
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let me = retry(
                || account_id(&helix, saved_id.clone()),
                || {
                    cx.update(|cx| {
                        weak.upgrade()
                            .is_some_and(|app| app.read(cx).live_events.generation == generation)
                    })
                },
            )
            .await;
            let Some(me) = me else {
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
                    this.live_events.user_id = Some(me);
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

    /// Handles an EventSub event on the app's context.
    fn handle_eventsub_event(
        &mut self,
        event: crate::twitch::eventsub::Event,
        cx: &mut Context<Self>,
    ) {
        use crate::chat::AutoModStatus;
        use crate::twitch::eventsub::{Event, MODERATOR_TOPICS, WHISPER_TOPIC};
        match event {
            Event::Session(session_id) => {
                self.live_events.session = Some(session_id.clone());
                self.live_events.subscribed.clear();
                // Subscriptions from earlier sessions (a previous run or a
                // dropped WebSocket) are stale: they linger as
                // `websocket_disconnected` and count against the client's
                // subscription limit, so delete them. The enabled ones of
                // another session belong to another running copy of the app.
                if let Some(tokens) = self.sync_tokens() {
                    let http = self.http.clone();
                    cx.spawn(async move |_, _cx| {
                        let helix = crate::twitch::Helix::new(
                            oauth::CLIENT_ID,
                            tokens.access_token.clone(),
                            http,
                        )
                        .with_refresher(oauth::refresher());
                        let Ok(subs) = helix.eventsub_subscriptions().await else {
                            return;
                        };
                        for sub in subs {
                            let Some(id) = sub["id"].as_str() else {
                                continue;
                            };
                            let is_ours = MODERATOR_TOPICS
                                .iter()
                                .chain([&WHISPER_TOPIC])
                                .any(|(topic, _)| sub["type"] == *topic);
                            if is_ours && sub["status"] != "enabled" {
                                let _ = helix.delete_eventsub_subscription(id).await;
                            }
                        }
                    })
                    .detach();
                }
                for tab in self.tabs.clone() {
                    self.subscribe(&tab, cx);
                }
                // A sign-in from before the app asked for it lacks the scope.
                let allowed = self
                    .config
                    .tokens
                    .as_ref()
                    .is_some_and(|tokens| tokens.allow("user:manage:whispers"));
                if allowed && let Some(me) = self.live_events.user_id.clone() {
                    self.request_subscription(WHISPER_TOPIC, me, &session_id, cx);
                }
            }
            Event::Moved(session_id) => {
                self.live_events.session = Some(session_id.clone());
                // What Twitch accepted moved along. The other requests were for
                // the old session.
                let unanswered: Vec<(String, Topic)> = self
                    .live_events
                    .subscribed
                    .iter()
                    .filter(|(_, answered)| !**answered)
                    .map(|(subscription, _)| subscription.clone())
                    .collect();
                for (broadcaster_id, topic) in unanswered {
                    self.request_subscription(topic, broadcaster_id, &session_id, cx);
                }
            }
            Event::AutoModHold(hold) => {
                let Some(tab) = self.tab_by_login(&hold.broadcaster_login, cx) else {
                    return;
                };
                tab.update(cx, |tab, cx| tab.push_automod(&hold, cx));
            }
            Event::AutoModUpdate(update) => {
                let Some(status) = AutoModStatus::from_update(&update.status) else {
                    return;
                };
                let Some(tab) = self.tab_by_login(&update.broadcaster_login, cx) else {
                    return;
                };
                tab.update(cx, |tab, cx| {
                    tab.set_automod_status(&update.message_id, status, cx)
                });
            }
            Event::Whisper(whisper) => self.note_whisper(whisper, cx),
        }
    }

    /// Clears the live dot on every tab and the live notice (signed out, or a
    /// token that cannot read stream status).
    fn clear_live(&mut self, cx: &mut Context<Self>) {
        for tab in &self.tabs {
            tab.update(cx, |tab, cx| tab.clear_live(cx));
        }
        self.live_notices.clear();
        self.changed(cx);
    }

    fn tab_by_login(&self, login: &str, cx: &Context<Self>) -> Option<Entity<ChatTab>> {
        self.tabs
            .iter()
            .find(|t| t.read(cx).login.eq_ignore_ascii_case(login))
            .cloned()
    }

    /// Checks the live status of the open channels now and every
    /// [`LIVE_CHECK_INTERVAL`], until the `generation` is superseded or the
    /// app is dropped.
    fn keep_checking_live(&mut self, generation: u64, cx: &mut Context<Self>) {
        cx.spawn(async move |weak, cx| {
            loop {
                let check = cx.update(|cx| {
                    weak.update(cx, |this, cx| {
                        let current = this.live_events.generation == generation;
                        current.then(|| this.request_live(cx))
                    })
                    .ok()
                    .flatten()
                });
                let Some(check) = check else {
                    break;
                };
                // The request may take longer than the interval.
                check.await;
                smol::Timer::after(LIVE_CHECK_INTERVAL).await;
            }
        })
        .detach();
    }

    /// Checks the live state of the channels now.
    pub(super) fn check_live(&mut self, cx: &mut Context<Self>) {
        self.request_live(cx).detach();
    }

    /// Checks which open channels are currently streaming (Helix `/streams`,
    /// which returns only live channels) and updates their tabs.
    /// Best effort: on error they stay as they are until the next check.
    fn request_live(&mut self, cx: &mut Context<Self>) -> Task<()> {
        let Some(helix) = self.helix_authed() else {
            return Task::ready(());
        };
        // One malformed name would make Twitch refuse the whole request.
        let logins: Vec<String> = self
            .tabs
            .iter()
            .map(|t| t.read(cx).login.clone())
            .filter(|login| crate::twitch::is_valid_login(login))
            .collect();
        if logins.is_empty() {
            return Task::ready(());
        }
        let generation = self.live_events.generation;
        self.live_events.live_checks += 1;
        let check = self.live_events.live_checks;
        cx.spawn(async move |weak, cx| {
            let Ok(live) = helix.live_streams(&logins).await else {
                return;
            };
            cx.update(|cx| {
                let Some(app) = weak.upgrade() else {
                    return;
                };
                app.update(cx, |this, cx| {
                    // A check started later may have been answered already.
                    if this.live_events.generation != generation
                        || check < this.live_events.last_live_check
                    {
                        return;
                    }
                    this.live_events.last_live_check = check;
                    let mut changed = Vec::new();
                    for tab in this.tabs.clone() {
                        let login = tab.read(cx).login.clone();
                        // A tab opened since then has its own check.
                        if !logins.contains(&login) {
                            continue;
                        }
                        let stream = live
                            .iter()
                            .find(|s| s.user_login.eq_ignore_ascii_case(&login));
                        let is_live = stream.is_some();
                        if tab.read(cx).is_live() != is_live {
                            changed.push(tab.clone());
                        }
                        let announced = tab.update(cx, |tab, cx| tab.set_live(is_live, cx));
                        this.note_live(&login, announced, stream, cx);
                    }
                    if !changed.is_empty() {
                        if config::settings().group_online_tabs {
                            this.regroup_tabs(&changed, cx);
                        }
                        this.changed(cx);
                    }
                });
            });
        })
    }

    /// Creates the EventSub subscriptions for the channel of `tab` (once per
    /// session), trying again after a failure that may pass, and lets the tab
    /// load the pinned message as a moderator. Only where the user may moderate,
    /// so that Twitch never gets a request it would reject with 403: call it
    /// again once the session, the channel's id or the user's role is known.
    pub(super) fn subscribe(&mut self, tab: &Entity<ChatTab>, cx: &mut Context<Self>) {
        let entity = tab;
        let tab = tab.read(cx);
        let (true, true, Some(broadcaster_id), Some(session_id)) = (
            tab.role_known(),
            tab.can_moderate(),
            tab.broadcaster_id.clone(),
            self.live_events.session.clone(),
        ) else {
            return;
        };
        for &topic in crate::twitch::eventsub::MODERATOR_TOPICS {
            let subscription = (broadcaster_id.clone(), topic);
            if !self.live_events.subscribed.contains_key(&subscription) {
                self.request_subscription(topic, subscription.0, &session_id, cx);
            }
        }
        if let (Some(helix), Some(user_id)) =
            (self.helix_authed(), self.live_events.user_id.clone())
        {
            let moderator = Moderator { helix, user_id };
            entity.update(cx, |tab, cx| tab.follow_pin_as(moderator, cx));
        }
    }

    /// Creates one EventSub subscription, see [`Self::subscribe`].
    fn request_subscription(
        &mut self,
        topic: Topic,
        broadcaster_id: String,
        session_id: &str,
        cx: &mut Context<Self>,
    ) {
        let (Some(helix), Some(user_id)) = (self.helix_authed(), self.live_events.user_id.clone())
        else {
            return;
        };
        let (name, version) = topic;
        let condition = crate::twitch::eventsub::condition(topic, &broadcaster_id, &user_id);
        let subscription = (broadcaster_id, topic);
        self.live_events
            .subscribed
            .insert(subscription.clone(), false);
        let session_id = session_id.to_string();
        cx.spawn(async move |weak, cx| {
            let is_current = |this: &Self| this.live_events.session.as_ref() == Some(&session_id);
            retry(
                || {
                    let condition = condition.clone();
                    helix.create_eventsub_subscription(name, version, condition, &session_id)
                },
                || cx.update(|cx| weak.upgrade().is_some_and(|app| is_current(app.read(cx)))),
            )
            .await;
            let _ = weak.update(cx, |this, _| {
                if is_current(this) {
                    this.live_events.subscribed.insert(subscription, true);
                }
            });
        })
        .detach();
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
