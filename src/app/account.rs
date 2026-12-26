//! Signing in and out, keeping the access token fresh, and the account's emotes.

use std::sync::Arc;

use gpui::prelude::FluentBuilder as _;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::*;

use super::App;
use super::blocked_users::BlockedLoad;
use super::follows::FollowsState;
use super::status_bar::AuthNotice;
use crate::config::Config;
use crate::net::retry::retry;
use crate::twitch::oauth::{self, PendingAuth};
use crate::ui::style;

/// Signing in, token refreshes and the account's emotes.
#[derive(Default)]
pub(super) struct AuthState {
    /// Sign-in progress or trouble, shown in the status bar.
    pub(super) notice: Option<AuthNotice>,
    /// The user closed the request to sign in again for new permissions. It is
    /// back after a restart.
    pub(super) reauth_dismissed: bool,
    pub(super) pending: Option<PendingAuth>,
    /// The signed-in account's Twitch emotes (global + every emote usable
    /// across all channels), loaded once per login and shared by every tab.
    /// `None` (inner option) when signed out or not loaded yet.
    pub(super) account_emotes: crate::chat::AccountEmotesHandle,
    /// Bumped on every account-emote reload / clear so in-flight fetches for
    /// a previous account (or before sign-out) are dropped.
    pub(super) account_emotes_gen: u64,
    /// Waits for an expired token's refresh before reconnecting the tabs;
    /// replaced (cancelled) by a later reconnect.
    pub(super) reconnect_task: Option<Task<()>>,
    /// Refreshes an expired token once the network is back; cancelled by a
    /// later reconnect.
    pub(super) refresh_task: Option<Task<()>>,
    /// Looks up the account's missing login; cancelled when the account
    /// changes.
    login_task: Option<Task<()>>,
    /// Waits for the browser and finishes the sign-in; dropping it cancels it.
    sign_in_task: Option<Task<()>>,
    /// Whether a token that chat rejected is being replaced.
    pub(super) replacing_tokens: bool,
    /// The block list being loaded; dropping it cancels that.
    pub(super) blocked_load: Option<BlockedLoad>,
}

/// The signed-in user's id: `saved` with the account, or else asked for.
pub(super) async fn account_id(
    helix: &crate::twitch::Helix,
    saved: Option<String>,
) -> anyhow::Result<String> {
    if let Some(id) = saved {
        return Ok(id);
    }
    let me = helix.current_user().await?;
    Ok(me.ok_or_else(|| anyhow::anyhow!("not signed in"))?.id)
}

impl App {
    /// Remembers whose tokens are used; `None` when that is not known (yet).
    fn set_account(&mut self, user: Option<crate::twitch::User>) {
        let (login, display_name, id) = match user {
            Some(user) => (Some(user.login), Some(user.display_name), Some(user.id)),
            None => (None, None, None),
        };
        self.config.login = login;
        self.config.display_name = display_name;
        self.config.user_id = id;
    }

    /// If we have a saved token but not all of the account it belongs to, looks
    /// the account up: the IRC session needs the login to authenticate
    /// (required to send messages).
    pub(super) fn fetch_missing_login(&mut self, cx: &mut Context<Self>) {
        let account = &self.config;
        let known =
            account.login.is_some() && account.display_name.is_some() && account.user_id.is_some();
        if !known && account.tokens.is_some() {
            let helix = self.helix_authed().unwrap();
            self.auth.login_task = Some(cx.spawn(async move |weak, cx| {
                let user = retry(|| helix.current_user(), || true).await.flatten();
                cx.update(|cx| {
                    if let Some(view) = weak.upgrade() {
                        view.update(cx, |this, cx| {
                            let Some(user) = user else { return };
                            let login_changed =
                                this.config.login.as_deref() != Some(user.login.as_str());
                            this.set_account(Some(user));
                            this.config.save();
                            if login_changed {
                                this.reconnect_tabs(cx);
                            }
                        });
                    }
                });
            }));
        }
    }

