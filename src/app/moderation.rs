//! The moderation popup and the actions behind it.

use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::h_flex;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::*;

use super::{App, OnCloseFn};
use crate::chat::ChatTab;
use crate::ui::style::{self, PILL};

/// The Twitch user id of `login`.
pub(super) async fn user_id_of(
    helix: &crate::twitch::Helix,
    login: &str,
) -> anyhow::Result<String> {
    let user = helix.user_by_login(login).await?;
    Ok(user
        .ok_or_else(|| anyhow::anyhow!("user {login} not found"))?
        .id)
}

type OnModActionFn = Rc<dyn Fn(ModAction, &mut Window, &mut gpui_kit::App)>;

type OnModTargetFn = Rc<dyn Fn(ModTarget, Point<Pixels>, &mut Window, &mut gpui_kit::App)>;

/// A message moderation target (clicking the sender's nickname).
#[derive(Clone)]
pub(super) struct ModTarget {
    pub(super) login: String,
    pub(super) display_name: String,
    pub(super) id: String,
    pub(super) user_id: String,
    /// The message was sent by the signed-in user.
    pub(super) own: bool,
}

/// The moderation popup opened by clicking the sender's nickname.
#[derive(Clone)]
pub(super) struct ModPopup {
    /// Sender's login (for the IRC command fallback).
    login: String,
    display_name: String,
    msg_id: String,
    /// Sender's Twitch user id (for the bans API).
    user_id: String,
    /// Position within the chat area.
    position: Point<Pixels>,
    /// Whether the signed-in user may moderate this channel: decides which
    /// actions the popup offers (own messages can always be deleted).
    can_moderate: bool,
    /// The message was sent by the signed-in user: only deletion is offered.
    own: bool,
}

/// A moderation action picked in the popup.
#[derive(Clone, Copy)]
enum ModAction {
    DeleteMessage,
    /// Timeout in seconds.
    Timeout(u64),
    Ban,
}

pub(super) type ModClickFn = OnModTargetFn;

type ModActionFn = OnModActionFn;

impl App {
    /// Runs a moderation request in the tab's channel. `request` gets the ids
    /// of the channel and of the signed-in user; an error is shown in the tab
    /// after `failure`.
    pub(super) fn moderate(
        &mut self,
        helix: crate::twitch::Helix,
        tab: &Entity<ChatTab>,
        failure: String,
        cx: &mut Context<Self>,
        request: impl AsyncFnOnce(&crate::twitch::Helix, &str, &str) -> anyhow::Result<()> + 'static,
    ) {
        let broadcaster_id = tab.read(cx).broadcaster_id.clone();
        let tab = tab.clone();
        cx.spawn(async move |weak, cx| {
            let result: anyhow::Result<()> = async {
                let broadcaster_id =
                    broadcaster_id.ok_or_else(|| anyhow::anyhow!("channel is not loaded yet"))?;
                let me = helix
                    .current_user()
                    .await?
                    .ok_or_else(|| anyhow::anyhow!("not signed in"))?;
                request(&helix, &broadcaster_id, &me.id).await
            }
            .await;
            cx.update(|cx| {
                if let Err(e) = result {
                    tab.update(cx, |tab, cx| tab.add_notice(format!("{failure}: {e}"), cx));
                }
                if let Some(app) = weak.upgrade() {
                    app.update(cx, |this, _| this.sync_tokens());
                }
            });
        })
        .detach();
        self.changed(cx);
    }

