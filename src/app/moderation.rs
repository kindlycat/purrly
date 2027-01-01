//! The moderation popup and the actions behind it.

use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui_kit::component::h_flex;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::*;

use super::commands::Outcome;
use super::{App, OnCloseFn};
use crate::chat;
use crate::command::TIMEOUTS;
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

/// A message to moderate, and what can be done with it.
#[derive(Clone)]
pub(super) struct ModTarget {
    pub(super) login: String,
    pub(super) display_name: String,
    pub(super) id: String,
    pub(super) user_id: String,
    text: String,
    /// The message was sent by the signed-in user.
    own: bool,
    can_pin: bool,
    can_delete: bool,
    can_ban: bool,
}

impl ModTarget {
    pub(super) fn new(line: &chat::Line) -> Self {
        // A held message is not in the chat: it can only be decided about.
        let there = line.automod.is_none();
        Self {
            login: line.login.clone(),
            display_name: chat::NameStyle::current().full(&line.display_name, &line.login),
            id: line.id.clone(),
            user_id: line.user_id.clone(),
            text: line.text.clone(),
            own: line.own,
            can_pin: there && line.can_pin(),
            can_delete: there && line.can_delete(),
            can_ban: there && line.can_ban(),
        }
    }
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
    /// The message, to show what is being moderated.
    text: String,
    /// Position within the chat area.
    position: Point<Pixels>,
    can_pin: bool,
    can_delete: bool,
    /// Whether the sender can be timed out, banned and unbanned.
    can_ban: bool,
    /// The typed timeout is no duration.
    bad_timeout: bool,
}

/// A moderation action picked in the popup.
#[derive(Clone, Copy)]
enum ModAction {
    Pin,
    DeleteMessage,
    /// Timeout in seconds.
    Timeout(u64),
    Ban,
    /// Ends a ban or a timeout.
    Unban,
}

pub(super) type ModClickFn = OnModTargetFn;

type ModActionFn = OnModActionFn;