    /// Returns a Helix client authenticated with the saved tokens. A 401
    /// refreshes the token (from the saved tokens, persisting the new ones to
    /// the config file) and retries once, so actions taken after the access
    /// token's ~1 hour lifetime still work. `None` when signed out.
    pub(super) fn helix_authed(&mut self) -> Option<crate::twitch::Helix> {
        let tokens = self.sync_tokens()?;
        Some(
            crate::twitch::Helix::new(
                oauth::CLIENT_ID,
                tokens.access_token.clone(),
                self.http.clone(),
            )
            .with_refresher(oauth::refresher()),
        )
    }

    /// Fetches the signed-in account's Twitch emotes (global + every emote
    /// usable across all channels) into `self.auth.account_emotes` and applies
    /// them to every open tab. Nothing happens when signed out; an in-flight
    /// fetch is invalidated when the account changes (sign-out / re-login /
    /// another reload) by the generation counter.
    pub(super) fn reload_account_emotes(&mut self, cx: &mut Context<Self>) {
        self.auth.account_emotes_gen = self.auth.account_emotes_gen.wrapping_add(1);
        let generation = self.auth.account_emotes_gen;
        let Some(helix) = self.helix_authed() else {
            return;
        };
        let saved_id = self.config.user_id.clone();
        cx.spawn(async move |weak, cx| {
            let emotes = retry(
                || async {
                    let id = account_id(&helix, saved_id.clone()).await?;
                    crate::chat::AccountEmotes::load(&helix, &id).await
                },
                || {
                    cx.update(|cx| {
                        weak.upgrade()
                            .is_some_and(|app| app.read(cx).auth.account_emotes_gen == generation)
                    })
                },
            )
            .await;
            let Some(emotes) = emotes else {
                return;
            };
            cx.update(|cx| {
                if let Some(app) = weak.upgrade() {
                    app.update(cx, |this, cx| {
                        if this.auth.account_emotes_gen != generation
                            || this.config.tokens.is_none()
                        {
                            return;
                        }
                        *this.auth.account_emotes.borrow_mut() = Some(Arc::new(emotes));
                        this.apply_account_emotes_to_tabs(cx);
                        this.changed(cx);
                    });
                }
            });
        })
        .detach();
    }

    /// Drops the account's Twitch emotes (sign-out / auth failure) and
    /// re-applies the empty store to every tab, so emotes from the previous
    /// account stop rendering and completing.
    fn clear_account_emotes(&mut self, cx: &mut Context<Self>) {
        self.auth.account_emotes_gen = self.auth.account_emotes_gen.wrapping_add(1);
        if self.auth.account_emotes.borrow_mut().take().is_some() {
            self.apply_account_emotes_to_tabs(cx);
        }
    }

    /// Re-applies `self.auth.account_emotes` to every open tab's registry.
    fn apply_account_emotes_to_tabs(&mut self, cx: &mut Context<Self>) {
        let account = self.auth.account_emotes.borrow().clone();
        for tab in self.tabs.clone() {
            tab.update(cx, |tab, cx| {
                tab.apply_account_emotes(account.as_deref(), cx)
            });
        }
        self.apply_account_emotes_to_whispers(cx);
    }

    /// Whether the user has to sign in again to allow everything: tokens from
    /// before scopes were added lack them.
    pub(super) fn needs_reauth(&self) -> bool {
        let tokens = self.config.tokens.as_ref();
        tokens.is_some_and(|tokens| !tokens.allow(oauth::SCOPES))
    }

    /// The current tokens when they need a refresh before use.
    pub(super) fn expired_tokens(&mut self) -> Option<oauth::Tokens> {
        self.sync_tokens().filter(|t| t.expired())
    }