    /// Opens the moderation popup at `position` (window coordinates) for the
    /// clicked message. Only moderators and the broadcaster can moderate, so
    /// for anyone else nothing opens.
    pub(super) fn open_mod_popup(
        &mut self,
        target: ModTarget,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let can_moderate = self
            .tabs
            .get(self.active)
            .is_some_and(|tab| tab.read(cx).can_moderate());
        // Any signed-in user can delete their own message; everything else
        // needs moderation rights.
        if !can_moderate && !target.own {
            return;
        }
        self.popups.moderation = Some(ModPopup {
            login: target.login,
            display_name: target.display_name,
            msg_id: target.id,
            user_id: target.user_id,
            position,
            can_moderate,
            own: target.own,
        });
        // The custom-timeout field: Enter applies the typed duration.
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Custom"));
        cx.subscribe_in(&input, window, |this, _, ev: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { .. } = ev {
                this.mod_custom_timeout(window, cx);
            }
        })
        .detach();
        self.popups.timeout_input = Some(input);
        self.changed(cx);
    }

    /// Applies the custom timeout typed in the moderation popup's field
    /// (a number of seconds or a duration like `10m`).
    fn mod_custom_timeout(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(input) = self.popups.timeout_input.clone() else {
            return;
        };
        let raw = input.read(cx).value().to_string();
        let Some(secs) = crate::command::parse_duration(raw.trim()) else {
            return;
        };
        self.mod_action(ModAction::Timeout(secs), cx);
        self.focus_message_input(window, cx);
    }

    pub(super) fn close_mod_popup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.popups.moderation = None;
        self.popups.timeout_input = None;
        self.focus_message_input(window, cx);
        self.changed(cx);
    }

    /// Runs a moderation action on the message of the open popup by sending
    /// the matching Twitch chat command in the active tab.
    fn mod_action(&mut self, action: ModAction, cx: &mut Context<Self>) {
        let Some(popup) = self.popups.moderation.take() else {
            return;
        };
        self.popups.timeout_input = None;
        let Some(tab) = self.tabs.get(self.active).cloned() else {
            return;
        };
        // The bans API needs the target's user id; without one (e.g. a locally
        // echoed message) fall back to the IRC chat command.
        if matches!(action, ModAction::Timeout(_) | ModAction::Ban) && popup.user_id.is_empty() {
            let command = moderation_command(action, &popup);
            tab.update(cx, |tab, cx| tab.send(&command, cx));
            self.changed(cx);
            return;
        }
        // A message not yet confirmed by Twitch (local echo, no real id) or
        // no Helix token: use the IRC chat command instead.
        let local_id = popup.msg_id.starts_with("local-");
        let helix = self.helix_authed().filter(|_| !local_id);
        let Some(helix) = helix else {
            if !local_id {
                let command = moderation_command(action, &popup);
                tab.update(cx, |tab, cx| tab.send(&command, cx));
            }
            self.changed(cx);
            return;
        };
        let failure = match action {
            ModAction::DeleteMessage => "Failed to delete message".to_string(),
            ModAction::Timeout(_) | ModAction::Ban => {
                format!("Failed to moderate {}", popup.display_name)
            }
        };
        self.moderate(helix, &tab, failure, cx, async move |helix, channel, me| {
            let secs = match action {
                ModAction::DeleteMessage => {
                    return helix.delete_chat_message(channel, me, &popup.msg_id).await;
                }
                ModAction::Timeout(secs) => Some(secs),
                ModAction::Ban => None,
            };
            helix
                .ban_chat_user(channel, me, &popup.user_id, secs, None)
                .await
        });
    }
}

/// The Twitch chat command for a moderation action on a popup's message.
fn moderation_command(action: ModAction, popup: &ModPopup) -> String {
    match action {
        ModAction::DeleteMessage => format!("/delete {}", popup.msg_id),
        ModAction::Timeout(secs) => format!("/timeout {} {secs}", popup.login),
        ModAction::Ban => format!("/ban {}", popup.login),
    }
}

