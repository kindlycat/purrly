//! The users the signed-in account blocked, whose messages are hidden.

use gpui_kit::*;
use purrly_core::chat::blocked::with_changes;

use super::App;
use super::account::account_id;
use crate::chat::BlockedUsers;
use crate::net::retry::retry;
use crate::twitch::oauth::BLOCK_SCOPES;

/// The block list being loaded.
pub(super) struct BlockedLoad {
    /// The users blocked (`true`) and unblocked meanwhile, which the list may
    /// not know about.
    changes: Vec<(String, bool)>,
    _task: Task<()>,
}

impl App {
    /// Loads the users the signed-in account blocked and hides their messages,
    /// unless that is under way. Nothing happens when the sign-in lacks the
    /// permission to read them.
    pub(super) fn load_blocked_users(&mut self, cx: &mut Context<Self>) {
        if self.auth.blocked_load.is_some() {
            return;
        }
        let Some(tokens) = &self.config.tokens else {
            return;
        };
        if !tokens.allow(BLOCK_SCOPES) {
            return;
        }
        let sign_in = tokens.sign_in;
        let Some(helix) = self.helix_authed() else {
            return;
        };
        let saved_id = self.config.user_id.clone();
        let task = cx.spawn(async move |weak, cx| {
            let is_current =
                |this: &Self| this.config.tokens.as_ref().map(|t| t.sign_in) == Some(sign_in);
            let users = retry(
                || async {
                    let me = account_id(&helix, saved_id.clone()).await?;
                    helix.blocked_users(&me).await
                },
                || cx.update(|cx| weak.upgrade().is_some_and(|app| is_current(app.read(cx)))),
            )
            .await;
            let _ = weak.update(cx, |this, cx| {
                let load = this.auth.blocked_load.take();
                if let (Some(users), Some(load)) = (users, load)
                    && is_current(this)
                {
                    let users = users.into_iter().map(|user| user.user_id);
                    cx.default_global::<BlockedUsers>().0 = with_changes(users, load.changes);
                    this.hide_blocked_users(cx);
                }
            });
        });
        self.auth.blocked_load = Some(BlockedLoad {
            changes: Vec::new(),
            _task: task,
        });
    }

    /// Forgets them: the account signed out or was changed.
    pub(super) fn clear_blocked_users(&mut self, cx: &mut Context<Self>) {
        self.auth.blocked_load = None;
        cx.default_global::<BlockedUsers>().0.clear();
    }

    /// The user with this id was blocked, or no longer is. Messages hidden so
    /// far do not come back.
    pub(super) fn set_blocked(&mut self, id: String, blocked: bool, cx: &mut Context<Self>) {
        if let Some(load) = &mut self.auth.blocked_load {
            load.changes.push((id.clone(), blocked));
        }
        let users = &mut cx.default_global::<BlockedUsers>().0;
        if blocked {
            users.insert(id);
            self.hide_blocked_users(cx);
        } else {
            users.remove(&id);
        }
    }

    fn hide_blocked_users(&mut self, cx: &mut Context<Self>) {
        for tab in self.tabs.clone() {
            tab.update(cx, |tab, cx| tab.hide_blocked_users(cx));
        }
        self.changed(cx);
    }
}