    /// Takes over tokens refreshed (and saved) on a background thread, unless
    /// the user signed out in the meantime.
    pub(super) fn adopt_tokens(&mut self, fresh: Option<&oauth::Tokens>) {
        if let (Some(current), Some(fresh)) = (&self.config.tokens, fresh)
            && current.access_token != fresh.access_token
            // Not when the user signed in anew during the refresh.
            && current.sign_in == fresh.sign_in
        {
            self.config.tokens = Some(fresh.clone());
            self.config.save();
            crate::images::preview::set_helix_auth(
                oauth::CLIENT_ID,
                Some(fresh.access_token.as_str()),
            );
        }
    }

    /// Keeps trying to refresh an expired token that could not be refreshed,
    /// e.g. for lack of a network, then reconnects the tabs with the new one.
    /// Gives up when Twitch refuses.
    pub(super) fn refresh_when_possible(&mut self, cx: &mut Context<Self>) {
        self.auth.refresh_task = Some(cx.spawn(async move |weak, cx| {
            let refresh = || smol::unblock(|| oauth::refresh_expired(oauth::CLIENT_ID));
            let Some(fresh) = retry(refresh, || true).await else {
                return;
            };
            cx.update(|cx| {
                if let Some(app) = weak.upgrade() {
                    app.update(cx, |this, cx| {
                        this.adopt_tokens(Some(&fresh));
                        if matches!(this.auth.notice, Some(AuthNotice::SessionExpired)) {
                            this.auth.notice = None;
                        }
                        this.reconnect_tabs(cx);
                    });
                }
            });
        }));
    }

    /// Chat can't use the access token `token`: it is expired, revoked, or its
    /// scopes changed, regardless of the saved expiry. Refreshes it, unless
    /// that already happened elsewhere (a Helix 401), and reconnects the tabs
    /// with the new one. If Twitch refuses, the session can't be recovered:
    /// the dead credentials are dropped and the user is asked to sign in again.
    /// After any other failure (e.g. a network error) they are kept: the tabs
    /// keep reconnecting, which leads back here.
    pub(super) fn replace_rejected_tokens(&mut self, token: &str, cx: &mut Context<Self>) {
        if self.auth.replacing_tokens {
            return;
        }
        let Some(rejected) = self.sync_tokens() else {
            return;
        };
        if rejected.access_token != token && !rejected.expired() {
            self.reconnect_tabs(cx);
            return;
        }
        self.auth.replacing_tokens = true;
        cx.spawn(async move |weak, cx| {
            let access_token = rejected.access_token.clone();
            let result = smol::unblock(move || {
                oauth::replace_rejected(oauth::CLIENT_ID, &rejected.access_token)
            })
            .await;
            cx.update(|cx| {
                let Some(app) = weak.upgrade() else {
                    return;
                };
                app.update(cx, |this, cx| {
                    this.auth.replacing_tokens = false;
                    let Some(current) = &this.config.tokens else {
                        return;
                    };
                    match result {
                        Ok(fresh) => {
                            this.adopt_tokens(Some(&fresh));
                            this.auth.notice = None;
                            this.reconnect_tabs(cx);
                        }
                        Err(oauth::TokenError::Rejected(_))
                            if current.access_token == access_token =>
                        {
                            this.config.tokens = None;
                            this.popups.archive = None;
                            this.config.save();
                            crate::images::preview::set_helix_auth(oauth::CLIENT_ID, None);
                            this.auth.notice = Some(AuthNotice::SessionExpired);
                            this.stop_eventsub(cx);
                            this.clear_account_emotes(cx);
                            this.clear_blocked_users(cx);
                            this.reconnect_tabs(cx);
                        }
                        Err(_) => {}
                    }
                });
            });
        })
        .detach();
    }

