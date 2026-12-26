//! The message box's autocomplete list, and turning typed emote names and
//! emoji into tokens.

use std::rc::Rc;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::IndexPath;
use gpui_kit::component::input::{InputEvent, TextareaMode, TextareaState};
use gpui_kit::component::list::{ListDelegate as _, ListState};
use gpui_kit::*;

use super::App;
use super::chat_view::LineRow;
use super::contrast::name_on;
use super::message_row::line_items;
use crate::chat;
use crate::twitch::EmoteRegistry;
use crate::ui::autocomplete::{
    Candidates, CandidatesFn, EmotePreview, EmotePreviewFn, MentionItem, MentionPickedFn,
    MentionRowFn, NickDelegate, Nickname, NicknamesFn, SentPickedFn, text_before,
    word_before_trailing_space,
};
use crate::ui::emote_image::{Animate, EmoteImage};

/// The names of the emotes that can be written in `input`.
fn emote_names(input: &Entity<TextareaState>, weak_app: &WeakEntity<App>) -> CandidatesFn {
    let (input, weak_app) = (input.clone(), weak_app.clone());
    Rc::new(move |cx: &gpui_kit::App| {
        let Some(entity) = weak_app.upgrade() else {
            return Vec::new();
        };
        let this = entity.read(cx);
        let Some(registry) = this.emotes_in(&input, cx) else {
            return Vec::new();
        };
        let user_id = this.config.user_id.as_deref();
        registry.names_for(user_id).cloned().collect()
    })
}

/// The images of the emotes that can be written in `input`.
fn emote_previews(input: &Entity<TextareaState>, weak_app: &WeakEntity<App>) -> EmotePreviewFn {
    let (input, weak_app) = (input.clone(), weak_app.clone());
    // The popup is drawn with the App view. Notifying the list itself
    // would redraw the chat, which observes it.
    let animate = Animate::View(weak_app.entity_id());
    Rc::new(move |cx: &mut gpui_kit::App, name: &str| {
        // An emoji suggestion (`:name:`): its image from the selected
        // set, or none for the native style (the row shows the
        // glyph text instead).
        if let Some(emoji) = name
            .strip_prefix(':')
            .and_then(|n| n.strip_suffix(':'))
            .and_then(crate::emotes::emoji::shortcode)
        {
            let settings = crate::config::settings();
            let style = crate::emotes::emoji::Style::from_key(&settings.emoji_style);
            let image = crate::emotes::emoji::variant_image_url(emoji, settings.emoji_tone, style)
                .map(|url| {
                    EmoteImage::new(
                        crate::images::cache::image_source(&url, cx),
                        size(px(24.0), px(24.0)),
                        animate,
                    )
                });
            return EmotePreview {
                image,
                source: "Emoji",
            };
        }
        let known = weak_app.upgrade().and_then(|entity| {
            let this = entity.read(cx);
            let known = this.emotes_in(&input, cx)?.get(name)?;
            Some((known.url().into_owned(), known.dims(), known.source))
        });
        let Some((url, dims, source)) = known else {
            return EmotePreview::default();
        };
        let label = source.label();
        if url.is_empty() {
            return EmotePreview {
                image: None,
                source: label,
            };
        }
        let source = crate::images::cache::image_source(&url, cx);
        // Natural pixel height capped at 24px (keeping the aspect
        // ratio), like the input and chat renderers.
        let height_px = match dims {
            Some((_, h)) if h > 0 => (h as f32).min(24.0),
            _ => 24.0,
        };
        let height = px(height_px);
        let width = match dims {
            Some((w, h)) if w > 0 && h > 0 => px(height_px * w as f32 / h as f32),
            _ => height,
        };
        EmotePreview {
            image: Some(EmoteImage::new(source, size(width, height), animate)),
            source: label,
        }
    })
}

/// The autocomplete list for the answer to a whisper: only emotes, few at a
/// time.
pub(super) fn build_emote_list(
    input: &Entity<TextareaState>,
    weak_app: &WeakEntity<App>,
    window: &mut Window,
    cx: &mut gpui_kit::App,
) -> Entity<ListState<NickDelegate<TextareaMode>>> {
    let delegate = NickDelegate::new(
        input.clone(),
        Candidates {
            nicknames: Rc::new(|_| Vec::new()),
            emotes: emote_names(input, weak_app),
            commands: Rc::new(|_| Vec::new()),
            sent: Rc::new(|_| Vec::new()),
        },
        emote_previews(input, weak_app),
        Rc::new(|_, _| None),
        Rc::new(|_, _| div().into_any_element()),
        Rc::new(|_, _| {}),
        Rc::new(|_, _| {}),
    )
    .visible_rows(5);
    cx.new(|cx| ListState::new(delegate, window, cx))
}

