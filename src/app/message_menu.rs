//! The menu of a message, opened with a right click.

use gpui_kit::assets::IconName;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{DialogAction, DialogClose, DialogFooter};
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::*;

use super::App;
use super::chat_view::LineRow;
use super::live_events::AutoModAction;
use super::moderation::ModTarget;
use crate::chat::{self, ReplyTarget};

/// The open menu of a message.
pub(super) struct MessageMenu {
    menu: Entity<PopupMenu>,
    /// Where the click was, in window coordinates.
    position: Point<Pixels>,
    _dismissed: Subscription,
}

/// What can be done with a message, as in the mobile apps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Entry {
    Allow,
    Deny,
    Ban,
    Reply,
    Mention,
    ViewThread,
    Copy,
    CopyAndSend,
    Block,
    Unblock,
    Report,
    Moderate,
}

impl Entry {
    fn label(self) -> &'static str {
        match self {
            Self::Allow => "Allow",
            Self::Deny => "Deny",
            Self::Ban => "Ban",
            Self::Reply => "Reply",
            Self::Mention => "Mention",
            Self::ViewThread => "View thread",
            Self::Copy => "Copy",
            Self::CopyAndSend => "Copy & send",
            Self::Moderate => "Moderate",
            Self::Block => "Block",
            Self::Unblock => "Unblock",
            Self::Report => "Report",
        }
    }

    fn icon(self) -> IconName {
        match self {
            Self::Allow => IconName::Check,
            Self::Deny => IconName::Close,
            Self::Ban => IconName::Ban,
            Self::Reply => IconName::CornerUpLeft,
            Self::Mention => IconName::AtSign,
            Self::ViewThread => IconName::MessageCircleReply,
            Self::Copy => IconName::Copy,
            Self::CopyAndSend => IconName::Send,
            Self::Moderate => IconName::Shield,
            Self::Block => IconName::UserX,
            Self::Unblock => IconName::UserCheck,
            Self::Report => IconName::Flag,
        }
    }
}

/// The entries of the menu of `line`. `moderates` is whether the signed-in user
/// moderates the channel, `blocked` whether they blocked the sender.
fn entries(
    line: &chat::Line,
    signed_in: bool,
    moderates: bool,
    blocked: bool,
    in_thread: bool,
) -> Vec<Entry> {
    // A held message is not in the chat: it can only be decided about.
    if let Some(hold) = &line.automod {
        return if signed_in && hold.status == chat::AutoModStatus::Pending {
            vec![Entry::Allow, Entry::Deny, Entry::Ban]
        } else {
            Vec::new()
        };
    }
    let there = !line.id.is_empty() && !line.deleted;
    let known = !line.login.is_empty();
    let text = !line.text.is_empty();
    let another = signed_in && known && !line.own;
    [
        (Entry::Reply, signed_in && there),
        (Entry::Mention, signed_in && known),
        (Entry::ViewThread, !in_thread && line.reply.is_some()),
        (Entry::Copy, text),
        (Entry::CopyAndSend, signed_in && text && !line.system),
        (Entry::Block, another && !blocked),
        (Entry::Unblock, another && blocked),
        (Entry::Report, another),
        (
            Entry::Moderate,
            signed_in && moderates && (line.can_pin() || line.can_ban()),
        ),
    ]
    .into_iter()
    .filter_map(|(entry, shown)| shown.then_some(entry))
    .collect()
}

impl App {
    /// Opens the menu of `row` at `position` (window coordinates), if there is
    /// anything to do with it.
    pub(super) fn open_message_menu(
        &mut self,
        row: LineRow,
        in_thread: bool,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let moderates = self
            .tabs
            .get(self.active)
            .is_some_and(|tab| tab.read(cx).can_moderate());
        let signed_in = self.config.tokens.is_some();
        let blocked = chat::is_blocked(&row.user_id, cx);
        let entries = entries(&row, signed_in, moderates, blocked, in_thread);
        if entries.is_empty() {
            return;
        }
        let app = cx.weak_entity();
        // Gets the focus back when the menu closes.
        let focused = window.focused(cx);
        let menu = PopupMenu::build(window, cx, |mut menu, _, _| {
            if let Some(focused) = focused {
                menu = menu.action_context(focused);
            }
            for entry in entries {
                let app = app.clone();
                let row = row.clone();
                let mut item = PopupMenuItem::new(entry.label())
                    .icon(entry.icon())
                    .on_click(move |_: &ClickEvent, window, cx| {
                        if let Some(app) = app.upgrade() {
                            app.update(cx, |this, cx| {
                                this.pick_in_message_menu(
                                    entry, &row, in_thread, position, window, cx,
                                );
                            });
                        }
                    });
                if matches!(entry, Entry::Ban | Entry::Block) {
                    item = item.danger();
                }
                menu = menu.item(item);
            }
            menu
        });
        let dismissed = cx.subscribe_in(&menu, window, |this, _, _: &DismissEvent, _window, cx| {
            this.popups.message_menu = None;
            this.changed(cx);
        });
        window.focus(&menu.focus_handle(cx), cx);
        self.popups.message_menu = Some(MessageMenu {
            menu,
            position,
            _dismissed: dismissed,
        });
        self.changed(cx);
    }