    /// Picks up tokens refreshed on a background thread (a Helix 401 retry)
    /// into the in-memory config, so later actions and the account menu see
    /// the new access token instead of the stale one. Only a strictly newer
    /// saved pair of the same sign-in wins, so an in-memory sign-out or
    /// account switch is not undone. Returns the current tokens, or `None` when
    /// signed out.
    pub(super) fn sync_tokens(&mut self) -> Option<crate::twitch::oauth::Tokens> {
        let sign_in = self.config.tokens.as_ref().map(|t| t.sign_in);
        let saved = crate::config::saved_tokens().filter(|t| Some(t.sign_in) == sign_in);
        let newer = Config::newer_tokens(self.config.tokens.as_ref(), saved.as_ref());
        if newer.as_ref().map(|t| t.expires_at) > self.config.tokens.as_ref().map(|t| t.expires_at)
        {
            crate::images::preview::set_helix_auth(
                oauth::CLIENT_ID,
                newer.as_ref().map(|t| t.access_token.as_str()),
            );
            self.config.tokens = newer;
        }
        self.config.tokens.clone()
    }

    /// Signs the user out: forgets the tokens/login and reconnects the open
    /// tabs without credentials (read-only).
    fn sign_out(&mut self, cx: &mut Context<Self>) {
        self.config.tokens = None;
        self.popups.archive = None;
        self.auth.login_task = None;
        crate::images::preview::set_helix_auth(oauth::CLIENT_ID, None);
        self.set_account(None);
        self.forget_messages(cx);
        self.config.save();
        self.cancel_sign_in();
        self.forget_follows();
        self.forget_whispers();
        self.stop_eventsub(cx);
        self.clear_account_emotes(cx);
        self.clear_blocked_users(cx);
        self.reconnect_tabs(cx);
        self.changed(cx);
    }

    /// Drops the followed channels: they are those of another account.
    fn forget_follows(&mut self) {
        self.follows = FollowsState {
            generation: self.follows.generation + 1,
            ..Default::default()
        };
        self.popups.follows_open = false;
    }

    pub(super) fn start_auth(&mut self, cx: &mut Context<Self>) {
        self.popups.account_open = false;
        let pending = PendingAuth::new(oauth::CLIENT_ID.to_string());
        let url = pending.authorize_url();
        let state = pending.state.clone();
        let verifier = pending.verifier.clone();
        let client_id = pending.client_id.clone();
        self.auth.pending = Some(pending);
        self.auth.notice = Some(AuthNotice::Waiting);
        cx.open_url(&url);

        let http = self.http.clone();
        // Dropping an earlier attempt stops it waiting for the browser.
        self.auth.sign_in_task = Some(cx.spawn(async move |weak, cx| {
            let result = async {
                let code = oauth::wait_for_code(&state).await?;
                let id = client_id.clone();
                let tokens =
                    smol::unblock(move || oauth::exchange_code(&id, &code, &verifier)).await?;
                // Fetch the account login so the IRC connection can
                // authenticate as this user and send messages.
                let helix = crate::twitch::Helix::new(client_id, tokens.access_token.clone(), http);
                let user = helix.current_user().await.ok().flatten();
                Ok::<_, String>((tokens, user))
            }
            .await;
            cx.update(|cx| {
                if let Some(view) = weak.upgrade() {
                    view.update(cx, |this, cx| {
                        this.auth.pending = None;
                        match result {
                            Ok((tokens, user)) => {
                                crate::images::preview::set_helix_auth(
                                    oauth::CLIENT_ID,
                                    Some(tokens.access_token.as_str()),
                                );
                                this.config.tokens = Some(tokens);
                                this.auth.login_task = None;
                                // Without an answer the account is not known:
                                // it may not be the previous one.
                                let previous = this.config.user_id.take();
                                this.set_account(user);
                                if previous.is_none() || this.config.user_id != previous {
                                    this.forget_messages(cx);
                                }
                                this.config.save();
                                this.auth.notice = None;
                                // Reconnect open tabs with the new credentials
                                // so sending works without reopening them.
                                // EventSub starts in parallel with IRC.
                                this.start_eventsub(cx);
                                // The signed-in account may differ from any
                                // previous one: drop the old account's emotes
                                // and load the new account's.
                                this.clear_account_emotes(cx);
                                this.clear_blocked_users(cx);
                                this.forget_follows();
                                this.forget_whispers();
                                this.reconnect_tabs(cx);
                                this.reload_account_emotes(cx);
                                this.load_blocked_users(cx);
                                this.fetch_missing_login(cx);
                            }
                            Err(e) => this.auth.notice = Some(AuthNotice::Failed(e)),
                        }
                        this.changed(cx);
                    });
                }
            });
        }));
        self.changed(cx);
    }