impl App {
    /// Opens the moderation popup at `position` (window coordinates) for the
    /// clicked message, if there is anything the signed-in user can do with it.
    pub(super) fn open_mod_popup(
        &mut self,
        target: ModTarget,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let moderates = self
            .tabs
            .get(self.active)
            .is_some_and(|tab| tab.read(cx).can_moderate());
        // Any signed-in user can delete their own message; everything else
        // needs moderation rights.
        let can_pin = moderates && target.can_pin;
        let can_delete = (moderates || target.own) && target.can_delete;
        let can_ban = moderates && target.can_ban;
        if !can_pin && !can_delete && !can_ban {
            return;
        }
        self.popups.moderation = Some(ModPopup {
            login: target.login,
            display_name: target.display_name,
            msg_id: target.id,
            user_id: target.user_id,
            text: target.text,
            position,
            can_pin,
            can_delete,
            can_ban,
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
        let secs = crate::command::parse_timeout(&raw);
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
        if matches!(action, ModAction::Pin) {
            self.pin_message(&tab, popup.msg_id, cx);
            self.changed(cx);
            return;
        }
        let Some(helix) = self.helix_or_notice("moderate", &tab, cx) else {
            self.changed(cx);
            return;
        };
        let failure = match action {
            ModAction::DeleteMessage => "Failed to delete message".to_string(),
            _ => {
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
                    return Ok(Outcome::Done);
                }
                // The bans API needs the target's user id, which is looked up
                // when the message came without one.
                let user_id = match popup.user_id {
                    id if id.is_empty() => user_id_of(helix, &popup.login).await?,
                    id => id,
                };
                match action {
                    ModAction::Unban => {
                        helix.unban_chat_user(channel, me, &user_id).await?;
                    }
                    ModAction::Timeout(secs) => {
                        helix
                            .ban_chat_user(channel, me, &user_id, Some(secs), None)
                            .await?;
                    }
                    _ => {
                        helix
                            .ban_chat_user(channel, me, &user_id, None, None)
                            .await?;
                    }
                }
                Ok(Outcome::Done)
            },
        );
    }
}

/// The moderation popup: buttons to pin or delete the message, time the sender
/// out, ban them, or lift that.
fn render_mod_popup(
    popup: ModPopup,
    on_action: &ModActionFn,
    on_close: &OnCloseFn,
    focus: &FocusHandle,
    timeout_input: Option<&Entity<InputState>>,
    colors: &gpui_kit::component::theme::ThemeColor,
    cx: &gpui_kit::App,
) -> AnyElement {
    // A row of a card: an icon and what it does.
    let row = |id: &'static str,
               icon: IconName,
               label: &'static str,
               color: Hsla,
               action: ModAction|
     -> AnyElement {
        let on_action = on_action.clone();
        let hover = style::popup_row_hover(colors);
        h_flex()
            .id(id)
            .w_full()
            .h(px(30.0))
            .px(px(8.0))
            .gap(px(9.0))
            .items_center()
            .rounded(px(7.0))
            .cursor_pointer()
            .text_sm()
            .text_color(color)
            .hover(move |s| s.bg(hover))
            .child(Icon::new(icon).small())
            .child(label)
            .on_click(move |_: &ClickEvent, window, cx| on_action(action, window, cx))
            .into_any_element()
    };
    let card = |rows: Vec<AnyElement>| {
        style::popup_card(colors)
            .p(px(3.0))
            .gap(px(2.0))
            .children(style::separated(rows, colors))
    };

    let mut message = Vec::new();
    if popup.can_pin {
        message.push(row(
            "mod-pin",
            IconName::Pin,
            "Pin message",
            colors.foreground,
            ModAction::Pin,
        ));
    }
    if popup.can_delete {
        message.push(row(
            "mod-delete",
            IconName::Trash,
            "Delete message",
            colors.foreground,
            ModAction::DeleteMessage,
        ));
    }

    let timeout = popup.can_ban.then(|| {
        let chip = |(label, secs): (&'static str, u64)| {
            let on_action = on_action.clone();
            Button::new(ElementId::Name(format!("mod-timeout-{label}").into()))
                .custom(
                    ButtonCustomVariant::new(cx)
                        .foreground(colors.foreground)
                        .hover(colors.secondary_hover)
                        .hover_foreground(colors.foreground)
                        .active(colors.secondary_active),
                )
                // The variant's own colour would be drawn almost transparent.
                .bg(colors.background)
                .xsmall()
                .h(px(24.0))
                .rounded(PILL)
                .label(label)
                // All as wide, whatever their text.
                .flex_1()
                .min_w_0()
                .on_click(move |_: &ClickEvent, window, cx| {
                    on_action(ModAction::Timeout(secs), window, cx)
                })
        };
        // In two rows of the same length.
        let (first, second) = TIMEOUTS.split_at(TIMEOUTS.len() / 2);
        let chips = [first, second].map(|times| {
            h_flex()
                .w_full()
                .gap(px(5.0))
                .children(times.iter().copied().map(&chip))
        });
        style::popup_card(colors)
            .p(px(8.0))
            .gap(px(5.0))
            .child(
                h_flex()
                    .w_full()
                    .gap(px(9.0))
                    .pl(px(3.0))
                    .pb(px(2.0))
                    .items_center()
                    .text_sm()
                    .child(Icon::new(IconName::Clock).small())
                    .child("Timeout")
                    // The custom timeout field: Enter applies the typed duration.
                    .when_some(timeout_input, |el, input| {
                        el.child(div().flex_1().min_w_0().child(Input::new(input).xsmall()))
                    }),
            )
            .when(popup.bad_timeout, |el| {
                el.child(
                    div()
                        .px(px(3.0))
                        .text_xs()
                        .text_color(colors.danger)
                        .child("Type seconds, or like 10m or 1h30m. Two weeks at most."),
                )
            })
            .children(chips)
    });
    let ban = popup.can_ban.then(|| {
        card(vec![
            row(
                "mod-ban",
                IconName::Ban,
                "Permanently ban",
                colors.danger,
                ModAction::Ban,
            ),
            // Always there: Twitch does not tell moderators who is banned.
            row(
                "mod-unban",
                IconName::Undo2,
                "Remove timeout or ban",
                colors.foreground,
                ModAction::Unban,
            ),
        ])
    });
    let on_close_esc = on_close.clone();
    style::popup(colors)
        .id("mod-popup")
        .track_focus(focus)
        .on_key_down(move |event: &KeyDownEvent, window, cx| {
            if event.keystroke.key == "escape" {
                on_close_esc(window, cx);
                cx.stop_propagation();
            }
        })
        .w(px(280.0))
        // Who wrote what, as in the mobile apps.
        .child(style::popup_heading(popup.display_name, None))
        .children((!popup.text.is_empty()).then(|| {
            div()
                .px(px(14.0))
                .pb(px(10.0))
                .text_sm()
                .text_color(colors.muted_foreground)
                .line_clamp(5)
                .text_ellipsis()
                .child(popup.text)
        }))
        .children((!message.is_empty()).then(|| card(message)))
        .children(timeout)
        .children(ban)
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
        cx,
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