/// The moderation popup opened by Cmd+clicking a message: buttons to delete
/// the message, time the sender out, or ban them.
fn render_mod_popup(
    popup: ModPopup,
    on_action: &ModActionFn,
    on_close: &OnCloseFn,
    focus: &FocusHandle,
    timeout_input: Option<&Entity<InputState>>,
    colors: &gpui_kit::component::theme::ThemeColor,
) -> AnyElement {
    let button = |id: &'static str, label: &'static str, action: ModAction| -> AnyElement {
        let on_action = on_action.clone();
        Button::new(id)
            .ghost()
            .xsmall()
            .rounded(PILL)
            .label(label)
            .on_click(move |_: &ClickEvent, window, cx| on_action(action, window, cx))
            .into_any_element()
    };
    let timeouts = h_flex().gap_1().children(
        [
            ("1s", 1u64),
            ("10s", 10),
            ("1m", 60),
            ("10m", 600),
            ("30m", 1800),
            ("1h", 3600),
            ("2h", 7200),
        ]
        .into_iter()
        .map(|(label, secs)| {
            let on_action = on_action.clone();
            Button::new(ElementId::Name(format!("mod-timeout-{label}").into()))
                .ghost()
                .xsmall()
                .rounded(PILL)
                .label(label)
                .on_click(move |_: &ClickEvent, window, cx| {
                    on_action(ModAction::Timeout(secs), window, cx)
                })
                .into_any_element()
        }),
    );
    let on_close_esc = on_close.clone();
    let mut card = style::popup_card(colors)
        .p(px(8.0))
        .gap_1()
        .child(h_flex().child(button(
            "mod-delete",
            "Delete message",
            ModAction::DeleteMessage,
        )));
    if popup.can_moderate && !popup.own {
        card = card
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .pl(px(4.0))
                    .items_center()
                    .child(
                        div()
                            .text_xs()
                            .text_color(colors.muted_foreground)
                            .child("Timeout"),
                    )
                    // The custom timeout field: Enter applies the typed duration.
                    .when_some(timeout_input, |el, input| {
                        el.child(div().flex_1().min_w_0().child(Input::new(input).xsmall()))
                    }),
            )
            .child(timeouts)
            .child(div().mt_1().child({
                let on_action = on_action.clone();
                Button::new("mod-ban")
                    .danger()
                    .xsmall()
                    .px(px(11.0))
                    .rounded(PILL)
                    .label("Permanently ban")
                    .on_click(move |_: &ClickEvent, window, cx| {
                        on_action(ModAction::Ban, window, cx)
                    })
            }));
    }
    style::popup(colors)
        .id("mod-popup")
        .track_focus(focus)
        .on_key_down(move |event: &KeyDownEvent, window, cx| {
            if event.keystroke.key == "escape" {
                on_close_esc(window, cx);
                cx.stop_propagation();
            }
        })
        .w(px(252.0))
        .child(style::popup_heading(
            format!("Moderate {}", popup.display_name),
            None,
        ))
        .child(card)
        .into_any_element()
}

/// The moderation popup anchored at the click point, and its backdrop.
pub(super) fn render_mod_overlay(
    mod_popup: Option<ModPopup>,
    mod_popup_focus: &FocusHandle,
    mod_timeout_input: Option<&Entity<InputState>>,
    colors: gpui_kit::component::theme::ThemeColor,
    cx: &mut Context<App>,
) -> Option<AnyElement> {
    let popup = mod_popup?;
    let on_close: OnCloseFn = {
        let weak = cx.weak_entity();
        Rc::new(move |window, cx| {
            if let Some(app) = weak.upgrade() {
                app.update(cx, |this, cx| this.close_mod_popup(window, cx));
            }
        })
    };
    let on_action: ModActionFn = {
        let weak = cx.weak_entity();
        Rc::new(move |action, window, cx| {
            if let Some(app) = weak.upgrade() {
                app.update(cx, |this, cx| {
                    this.mod_action(action, cx);
                    this.focus_message_input(window, cx);
                });
            }
        })
    };
    let position = popup.position;
    let panel = render_mod_popup(
        popup,
        &on_action,
        &on_close,
        mod_popup_focus,
        mod_timeout_input,
        &colors,
    );
    let on_close_bg = on_close.clone();
    Some(
        div()
            .absolute()
            .inset_0()
            .id("mod-backdrop")
            .on_mouse_down(MouseButton::Left, move |_: &MouseDownEvent, window, cx| {
                on_close_bg(window, cx);
            })
            // Positioned at the click point in window coordinates and kept
            // inside the window (flips/snaps when clicked near an edge).
            .child(
                deferred(anchored().position(position).snap_to_window().child(panel))
                    .with_priority(gpui_kit::base::POPUP_PRIORITY),
            )
            .into_any_element(),
    )
}