    /// Stops waiting for the browser.
    pub(super) fn cancel_sign_in(&mut self) {
        self.auth.sign_in_task = None;
        self.auth.pending = None;
        self.auth.notice = None;
    }

    /// The account popover (person icon in the tab bar): a sign-in button
    /// when signed out; the login and a log-out button when signed in.
    pub(super) fn render_account_menu(&mut self, cx: &mut Context<Self>) -> AnyElement {
        use gpui_kit::component::popover::Popover;
        let colors = cx.theme().colors;
        let logged_in = self.config.tokens.is_some();
        let login = self
            .config
            .display_name
            .clone()
            .or_else(|| self.config.login.clone())
            .unwrap_or_default();
        let needs_reauth = self.needs_reauth();

        let weak_open = cx.weak_entity();
        let weak_sign_in = cx.weak_entity();
        let weak_reauth = cx.weak_entity();
        let weak_sign_out = cx.weak_entity();
        let card = style::popup_card(&colors).p(px(10.0)).gap_2().text_sm();
        let card = if logged_in {
            card.child(if login.is_empty() {
                "Signed in".to_string()
            } else {
                format!("Signed in as {login}")
            })
            .when(needs_reauth, |el| {
                el.child(
                    div()
                        .text_xs()
                        .text_color(colors.muted_foreground)
                        .child("Sign in again to allow everything"),
                )
            })
            .child(
                h_flex()
                    .justify_end()
                    .gap_1()
                    .when(needs_reauth, |el| {
                        el.child(style::pill_button("reauth", "Re-authorize").on_click(
                            move |_, _, cx| {
                                if let Some(app) = weak_reauth.upgrade() {
                                    app.update(cx, |this, cx| {
                                        this.popups.account_open = false;
                                        this.start_auth(cx);
                                    });
                                }
                            },
                        ))
                    })
                    .child(
                        style::pill_button("sign-out", "Log out").on_click(move |_, _, cx| {
                            if let Some(app) = weak_sign_out.upgrade() {
                                app.update(cx, |this, cx| {
                                    this.popups.account_open = false;
                                    this.sign_out(cx);
                                });
                            }
                        }),
                    ),
            )
        } else {
            card.child(
                Button::new("sign-in")
                    .primary()
                    .small()
                    .rounded(style::PILL)
                    .label("Sign in")
                    .on_click(move |_, _, cx| {
                        if let Some(app) = weak_sign_in.upgrade() {
                            app.update(cx, |this, cx| {
                                this.popups.account_open = false;
                                this.start_auth(cx);
                            });
                        }
                    }),
            )
        };
        Popover::new("account-popover")
            .anchor(Anchor::TopRight)
            .open(self.popups.account_open)
            .on_open_change(move |open: &bool, _, cx| {
                if let Some(app) = weak_open.upgrade() {
                    app.update(cx, |this, cx| {
                        this.popups.account_open = *open;
                        this.changed(cx);
                    });
                }
            })
            .trigger(
                style::toolbar_button("account", gpui_kit::assets::IconName::User, cx)
                    .tooltip("Account"),
            )
            .p_0()
            .rounded(px(12.0))
            .bg(colors.background)
            .offset(style::POPOVER_OFFSET)
            .child(
                v_flex()
                    .w(px(240.0))
                    .child(style::popup_heading("Account", None))
                    .child(card),
            )
            .into_any_element()
    }
}
