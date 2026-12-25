//! Opening, closing, selecting, reordering and connecting channel tabs.

use gpui::prelude::FluentBuilder as _;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{DialogAction, DialogFooter};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::*;

use super::App;
use super::contrast::readable_on;
use super::status_bar::AuthNotice;
use super::tab_bar::in_view;
use crate::chat::{self, ChatTab, ChatTabEvent};
use crate::config;
use crate::sound::{mention_sound_applies, play_mention_sound};
use crate::twitch::oauth;

/// Whether something was entered that does not name a channel.
fn not_a_channel(value: &str) -> bool {
    !value.trim().is_empty() && crate::twitch::channel_login(value).is_none()
}

/// The order of the tabs, as their old positions, with the live ones first.
/// `tabs` says of each tab whether it is live and whether that just changed.
/// The changed ones go to the end of the live ones; otherwise the order stays.
fn regrouped(tabs: &[(bool, bool)]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..tabs.len()).collect();
    order.sort_by_key(|&i| match tabs[i] {
        (true, false) => 0,
        (true, true) => 1,
        (false, true) => 2,
        (false, false) => 3,
    });
    order
}

/// Where the tab at `from` lands when it is dragged to `to` and live tabs are
/// kept first: as close as it gets without mixing them with the others. `live`
/// says of each tab whether it is live; the live ones are first.
fn position_in_group(live: &[bool], from: usize, to: usize) -> usize {
    let online = live.iter().filter(|&&live| live).count();
    if live[from] {
        to.min(online - 1)
    } else {
        to.max(online)
    }
}

