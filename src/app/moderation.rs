//! The moderation popup and the actions behind it.

use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::h_flex;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::*;

use super::commands::Outcome;
use super::{App, OnCloseFn};
use crate::ui::style::{self, PILL};

/// The Twitch user called `login`.
pub(super) async fn user_named(
    helix: &crate::twitch::Helix,
    login: &str,
) -> anyhow::Result<crate::twitch::User> {
    let user = helix.user_by_login(login).await?;
    user.ok_or_else(|| anyhow::anyhow!("user {login} not found"))
}

/// The Twitch user id of `login`.
pub(super) async fn user_id_of(
    helix: &crate::twitch::Helix,
    login: &str,
) -> anyhow::Result<String> {
    Ok(user_named(helix, login).await?.id)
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
    /// Sender's login, to look up a missing user id.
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
    /// The typed timeout is no duration.
    bad_timeout: bool,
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
            bad_timeout: false,
        });
        // The custom-timeout field: Enter applies the typed duration.
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Custom"));
        cx.subscribe_in(
            &input,
            window,
            |this, _, ev: &InputEvent, window, cx| match ev {
                InputEvent::PressEnter { .. } => this.mod_custom_timeout(window, cx),
                InputEvent::Change => this.set_bad_timeout(false, cx),
                _ => {}
            },
        )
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
        if raw.trim().is_empty() {
            return;
        }
        let secs = crate::command::parse_duration(raw.trim()).filter(|secs| *secs > 0);
        let Some(secs) = secs else {
            self.set_bad_timeout(true, cx);
            return;
        };
        self.mod_action(ModAction::Timeout(secs), cx);
        self.focus_message_input(window, cx);
    }

    /// Shows or hides the note that the typed timeout is no duration.
    fn set_bad_timeout(&mut self, bad: bool, cx: &mut Context<Self>) {
        if let Some(popup) = &mut self.popups.moderation
            && popup.bad_timeout != bad
        {
            popup.bad_timeout = bad;
            self.changed(cx);
        }
    }

    pub(super) fn close_mod_popup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.popups.moderation = None;
        self.popups.timeout_input = None;
        self.focus_message_input(window, cx);
        self.changed(cx);
    }

    /// Runs a moderation action on the message of the open popup in the active
    /// tab.
    fn mod_action(&mut self, action: ModAction, cx: &mut Context<Self>) {
        let Some(popup) = self.popups.moderation.take() else {
            return;
        };
        self.popups.timeout_input = None;
        let Some(tab) = self.tabs.get(self.active).cloned() else {
            return;
        };
        let secs = match action {
            ModAction::DeleteMessage => None,
            ModAction::Timeout(secs) => Some(secs),
            ModAction::Ban => None,
        };
        // The bans API needs the target's user id, which is looked up when the
        // message came without one.
        if !matches!(action, ModAction::DeleteMessage) && popup.user_id.is_empty() {
            self.run_ban_command(&tab, popup.login, secs, None, None, cx);
            self.changed(cx);
            return;
        }
        let Some(helix) = self.helix_or_notice("moderate", &tab, cx) else {
            self.changed(cx);
            return;
        };
        let failure = match action {
            ModAction::DeleteMessage => "Failed to delete message".to_string(),
            ModAction::Timeout(_) | ModAction::Ban => {
                format!("Failed to moderate {}", popup.display_name)
            }
        };
        self.request(
            helix,
            &tab,
            failure,
            None,
            cx,
            async move |helix, channel, me| {
                if matches!(action, ModAction::DeleteMessage) {
                    helix
                        .delete_chat_message(channel, me, &popup.msg_id)
                        .await?;
                } else {
                    helix
                        .ban_chat_user(channel, me, &popup.user_id, secs, None)
                        .await?;
                }
                Ok(Outcome::Done)
            },
        );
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
            .when(popup.bad_timeout, |el| {
                el.child(
                    div()
                        .px(px(4.0))
                        .text_xs()
                        .text_color(colors.danger)
                        .child("Not a duration. Type seconds, or like 10m or 1h30m."),
                )
            })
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