    fn pick_in_message_menu(
        &mut self,
        entry: Entry,
        row: &LineRow,
        in_thread: bool,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // What leads back to the chat closes the thread.
        if in_thread && matches!(entry, Entry::Reply | Entry::Mention | Entry::CopyAndSend) {
            self.close_side_panels(cx);
        }
        let names = chat::NameStyle::current();
        let name = names.short(&row.display_name, &row.login);
        match entry {
            Entry::Allow | Entry::Deny | Entry::Ban => {
                let Some(hold) = &row.automod else {
                    return;
                };
                let action = match entry {
                    Entry::Allow => AutoModAction::Allow,
                    Entry::Deny => AutoModAction::Deny,
                    _ => AutoModAction::Ban,
                };
                self.automod_action(&hold.msg_id, action, cx);
            }
            Entry::Reply => {
                let target = ReplyTarget {
                    id: row.id.clone(),
                    display_name: name.to_string(),
                    body: row.text.clone(),
                };
                self.start_reply(target, window, cx);
            }
            Entry::Mention => self.insert_mention(name, window, cx),
            Entry::ViewThread => {
                if let Some(reply) = &row.reply {
                    self.open_thread(reply.thread_id.clone(), cx);
                }
            }
            Entry::Copy => {
                cx.write_to_clipboard(ClipboardItem::new_string(row.text.clone()));
            }
            Entry::CopyAndSend => self.copy_and_send(row.text.clone(), cx),
            Entry::Block => {
                // The dialog gives the focus back to what had it, and the menu
                // that has it now is gone by then.
                self.focus_message_input(window, cx);
                self.ask_to_block(row.login.clone(), name.to_string(), window, cx);
            }
            Entry::Unblock => {
                self.focus_message_input(window, cx);
                if let Some(tab) = self.tabs.get(self.active).cloned() {
                    self.change_blocked(row.login.clone(), false, &tab, cx);
                }
            }
            Entry::Report => {
                cx.open_url(&format!("https://www.twitch.tv/{}/report", row.login));
            }
            Entry::Moderate => {
                let target = ModTarget::new(row);
                self.open_mod_popup(target, position, window, cx);
                if self.popups.moderation.is_some() {
                    // Focus the popup so Esc closes it.
                    window.focus(&self.popups.moderation_focus, cx);
                }
            }
        }
    }

    /// Blocks the user `login`, shown as `name`, after a question.
    fn ask_to_block(
        &mut self,
        login: String,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.get(self.active).cloned() else {
            return;
        };
        let app = cx.weak_entity();
        window.open_alert_dialog(cx, move |dialog, _, _| {
            let (app, tab, login) = (app.clone(), tab.clone(), login.clone());
            dialog
                .width(px(320.))
                .centered()
                .title(format!("Block {name}?"))
                .description("Their messages are hidden, except in channels you moderate.")
                .footer(
                    DialogFooter::new()
                        .flex_col()
                        .child(
                            DialogAction::new()
                                .child(Button::new("block-user").danger().w_full().label("Block")),
                        )
                        .child(
                            DialogClose::new()
                                .trigger(|button| button.secondary().w_full().label("Cancel")),
                        ),
                )
                .on_ok(move |_, _, cx| {
                    if let Some(app) = app.upgrade() {
                        app.update(cx, |this, cx| {
                            this.change_blocked(login.clone(), true, &tab, cx);
                        });
                    }
                    true
                })
        });
    }

    pub(super) fn close_message_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.popups.message_menu = None;
        self.focus_message_input(window, cx);
        self.changed(cx);
    }
}

/// The open menu, where the click was.
pub(super) fn render_message_menu(menu: &MessageMenu) -> AnyElement {
    deferred(
        anchored()
            .position(menu.position)
            .snap_to_window_with_margin(px(8.0))
            .child(menu.menu.clone()),
    )
    .with_priority(gpui_kit::base::POPUP_PRIORITY)
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{Entry, entries};
    use crate::chat::{AutoModInfo, AutoModStatus, plain_line};

    #[test]
    fn offers_what_can_be_done_with_the_message() {
        use Entry::*;
        let mut line = plain_line("1", "User", "text");
        assert_eq!(entries(&line, false, false, false, false), [Copy]);
        assert_eq!(
            entries(&line, true, false, false, false),
            [Reply, Mention, Copy, CopyAndSend, Block, Report]
        );
        assert_eq!(
            entries(&line, true, false, true, false),
            [Reply, Mention, Copy, CopyAndSend, Unblock, Report]
        );
        assert_eq!(
            entries(&line, true, true, false, false),
            [Reply, Mention, Copy, CopyAndSend, Block, Report, Moderate]
        );
        line.deleted = true;
        assert_eq!(
            entries(&line, true, false, false, false),
            [Mention, Copy, CopyAndSend, Block, Report]
        );
    }

    #[test]
    fn a_held_message_can_only_be_decided_about() {
        let mut line = plain_line("1", "User", "text");
        let mut hold = AutoModInfo {
            msg_id: "1".into(),
            reason: String::new(),
            blocked: Vec::new(),
            status: AutoModStatus::Pending,
        };
        line.automod = Some(hold.clone());
        assert_eq!(
            entries(&line, true, true, false, false),
            [Entry::Allow, Entry::Deny, Entry::Ban]
        );
        hold.status = AutoModStatus::Denied;
        line.automod = Some(hold);
        assert!(entries(&line, true, true, false, false).is_empty());
    }
}