impl App {
    /// Opens and connects the saved channels, selecting the last-used one.
    pub(super) fn restore_tabs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let channels = self.config.channels.clone();
        // Restoring each tab selects it while adding (and updates the last
        // channel), so remember the last-used one and re-select it after.
        let last_channel = self.config.last_channel.clone();
        for ch in channels {
            self.create_tab(ch, window, cx);
        }
        self.connect_tabs(self.tabs.clone(), cx);
        if let Some(last) = &last_channel {
            if let Some(idx) = self.tabs.iter().position(|t| t.read(cx).login == *last) {
                self.select_tab(idx, cx);
            } else {
                self.config.last_channel = Some(last.clone());
                config::remember_last_channel(None);
            }
        }
    }

    /// Reconnects every tab with the current credentials.
    pub(super) fn reconnect_tabs(&mut self, cx: &mut Context<Self>) {
        self.auth.refresh_task = None;
        // Refresh before reconnecting so an expired access token does not
        // make every IRC session fail with `Login authentication failed`.
        let Some(expired) = self.expired_tokens() else {
            self.auth.reconnect_task = None;
            self.restart_tabs(self.config.tokens.clone(), cx);
            return;
        };
        self.auth.reconnect_task = Some(cx.spawn(async move |weak, cx| {
            let fresh = smol::unblock(move || oauth::force_fresh(oauth::CLIENT_ID, expired)).await;
            cx.update(|cx| {
                if let Some(app) = weak.upgrade() {
                    app.update(cx, |this, cx| {
                        this.adopt_tokens(fresh.as_ref());
                        if fresh.is_none() {
                            this.refresh_when_possible(cx);
                        }
                        this.restart_tabs(fresh, cx);
                    });
                }
            });
        }));
    }

    fn restart_tabs(&mut self, tokens: Option<oauth::Tokens>, cx: &mut Context<Self>) {
        for tab in self.tabs.clone() {
            tab.update(cx, |tab, _| tab.close());
            chat::start(
                &tab,
                cx,
                self.http.clone(),
                oauth::CLIENT_ID.to_string(),
                tokens.clone(),
                self.config.login.clone(),
                self.auth.account_emotes.clone(),
            );
        }
        self.changed(cx);
    }

    /// Makes the tab at `idx` the active one and clears its unread-mention
    /// dot; remembers it as the last used channel, which is saved when the app
    /// quits. The tab bar scrolls to it.
    pub(super) fn select_tab(&mut self, idx: usize, cx: &mut Context<Self>) {
        if idx >= self.tabs.len() {
            return;
        }
        self.titlebar.tab_scroll.scroll_to_item(idx);
        self.titlebar.side_tab_scroll.scroll_to_item(idx);
        self.active = idx;
        self.popups.moderation = None;
        let tab = self.tabs[idx].clone();
        tab.update(cx, |tab, cx| {
            if tab.unread_mentions {
                tab.unread_mentions = false;
                cx.notify();
            }
        });
        let login = tab.read(cx).login.clone();
        self.config.last_channel = Some(login.clone());
        self.close_live_notice(&login, cx);
        config::remember_last_channel(Some(login));
        self.changed(cx);
    }

    /// Closes the tab at `idx`: stops its chat, removes it from the tab list
    /// and the saved channels. The previously active tab stays active; if it
    /// was the one closed, the tab taking its slot (or the last one) becomes
    /// active.
    pub(super) fn close_tab(&mut self, idx: usize, cx: &mut Context<Self>) {
        if idx >= self.tabs.len() {
            return;
        }
        self.titlebar.hovered_tab = None;
        let active_tab = self.tabs.get(self.active).cloned();
        let tab = self.tabs.remove(idx);
        tab.update(cx, |tab, _| tab.close());
        let login = tab.read(cx).login.clone();
        self.config.channels.retain(|c| c != &login);
        self.close_live_notice(&login, cx);
        if self.tabs.is_empty() {
            self.active = 0;
            self.config.last_channel = None;
            config::remember_last_channel(None);
            self.config.save();
            self.changed(cx);
            return;
        }
        self.active = active_tab
            .and_then(|t| self.tabs.iter().position(|x| *x == t))
            .unwrap_or_else(|| idx.min(self.tabs.len() - 1));
        if let Some(tab) = self.tabs.get(self.active) {
            let login = tab.read(cx).login.clone();
            self.config.last_channel = Some(login.clone());
            config::remember_last_channel(Some(login));
        }
        self.popups.moderation = None;
        self.config.save();
        self.changed(cx);
    }

    /// Moves the tab at `from` to position `to` (drag-reordering the tab
    /// strip), or as close as the setting to keep online channels first allows.
    /// The active tab stays the same one.
    pub(super) fn move_tab(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        let n = self.tabs.len();
        if from >= n || to >= n {
            return;
        }
        let to = if config::settings().group_online_tabs {
            let live: Vec<_> = self.tabs.iter().map(|t| t.read(cx).is_live()).collect();
            position_in_group(&live, from, to)
        } else {
            to
        };
        if from == to {
            return;
        }
        self.titlebar.hovered_tab = None;
        let active_tab = self.tabs.get(self.active).cloned();
        let tab = self.tabs.remove(from);
        self.tabs.insert(to, tab);
        if let Some(a) = active_tab
            && let Some(ix) = self.tabs.iter().position(|t| *t == a)
        {
            self.active = ix;
        }
        self.config.channels = self.tabs.iter().map(|t| t.read(cx).login.clone()).collect();
        self.config.save();
        self.changed(cx);
    }

    /// Puts the tabs of online channels first, with the ones that just went
    /// online or offline (`changed`) at the end of them. The active tab stays
    /// the same one, and stays in view.
    pub(super) fn regroup_tabs(&mut self, changed: &[Entity<ChatTab>], cx: &mut Context<Self>) {
        let states: Vec<_> = self
            .tabs
            .iter()
            .map(|t| (t.read(cx).is_live(), changed.contains(t)))
            .collect();
        let order = regrouped(&states);
        if order.is_sorted() {
            return;
        }
        self.tabs = order.iter().map(|&i| self.tabs[i].clone()).collect();
        if let Some(active) = order.iter().position(|&i| i == self.active) {
            for (scroll, axis) in [
                (&self.titlebar.tab_scroll, Axis::Horizontal),
                (&self.titlebar.side_tab_scroll, Axis::Vertical),
            ] {
                if in_view(scroll, self.active, axis) {
                    scroll.scroll_to_item(active);
                }
            }
            self.active = active;
        }
        self.config.channels = self.tabs.iter().map(|t| t.read(cx).login.clone()).collect();
        self.config.save();
        self.changed(cx);
    }

    pub(super) fn add_tab(
        &mut self,
        login: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> usize {
        let count = self.tabs.len();
        let idx = self.create_tab(login, window, cx);
        // An already open channel is only selected.
        if self.tabs.len() > count {
            self.config.save();
            self.connect_tabs(vec![self.tabs[idx].clone()], cx);
        }
        idx
    }

    /// Opens the channel `login`, which was just listed as live. Its tab is
    /// shown as live at once, before the next check confirms it.
    pub(super) fn add_live_tab(
        &mut self,
        login: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let count = self.tabs.len();
        let idx = self.add_tab(login, window, cx);
        // An already open channel has its own checks.
        if self.tabs.len() == count {
            return;
        }
        let tab = self.tabs[idx].clone();
        tab.update(cx, |tab, cx| tab.set_live(true, cx));
        if config::settings().group_online_tabs {
            self.regroup_tabs(&[tab], cx);
            // Scrolls to its new place: it was not drawn at the old one yet.
            self.select_tab(self.active, cx);
        }
    }

    pub(super) fn create_tab(
        &mut self,
        login: String,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> usize {
        let Some(login) = crate::twitch::channel_login(&login) else {
            return self.active;
        };
        if let Some(idx) = self.tabs.iter().position(|t| t.read(cx).login == login) {
            self.select_tab(idx, cx);
            return idx;
        }
        let tab = cx.new(|cx| ChatTab::new(login.clone(), cx));
        // A mention plays a notification sound unless it is in the active tab
        // of the focused window (where it is read right away). In the active
        // tab it is seen immediately, so it leaves no unread dot.
        cx.subscribe(&tab, |this, tab, event: &ChatTabEvent, cx| {
            if matches!(event, ChatTabEvent::ChannelLoaded) {
                // The channel id is known now: subscribe to its chat
                // notifications (announcements) when the EventSub session is
                // up, and check whether it is live right away.
                if let Some(session) = this.live_events.session.clone()
                    && let Some(id) = tab.read(cx).broadcaster_id.clone()
                {
                    this.subscribe(crate::twitch::eventsub::CHANNEL_TOPICS, &[id], &session, cx);
                }
                this.check_live(cx);
                return;
            }
            if matches!(event, ChatTabEvent::Reconnected) {
                // It may have changed elsewhere, such as on twitch.tv.
                this.load_blocked_users(cx);
                return;
            }
            if matches!(event, ChatTabEvent::RoleKnown) {
                // Our channel role is known now: subscribe to the channel's
                // AutoMod events only when we may moderate it (moderator or
                // broadcaster), so Twitch never gets a subscription it
                // would reject with 403.
                if tab.read(cx).can_moderate()
                    && let Some(session) = this.live_events.session.clone()
                    && let Some(id) = tab.read(cx).broadcaster_id.clone()
                {
                    this.subscribe(
                        crate::twitch::eventsub::MODERATOR_TOPICS,
                        &[id],
                        &session,
                        cx,
                    );
                }
                return;
            }
            if let ChatTabEvent::AuthFailed(token) = event {
                // Every tab reports it; the first one already moved them all
                // to another connection if a good token was at hand.
                if tab.read(cx).uses_token(token) {
                    this.replace_rejected_tokens(token, cx);
                }
                return;
            }
            let tab_active = this.tabs.get(this.active) == Some(&tab);
            if tab_active {
                tab.update(cx, |tab, cx| {
                    if tab.unread_mentions {
                        tab.unread_mentions = false;
                        cx.notify();
                    }
                });
            }
            if config::settings().mention_sound
                && mention_sound_applies(tab_active, this.window.active)
            {
                play_mention_sound(config::settings().mention_sound_volume);
                this.changed(cx);
            }
        })
        .detach();
        self.tabs.push(tab.clone());
        let idx = self.tabs.len() - 1;
        self.config.add_channel(&login);
        self.select_tab(idx, cx);
        idx
    }

    /// Loads the history of new tabs, then connects them to chat with a token
    /// refreshed once for all of them.
    pub(super) fn connect_tabs(&mut self, tabs: Vec<Entity<ChatTab>>, cx: &mut Context<Self>) {
        let client_id = oauth::CLIENT_ID.to_string();
        let tokens = self.sync_tokens();
        let login_user = self.config.login.clone();
        let sign_in = tokens.as_ref().map(|t| t.sign_in);
        for tab in &tabs {
            tab.update(cx, |tab, cx| {
                tab.load_history(login_user.as_deref(), self.http.clone(), cx)
            });
        }

        // Refresh expired tokens before connecting, then start the tabs.
        let http = self.http.clone();
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            // `force_fresh` serializes refreshes and re-reads the saved
            // refresh token under the lock, so it doesn't race another
            // refresh over Twitch's refresh-token rotation. `None` means the
            // token is expired and could not be refreshed: connect read-only
            // instead of sending a dead token (which Twitch rejects with
            // `Login authentication failed`).
            let fresh = match tokens {
                Some(t) if !client_id.is_empty() => {
                    let client_id = client_id.clone();
                    smol::unblock(move || oauth::force_fresh(&client_id, t)).await
                }
                other => other,
            };
            // Persist a refreshed token if it changed.
            cx.update(|cx| {
                if let Some(view) = weak.upgrade() {
                    view.update(cx, |this, cx| {
                        // The user signed in or out during the refresh, which
                        // reconnected all tabs with the account used now.
                        if this.config.tokens.as_ref().map(|t| t.sign_in) != sign_in
                            || this.config.login != login_user
                        {
                            return;
                        }
                        if fresh.is_some() {
                            this.adopt_tokens(fresh.as_ref());
                        } else if this.config.tokens.is_some() {
                            // Expired and unrefreshable: prompt to sign in
                            // again rather than silently failing in chat.
                            this.auth.notice = Some(AuthNotice::SessionExpired);
                            this.refresh_when_possible(cx);
                        }
                        for tab in &tabs {
                            chat::start(
                                tab,
                                cx,
                                http.clone(),
                                client_id.clone(),
                                fresh.clone(),
                                login_user.clone(),
                                this.auth.account_emotes.clone(),
                            );
                        }
                        this.changed(cx);
                    });
                }
            });
        })
        .detach();
    }

    pub(super) fn open_new_channel_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Channel nickname or link"));
        // The entered text is not a channel; shown until it is changed.
        let invalid = std::rc::Rc::new(std::cell::Cell::new(false));
        self.channel_input = Some(input.clone());

        let enter_input = input.clone();
        let enter_invalid = invalid.clone();
        cx.subscribe_in(
            &input,
            window,
            move |this, _, ev: &InputEvent, window, cx| {
                if let InputEvent::Change = ev
                    && enter_invalid.replace(false)
                {
                    window.refresh();
                }
                if let InputEvent::PressEnter { .. } = ev {
                    let value = enter_input.read(cx).value().to_string();
                    if not_a_channel(&value) {
                        enter_invalid.set(true);
                        window.refresh();
                        return;
                    }
                    if !value.trim().is_empty() {
                        this.add_tab(value, window, cx);
                    }
                    this.channel_input = None;
                    this.changed(cx);
                    window.close_dialog(cx);
                    this.focus_message_input(window, cx);
                }
            },
        )
        .detach();

        let weak_ok = cx.weak_entity();
        let ok_input = input.clone();
        window.open_dialog(cx, move |dialog, _window, _cx| {
            let input = ok_input.clone();
            let ok_input = ok_input.clone();
            let weak = weak_ok.clone();
            let shown_invalid = invalid.clone();
            let ok_invalid = invalid.clone();
            dialog
                .title("Add channel")
                .content(move |content, _window, cx| {
                    let colors = cx.theme().colors;
                    content
                        .child(Input::new(&input).w_full())
                        .when(shown_invalid.get(), |el| {
                            el.child(
                                div()
                                    .text_sm()
                                    .text_color(readable_on(colors.danger, colors.background))
                                    .child("Not a Twitch channel name or link"),
                            )
                        })
                })
                .footer(DialogFooter::new().child(
                    DialogAction::new().child(Button::new("add-channel-ok").primary().label("Add")),
                ))
                .on_ok(move |_, window, cx| {
                    let value = ok_input.read(cx).value().to_string();
                    if not_a_channel(&value) {
                        ok_invalid.set(true);
                        window.refresh();
                        return false;
                    }
                    if let Some(app) = weak.upgrade() {
                        app.update(cx, |this, cx| {
                            if !value.trim().is_empty() {
                                this.add_tab(value, window, cx);
                            }
                            this.channel_input = None;
                            this.focus_message_input(window, cx);
                            this.changed(cx);
                        });
                    }
                    true
                })
        });
    }

    /// A click on the tab at `idx`: selects it, or, when it is the second
    /// click of a double click on that tab, opens the streamer's Twitch page
    /// in the browser.
    pub(super) fn click_tab(&mut self, idx: usize, window: &mut Window, cx: &mut Context<Self>) {
        if idx >= self.tabs.len() {
            return;
        }
        let login = self.tabs[idx].read(cx).login.clone();
        let now = std::time::Instant::now();
        let double = self.titlebar.last_tab_click.as_ref().is_some_and(|(t, l)| {
            *l == login && now.duration_since(*t) < std::time::Duration::from_millis(400)
        });
        self.titlebar.last_tab_click = if double {
            None
        } else {
            Some((now, login.clone()))
        };
        if double {
            cx.open_url(&format!("https://www.twitch.tv/{login}"));
            return;
        }
        self.select_tab(idx, cx);
        self.focus_message_input(window, cx);
        self.changed(cx);
    }
}