impl App {
    /// The emotes that can be written in `input`: those of the active tab in the
    /// message box, and those that work everywhere in the answer to a whisper.
    pub(super) fn emotes_in<'a>(
        &'a self,
        input: &Entity<TextareaState>,
        cx: &'a gpui_kit::App,
    ) -> Option<&'a EmoteRegistry> {
        if *input != self.message_input {
            return Some(&self.whisper_emotes.registry);
        }
        let tab = self.tabs.get(self.active)?;
        Some(&tab.read(cx).registry)
    }

    /// The nickname, emote, command and mention autocomplete list of the message input.
    /// Nickname candidates are the users seen in the active tab's messages.
    pub(super) fn build_nick_list(
        message_input: &Entity<TextareaState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<ListState<NickDelegate<TextareaMode>>> {
        let weak_app = cx.weak_entity();
        let nicknames: NicknamesFn = {
            let weak_app = weak_app.clone();
            Rc::new(move |cx: &gpui_kit::App| {
                let Some(entity) = weak_app.upgrade() else {
                    return Vec::new();
                };
                let this = entity.read(cx);
                this.tabs
                    .get(this.active)
                    .map(|tab| {
                        let senders = &tab.read(cx).senders;
                        senders
                            .iter()
                            .map(|s| Nickname {
                                display_name: s.display_name.clone(),
                                login: s.login.clone(),
                            })
                            .collect()
                    })
                    .unwrap_or_default()
            })
        };
        // Only the commands that the user can use in the channel.
        let commands: CandidatesFn = {
            let weak_app = weak_app.clone();
            Rc::new(move |cx: &gpui_kit::App| {
                let role = |is: fn(&crate::chat::ChatTab) -> bool| {
                    weak_app.upgrade().is_some_and(|entity| {
                        let this = entity.read(cx);
                        this.tabs
                            .get(this.active)
                            .is_some_and(|tab| is(tab.read(cx)))
                    })
                };
                let can_moderate = role(crate::chat::ChatTab::can_moderate);
                let is_broadcaster = role(crate::chat::ChatTab::is_broadcaster);
                crate::command::COMMANDS
                    .iter()
                    .filter(|command| match command.access {
                        crate::command::Access::Everyone => true,
                        crate::command::Access::Moderator => can_moderate,
                        crate::command::Access::Broadcaster => is_broadcaster,
                    })
                    .map(|command| command.name.to_string())
                    .collect()
            })
        };
        let sent: CandidatesFn = {
            let weak_app = weak_app.clone();
            Rc::new(move |cx: &gpui_kit::App| {
                weak_app
                    .upgrade()
                    .map(|app| app.read(cx).sent_messages(cx))
                    .unwrap_or_default()
            })
        };
        let on_sent_picked: SentPickedFn = {
            let weak_app = weak_app.clone();
            Rc::new(move |cx: &mut gpui_kit::App, text: String| {
                if let Some(app) = weak_app.upgrade() {
                    app.update(cx, |this, cx| this.pick_sent_message(text, cx));
                }
            })
        };
        // Resolves a user's chat colour by login or display name. Readable on
        // the selected row, it is on the others too.
        let user_color: crate::ui::autocomplete::UserColorFn = {
            let weak_app = weak_app.clone();
            Rc::new(move |cx: &gpui_kit::App, name: &str| {
                let entity = weak_app.upgrade()?;
                let this = entity.read(cx);
                let tab = this.tabs.get(this.active)?.read(cx);
                let hex = tab.user_colors.get(&name.to_lowercase())?;
                let color = crate::chat::parse_color(hex)?;
                let colors = cx.theme().colors;
                Some(name_on(
                    color,
                    crate::ui::style::content_bg(&colors),
                    crate::ui::style::selected_row_bg(&colors),
                ))
            })
        };
        let on_mention_picked: MentionPickedFn = {
            let weak_app = weak_app.clone();
            Rc::new(move |cx: &mut gpui_kit::App, item: MentionItem| {
                if let Some(app) = weak_app.upgrade() {
                    app.update(cx, |this, cx| this.start_reply_to(item, cx));
                }
            })
        };
        // Renders a reply-to-mention row as the full styled message (badges,
        // name colour, mentions, links, emotes).
        let mention_row: MentionRowFn = {
            let weak_app = weak_app.clone();
            Rc::new(
                move |cx: &mut gpui_kit::App, item: &MentionItem| -> AnyElement {
                    let Some(entity) = weak_app.upgrade() else {
                        return div().into_any_element();
                    };
                    let found = {
                        let this = entity.read(cx);
                        this.tabs.get(this.active).and_then(|tab| {
                            let tab = tab.read(cx);
                            // Mentions are among the latest messages.
                            let line = tab.lines.iter().rev().find(|l| l.id == item.id)?;
                            Some((LineRow::from(line.clone()), tab.user_colors.clone()))
                        })
                    };
                    let base_bg = crate::ui::style::selected_row_bg(&cx.theme().colors);
                    let link_color = cx.theme().colors.link;
                    let (row, user_colors) = match found {
                        Some(found) => found,
                        None => {
                            // Fall back to a plain text row when the message is no
                            // longer in the loaded lines.
                            let line = chat::plain_line(&item.id, &item.display_name, &item.text);
                            let row = LineRow::from(Rc::new(line));
                            (row, Rc::new(std::collections::HashMap::new()))
                        }
                    };
                    let items = line_items(&row, base_bg, &user_colors, link_color, cx);
                    use crate::ui::chatline::ChatLine;
                    // Single line: the autocomplete list's rows all share one
                    // height, so long messages must not wrap.
                    ChatLine::single_line(
                        ElementId::Name(format!("mention-row-{}", item.id).into()),
                        items,
                    )
                    .into_any_element()
                },
            )
        };
        cx.new(|cx| {
            ListState::new(
                NickDelegate::new(
                    message_input.clone(),
                    Candidates {
                        nicknames,
                        emotes: emote_names(message_input, &weak_app),
                        commands,
                        sent,
                    },
                    emote_previews(message_input, &weak_app),
                    user_color,
                    mention_row,
                    on_mention_picked,
                    on_sent_picked,
                ),
                window,
                cx,
            )
        })
    }

    /// Follows the text of the message box.
    pub(super) fn on_message_event(
        &mut self,
        input: &Entity<TextareaState>,
        ev: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let InputEvent::Change = ev {
            self.clear_command_error(cx);
        }
        let list = self.nick_list.clone();
        self.complete_typed(input, &list, ev, window, cx);
    }

    /// Tells the tabs, which share the message box, that its text is now `raw`.
    /// Returns whether that is a sent message: the list would take the arrow
    /// keys that go through these.
    fn follow_sent_message(&self, raw: &str, cx: &mut Context<Self>) -> bool {
        for tab in &self.tabs {
            tab.update(cx, |tab, _| tab.sent_history.text_changed(raw));
        }
        self.tabs
            .get(self.active)
            .is_some_and(|tab| tab.read(cx).sent_history.is_shown(raw))
    }

    /// Follows the text of `input`: draws its emotes, and lists in `list` what
    /// completes it.
    ///
    /// The autocomplete popup is rendered by the app (not by the input's
    /// own list popup, which animates in): search the list as the
    /// message text changes and highlight the first match.
    ///
    /// The search runs in a task, not in the change listener: the
    /// delegate's candidate lookups read the app entity, and the app
    /// entity is still leased while its own listener runs.
    pub(super) fn complete_typed(
        &mut self,
        input: &Entity<TextareaState>,
        list: &Entity<ListState<NickDelegate<TextareaMode>>>,
        ev: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match ev {
            InputEvent::Change => {
                let raw = input.read(cx).value().to_string();
                self.tokenize_finished_word(input, &raw, window, cx);
                self.tokenize_typed_emoji(input, &raw, window, cx);
                // Once the input is done with the change.
                let changed = input.clone();
                cx.defer_in(window, move |this, _, cx| {
                    this.combine_effects(&changed, cx);
                });
                if *input == self.message_input && self.follow_sent_message(&raw, cx) {
                    return;
                }
                let value = raw.trim().to_string();
                let list = list.clone();
                cx.spawn_in(window, async move |_, cx| {
                    _ = cx.update(|window, cx| {
                        list.update(cx, |list, cx| {
                            list.set_query(&value, window, cx);
                            let has_items = list.delegate().len() > 0;
                            list.set_selected_index(has_items.then(IndexPath::default), window, cx);
                            cx.notify();
                        });
                    });
                })
                .detach();
            }
            InputEvent::Blur => {
                // Losing focus hides the popup (clearing the rows also
                // keeps them from coming back on refocus).
                let list = list.clone();
                cx.spawn_in(window, async move |_, cx| {
                    _ = cx.update(|window, cx| {
                        list.update(cx, |list, cx| {
                            list.delegate_mut().cancel(window, cx);
                            cx.notify();
                        });
                    });
                })
                .detach();
            }
            _ => {}
        }
    }

    /// A word before the cursor just finished with a space: if it names an
    /// emote, make it an emote token (drawn as the emote image).
    fn tokenize_finished_word(
        &mut self,
        input: &Entity<TextareaState>,
        raw: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let before = text_before(raw, input.read(cx).cursor());
        if let Some((range, word)) = word_before_trailing_space(before) {
            let user_id = self.config.user_id.as_deref();
            let is_emote = self
                .emotes_in(input, cx)
                .is_some_and(|registry| registry.get_for(word, user_id).is_some());
            // Skip when the word is already an emote token, or part of one with
            // effects.
            let already_token = input
                .read(cx)
                .tokens()
                .iter()
                .any(|span| span.range().start <= range.start && range.end <= span.range().end);
            if is_emote && !already_token {
                let input = input.clone();
                let name = word.to_string();
                // The input is mid-update while it emits Change:
                // replace the word once the event has returned.
                cx.spawn_in(window, async move |_, cx| {
                    _ = cx.update(|window, cx| {
                        input.update(cx, |input, cx| {
                            let token =
                                gpui_kit::component::input::InlineToken::new(name.clone(), name);
                            // Replacing moves the cursor to the end of
                            // the token (before the space); put it back.
                            let selection = input.selected_range();
                            if input
                                .replace_range_with_token(range, token, window, cx)
                                .is_ok()
                            {
                                input.set_selected_range(selection, cx);
                            }
                        });
                    });
                })
                .detach();
            }
        }
    }

    /// A typed `:shortcode:` or raw unicode emoji becomes an
    /// emoji token (rendered as the emoji image/glyph). Done
    /// after the change event returns, since the input is
    /// mid-update here.
    fn tokenize_typed_emoji(
        &mut self,
        input: &Entity<TextareaState>,
        raw: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let has_emoji = !crate::emotes::emoji::find_shortcodes(raw).is_empty()
            || !crate::emotes::emoji::find_raw(raw).is_empty();
        if has_emoji {
            let input = input.clone();
            let weak = cx.weak_entity();
            cx.spawn_in(window, async move |_, cx| {
                _ = cx.update(|window, cx| {
                    if let Some(app) = weak.upgrade() {
                        app.update(cx, |this, cx| {
                            this.tokenize_emotes(&input, window, cx);
                        });
                    }
                });
            })
            .detach();
        }
    }

    /// Text typed before the emoji catalogue loaded (e.g. `:point_right:`
    /// right at startup) is turned into emoji tokens once it arrives.
    pub(super) fn watch_emoji_catalogue(
        message_input: &Entity<TextareaState>,
        cx: &mut Context<Self>,
    ) {
        let weak = cx.weak_entity();
        let input = message_input.clone();
        let loaded = crate::emotes::emoji::on_catalogue_loaded();
        cx.spawn(async move |_, cx| {
            while let Ok(first) = loaded.recv().await {
                cx.update(|cx| {
                    let Some(app) = weak.upgrade() else { return };
                    let windows = app.update(cx, |this, cx| {
                        this.emote_picker.items_key = None;
                        if first {
                            for tab in &this.tabs {
                                tab.update(cx, |tab, cx| tab.emoji_loaded(cx));
                            }
                            this.show_whisper_emotes(cx);
                        }
                        cx.windows()
                    });
                    for window in windows {
                        let _ = window.update(cx, |_, window, cx| {
                            app.update(cx, |this, cx| {
                                if !input.read(cx).value().is_empty() {
                                    this.tokenize_emotes(&input, window, cx);
                                }
                            });
                        });
                    }
                });
            }
        })
        .detach();
    }
}
