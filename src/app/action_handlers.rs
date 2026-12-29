//! Handlers of the global shortcuts that act on the main window.

use gpui_kit::component::input::MoveDown;
use gpui_kit::*;

use super::App;
use super::presets::{CHAT_APP, PresetOp, run_preset_op};
use crate::actions::{
    OpenTabStream, ReplyMentions, ResyncEmotes, SelectTab, ToggleEmotePanel, ToggleMentions,
    ToggleSentMessages,
};

/// Focuses the message box in every window, once the current update (which
/// holds the window while an action is dispatched) has finished.
fn focus_message_input_in_all_windows(weak: WeakEntity<App>, cx: &mut gpui_kit::App) {
    cx.defer(move |cx| {
        for window in cx.windows() {
            let _ = window.update(cx, |_, window, cx| {
                if let Some(app) = weak.upgrade() {
                    app.update(cx, |this, cx| this.focus_message_input(window, cx));
                }
            });
        }
    });
}

/// Focuses the message box and selects the first row of its list, which was just
/// filled, once the current update (which holds the window) has finished.
fn show_opened_list(weak: WeakEntity<App>, cx: &mut gpui_kit::App) {
    cx.defer(move |cx| {
        for window in cx.windows() {
            let _ = window.update(cx, |_, window, cx| {
                if let Some(app) = weak.upgrade() {
                    app.update(cx, |this, cx| {
                        this.focus_message_input(window, cx);
                        // MoveDown only opens the popup (selecting the first
                        // row): a row left selected from a previous open must
                        // not be stepped past with the key that opened the list.
                        this.nick_list.update(cx, |list, cx| {
                            list.set_selected_index(None, window, cx);
                            cx.notify();
                        });
                    });
                    window.dispatch_action(Box::new(MoveDown), cx);
                }
            });
        }
    });
}

/// Registers the handlers as global action listeners, so they work whatever
/// holds focus.
pub(super) fn register_actions(cx: &mut Context<App>) {
    // Cmd+1..9 switches to the tab with that index. Registered as a
    // global action listener so it works whatever holds focus.
    let weak_tabs = cx.weak_entity();
    gpui_kit::App::on_action(cx, move |action: &SelectTab, cx: &mut gpui_kit::App| {
        let Some(idx) = action.index.checked_sub(1) else {
            return;
        };
        if let Some(app) = weak_tabs.upgrade() {
            app.update(cx, |this, cx| {
                if idx < this.tabs.len() {
                    this.select_tab(idx, cx);
                }
            });
            // Refocus the message box in every window (deferred: the
            // window is borrowed while the action is being dispatched).
            focus_message_input_in_all_windows(weak_tabs.clone(), cx);
        }
    });

    // Cmd+O: open the active tab's Twitch stream in the browser.
    let weak_stream = cx.weak_entity();
    gpui_kit::App::on_action(cx, move |_: &OpenTabStream, cx: &mut gpui_kit::App| {
        let Some(app) = weak_stream.upgrade() else {
            return;
        };
        let login = app.update(cx, |this, cx| {
            this.tabs
                .get(this.active)
                .map(|tab| tab.read(cx).login.clone())
        });
        if let Some(login) = login {
            cx.open_url(&format!("https://www.twitch.tv/{login}"));
        }
    });

    // Cmd+R: open the autocomplete listing recent messages mentioning the
    // signed-in user; Enter replies to the chosen one, Esc closes it.
    let weak_mentions = cx.weak_entity();
    gpui_kit::App::on_action(cx, move |_: &ReplyMentions, cx: &mut gpui_kit::App| {
        if let Some(app) = weak_mentions.upgrade() {
            let opened = app.update(cx, |this, cx| this.open_mentions_popup(cx));
            if opened {
                show_opened_list(weak_mentions.clone(), cx);
            }
        }
    });

    // Cmd+E: open or close the emote panel.
    let weak_emotes = cx.weak_entity();
    gpui_kit::App::on_action(cx, move |_: &ToggleEmotePanel, cx: &mut gpui_kit::App| {
        if let Some(app) = weak_emotes.upgrade() {
            app.update(cx, |this, cx| {
                this.defer_in_window(cx, App::toggle_emote_panel);
            });
        }
    });

    // Cmd+H: open or close the list of sent messages; Enter puts the chosen one
    // into the message box.
    let weak_sent = cx.weak_entity();
    gpui_kit::App::on_action(cx, move |_: &ToggleSentMessages, cx: &mut gpui_kit::App| {
        if let Some(app) = weak_sent.upgrade() {
            let opened = app.update(cx, |this, cx| this.toggle_sent_list(cx));
            if opened {
                show_opened_list(weak_sent.clone(), cx);
            }
        }
    });

    // Cmd+M: open or close the mentions archive panel; Esc closes it.
    let weak_archive = cx.weak_entity();
    gpui_kit::App::on_action(cx, move |_: &ToggleMentions, cx: &mut gpui_kit::App| {
        if let Some(app) = weak_archive.upgrade() {
            let opened = app.update(cx, |this, cx| {
                this.toggle_archive(cx);
                this.popups.archive.is_some()
            });
            if opened {
                // Focus the message box so Esc closes the panel and
                // typing still goes to chat.
                focus_message_input_in_all_windows(weak_archive.clone(), cx);
            }
        }
    });

    // F5: load the emotes and badges of every open tab again.
    let weak_resync = cx.weak_entity();
    gpui_kit::App::on_action(cx, move |_: &ResyncEmotes, cx: &mut gpui_kit::App| {
        if let Some(app) = weak_resync.upgrade() {
            app.update(cx, |this, cx| {
                crate::emotes::renew_all();
                crate::images::preview::forget_failed();
                this.reconnect_tabs(cx);
                // Applies the account's emotes to every tab once they are there.
                this.reload_account_emotes(cx);
            });
        }
    });

    // Toggle whether the window floats above all other windows.
    let weak_pin = cx.weak_entity();
    gpui_kit::App::on_action(
        cx,
        move |_: &crate::actions::TogglePin, cx: &mut gpui_kit::App| {
            // The window is borrowed while the action is being dispatched
            // (global action listeners run inside `window.dispatch_action`),
            // so update it once the dispatch has finished.
            let weak = weak_pin.clone();
            cx.defer(move |cx| {
                let Some(app) = weak.upgrade() else {
                    return;
                };
                let handle = app.read_with(cx, |this, _| this.window.handle);
                let _ = handle.update(cx, |_, window, cx| {
                    app.update(cx, |this, cx| this.toggle_always_on_top(window, cx));
                });
            });
        },
    );

    // Cmd+,: open the settings, or bring their window to the front.
    gpui_kit::App::on_action(
        cx,
        |_: &crate::actions::OpenSettings, cx: &mut gpui_kit::App| {
            cx.defer(crate::settings::open);
        },
    );

    // Switch to the next or previous settings preset.
    CHAT_APP.with(|app| *app.borrow_mut() = Some(cx.weak_entity()));
    gpui_kit::App::on_action(
        cx,
        |_: &crate::actions::NextPreset, cx: &mut gpui_kit::App| {
            run_preset_op(cx, PresetOp::Next);
        },
    );
    gpui_kit::App::on_action(
        cx,
        |_: &crate::actions::PreviousPreset, cx: &mut gpui_kit::App| {
            run_preset_op(cx, PresetOp::Previous);
        },
    );
}