#[cfg(test)]
mod tests {
    use super::{position_in_group, regrouped};

    const ON: (bool, bool) = (true, false);
    const OFF: (bool, bool) = (false, false);
    const WENT_ON: (bool, bool) = (true, true);
    const WENT_OFF: (bool, bool) = (false, true);

    #[test]
    fn a_changed_tab_goes_to_the_end_of_the_online_ones() {
        assert_eq!(regrouped(&[ON, ON, OFF, WENT_ON]), [0, 1, 3, 2]);
        assert_eq!(regrouped(&[WENT_OFF, ON, ON, OFF]), [1, 2, 0, 3]);
        // Without other online tabs, that is the start.
        assert_eq!(regrouped(&[OFF, OFF, WENT_ON]), [2, 0, 1]);
        assert_eq!(regrouped(&[WENT_OFF, OFF]), [0, 1]);
    }

    #[test]
    fn tabs_that_changed_together_keep_their_order() {
        // The first check after the start.
        assert_eq!(regrouped(&[OFF, WENT_ON, OFF, WENT_ON]), [1, 3, 0, 2]);
        assert_eq!(regrouped(&[WENT_OFF, ON, OFF, WENT_ON]), [1, 3, 0, 2]);
    }

    #[test]
    fn a_dragged_tab_stays_in_its_group() {
        let live = [true, true, false, false];
        // Within the group, it goes where it is dropped.
        assert_eq!(position_in_group(&live, 0, 1), 1);
        assert_eq!(position_in_group(&live, 3, 2), 2);
        // Past its end, it stops there.
        assert_eq!(position_in_group(&live, 0, 3), 1);
        assert_eq!(position_in_group(&live, 3, 0), 2);
        // With a single group, it goes anywhere.
        assert_eq!(position_in_group(&[true, true], 0, 1), 1);
        assert_eq!(position_in_group(&[false, false], 1, 0), 0);
    }

    #[test]
    fn online_tabs_come_first_whatever_the_order_was() {
        assert_eq!(regrouped(&[OFF, ON, OFF, ON]), [1, 3, 0, 2]);
        // A channel opened while an online one is behind an offline one.
        assert_eq!(regrouped(&[ON, OFF, ON, WENT_ON]), [0, 2, 3, 1]);
        assert!(regrouped(&[]).is_empty());
    }
}
