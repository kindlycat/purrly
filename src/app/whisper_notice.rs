//! The notices about received whispers. Each has the whispers of one user and a
//! field to answer them, and stays until the user closes it.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use gpui::prelude::FluentBuilder as _;
use gpui_kit::assets::IconName;
use gpui_kit::base::Placement;
use gpui_kit::base::input::{Enter, Escape};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::ElementExt as _;
use gpui_kit::component::Icon;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::input::{InputEvent, Textarea, TextareaMode, TextareaState};
use gpui_kit::component::list::ListState;
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::*;

use super::account::account_id;
use super::autocomplete::build_emote_list;
use super::commands::reason;
use super::composer_view::{completion_keys, joined_border, render_autocomplete_popup};
use super::contrast::readable_on;
use super::input_tokens::render_input_token;
use super::live_notice::render_avatar;
use super::message_row::fragment_items;
use super::{App, system_notice};
use crate::bounded::BoundedMap;
use crate::chat::{self, Fragment, build_fragments};
use crate::config;
use crate::images::avatar;
use crate::net::retry::retry;
use crate::twitch::EmoteRegistry;
use crate::twitch::eventsub::Whisper;
use crate::twitch::irc::ChatMessage;
use crate::ui::autocomplete::NickDelegate;
use crate::ui::chatline::{ChatLine, LineItem};
use crate::ui::emote_image::Animate;
use crate::ui::style::{self, notice_button};

/// How many messages a notice keeps.
const MAX_MESSAGES: usize = 50;

/// Where emotes are in a text: their ids, with the first and last character of
/// each place.
type EmotePlaces = Vec<(String, Vec<(usize, usize)>)>;

/// A message in a notice.
struct Message {
    /// The id of a received whisper, `None` for an answer of the user.
    id: Option<String>,
    text: String,
    /// The emotes in it that the user may not have.
    emotes: EmotePlaces,
    /// Whether Twitch told these. Otherwise they are guessed by name.
    told: bool,
    /// What it is shown as.
    fragments: Vec<Fragment>,
}

impl Message {
    fn new(id: Option<String>, text: String) -> Self {
        Self {
            id,
            text,
            emotes: Vec::new(),
            told: false,
            fragments: Vec::new(),
        }
    }

    /// Finds the emotes again, those that the user may not have with `ids`, by
    /// name, unless Twitch told them. The ones found before stay: the messages
    /// they were found in may be gone.
    fn find_emotes(&mut self, ids: &HashMap<String, String>, user_id: &str, all: &EmoteRegistry) {
        let guessed = match self.told {
            true => Vec::new(),
            false => places_of(&self.text, ids),
        };
        for (id, places) in guessed {
            if !self.emotes.iter().any(|(_, found)| *found == places) {
                self.emotes.push((id, places));
            }
        }
        let message = ChatMessage {
            user_id: user_id.to_string(),
            text: self.text.clone(),
            emotes: self.emotes.clone(),
            ..Default::default()
        };
        self.fragments = build_fragments(&message, all);
    }
}

/// Where the words of `text` that name an emote in `ids` are.
fn places_of(text: &str, ids: &HashMap<String, String>) -> EmotePlaces {
    let mut places: Vec<(&str, Vec<(usize, usize)>)> = Vec::new();
    let mut start = 0;
    for word in text.split(char::is_whitespace) {
        let length = word.chars().count();
        if ids.contains_key(word) {
            let place = (start, start + length - 1);
            match places.iter_mut().find(|(name, _)| *name == word) {
                Some((_, places)) => places.push(place),
                None => places.push((word, vec![place])),
            }
        }
        start += length + 1;
    }
    let with_id = |(name, places)| (ids[name].clone(), places);
    places.into_iter().map(with_id).collect()
}

/// The emotes that work in whispers: Twitch's and the third-party global ones,
/// and those of the account.
pub(super) struct WhisperEmotes {
    pub(super) registry: Arc<EmoteRegistry>,
    /// The emotes of the last whispers as chat told them, which may be before
    /// or after the whisper itself. By [`told_key`]: the ids differ.
    told: BoundedMap<String, EmotePlaces>,
    /// Loads them, from the first whisper on.
    task: Option<Task<()>>,
}

impl Default for WhisperEmotes {
    fn default() -> Self {
        Self {
            registry: Default::default(),
            told: BoundedMap::new(MAX_MESSAGES),
            task: None,
        }
    }
}

/// What a whisper is found by in [`WhisperEmotes::told`]. The same text of the
/// same user has the same emotes.
fn told_key(user_id: &str, text: &str) -> String {
    format!("{user_id} {}", text.trim_end())
}

/// The whispers of one user.
pub(super) struct WhisperNotice {
    user_id: String,
    login: String,
    name: String,
    /// The file with the avatar, once it is downloaded.
    avatar: Option<PathBuf>,
    /// The oldest is first.
    messages: Vec<Message>,
    /// The emotes of the user's own channel, as (name, id).
    own_emotes: Vec<(String, String)>,
    scroll: ScrollHandle,
    reply: Entity<TextareaState>,
    /// The emotes that complete the word being typed.
    emote_list: Entity<ListState<NickDelegate<TextareaMode>>>,
    /// Where the field is.
    reply_bounds: Rc<Cell<Bounds<Pixels>>>,
    /// The field for the answer is shown instead of the button opening it.
    replying: bool,
    /// The answer is on its way to Twitch.
    sending: bool,
    /// Why the answer could not be sent.
    error: Option<String>,
    _subscriptions: [Subscription; 2],
}

impl WhisperNotice {
    fn completing(&self, window: &Window, cx: &gpui_kit::App) -> bool {
        self.replying
            && self.reply.focus_handle(cx).is_focused(window)
            && self.emote_list.read(cx).delegate().visible_count(cx) > 0
    }
}

/// `text` on one line: a whisper has no line breaks.
fn on_one_line(text: &str) -> String {
    let lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    lines.collect::<Vec<_>>().join(" ")
}

/// Adds a message, unless it is there already: Twitch may send an event twice.
/// Returns whether it was added.
fn add_message(messages: &mut Vec<Message>, message: Message) -> bool {
    if message.id.is_some() && messages.iter().any(|m| m.id == message.id) {
        return false;
    }
    if messages.len() >= MAX_MESSAGES {
        messages.remove(0);
    }
    messages.push(message);
    true
}

impl App {
    /// Shows a received whisper, if the settings say so. A system notification
    /// only comes on top: it goes away by itself.
    pub(super) fn note_whisper(&mut self, whisper: Whisper, cx: &mut Context<Self>) {
        if !config::settings().notify_whispers || chat::is_blocked(&whisper.user_id, cx) {
            return;
        }
        if self.whisper_notice(&whisper.user_id).is_none() {
            let (app, window) = (cx.weak_entity(), self.window.handle);
            let notice = window.update(cx, |_, window, cx| new_notice(&whisper, app, window, cx));
            let Ok(notice) = notice else {
                return;
            };
            self.whisper_notices.insert(0, notice);
            self.load_whisper_avatar(&whisper, cx);
            self.load_whisper_emotes(cx);
            self.load_sender_emotes(&whisper, cx);
        }
        let Some(notice) = self.whisper_notice(&whisper.user_id) else {
            return;
        };
        let message = Message::new(Some(whisper.id.clone()), whisper.text.clone());
        if !add_message(&mut notice.messages, message) {
            return;
        }
        notice.scroll.scroll_to_bottom();
        crate::sound::play_for(config::SoundEvent::Whisper);
        self.show_whisper_emotes(cx);
        if !self.window.active {
            cx.spawn(async move |_, cx| {
                if system_notice::usable().await {
                    cx.update(|cx| system_notice::show_whisper(&whisper, cx));
                }
            })
            .detach();
        }
        self.changed(cx);
    }

    fn whisper_notice(&mut self, user_id: &str) -> Option<&mut WhisperNotice> {
        self.whisper_notices
            .iter_mut()
            .find(|n| n.user_id == user_id)
    }

    fn load_whisper_avatar(&mut self, whisper: &Whisper, cx: &mut Context<Self>) {
        let Some(helix) = self.helix_authed() else {
            return;
        };
        let download = avatar::fetch(helix, self.http.clone(), whisper.login.clone());
        let download = cx.background_executor().spawn(download);
        let user_id = whisper.user_id.clone();
        cx.spawn(async move |weak, cx| {
            let avatar = download.await;
            let _ = weak.update(cx, |this, cx| {
                if let Some(notice) = this.whisper_notice(&user_id) {
                    notice.avatar = avatar;
                    this.changed(cx);
                }
            });
        })
        .detach();
    }

    /// Loads the emotes that work in whispers, unless that was done before, and
    /// again whenever they are fetched anew.
    fn load_whisper_emotes(&mut self, cx: &mut Context<Self>) {
        if self.whisper_emotes.task.is_some() {
            return;
        }
        let refreshed = crate::emotes::on_cache_refreshed();
        let fetch = chat::fetch_global_sets(self.http.clone());
        let mut fetch = Some(cx.background_executor().spawn(fetch));
        self.whisper_emotes.task = Some(cx.spawn(async move |weak, cx| {
            loop {
                let registry = smol::unblock(chat::global_registry).await;
                let shown = weak.update(cx, |this, cx| {
                    this.whisper_emotes.registry = Arc::new(registry);
                    this.apply_account_emotes_to_whispers(cx);
                });
                if shown.is_err() {
                    break;
                }
                // What is on disk is shown until then.
                if let Some(fetch) = fetch.take() {
                    fetch.await;
                } else if !chat::global_sets_refreshed(&refreshed).await {
                    break;
                }
            }
        }));
    }

    pub(super) fn apply_account_emotes_to_whispers(&mut self, cx: &mut Context<Self>) {
        let registry = Arc::make_mut(&mut self.whisper_emotes.registry);
        registry.remove_twitch_emotes();
        if let Some(account) = self.auth.account_emotes.borrow().as_deref() {
            account.apply_to(registry);
        }
        self.show_whisper_emotes(cx);
    }

    /// Loads the emotes of the sender's own channel.
    fn load_sender_emotes(&mut self, whisper: &Whisper, cx: &mut Context<Self>) {
        let Some(helix) = self.helix_authed() else {
            return;
        };
        let user_id = whisper.user_id.clone();
        cx.spawn(async move |weak, cx| {
            let wanted = || {
                let shown = weak.update(cx, |this, _| this.whisper_notice(&user_id).is_some());
                shown.unwrap_or(false)
            };
            let emotes = retry(|| helix.channel_emotes(&user_id), wanted).await;
            let _ = weak.update(cx, |this, cx| {
                if let (Some(notice), Some(emotes)) = (this.whisper_notice(&user_id), emotes) {
                    let emotes = emotes.into_iter().map(|emote| (emote.name, emote.id));
                    notice.own_emotes = emotes.collect();
                    this.show_whisper_emotes(cx);
                }
            });
        })
        .detach();
    }

    /// Takes the emotes from chat's copy of a whisper, which comes several times.
    pub(super) fn note_whisper_emotes(&mut self, whisper: &ChatMessage, cx: &mut Context<Self>) {
        let key = told_key(&whisper.user_id, &whisper.text);
        if self.whisper_emotes.told.get(&key) != Some(&whisper.emotes) {
            let emotes = whisper.emotes.clone();
            self.whisper_emotes.told.insert(key, emotes);
            self.show_whisper_emotes(cx);
        }
    }

    /// Drops what belongs to the account that was signed in.
    pub(super) fn forget_whispers(&mut self) {
        self.whisper_notices.clear();
        self.whisper_emotes.told.retain(|_, _| false);
    }

    /// Finds the emotes in all whispers again, after there are new ones of
    /// either.
    ///
    /// EventSub sends only the text, and Twitch tells nobody the emotes of
    /// another user. Without chat's copy of the whisper, which takes an open tab
    /// and the scope `whispers:read`, a sub emote is only found if it is one of the sender's own channel or of an
    /// open one, or if somebody wrote it in an open one.
    pub(super) fn show_whisper_emotes(&mut self, cx: &mut Context<Self>) {
        if self.whisper_notices.is_empty() {
            return;
        }
        let registry = self.whisper_emotes.registry.clone();
        let received = self.whisper_notices.iter().flat_map(|n| &n.messages);
        let names: HashSet<&str> = received
            .filter(|message| message.id.is_some())
            .flat_map(|message| message.text.split_whitespace())
            // These need no id.
            .filter(|word| registry.twitch_scope_of(word).is_none())
            .collect();
        let mut in_tabs = HashMap::new();
        for tab in &self.tabs {
            in_tabs.extend(tab.read(cx).twitch_emote_ids(&names));
        }
        let own: Vec<HashMap<String, String>> = self
            .whisper_notices
            .iter()
            .map(|notice| {
                let own = notice.own_emotes.iter();
                own.filter(|(name, _)| names.contains(name.as_str()))
                    .cloned()
                    .collect()
            })
            .collect();
        let me = self.config.user_id.clone().unwrap_or_default();
        for (notice, own) in self.whisper_notices.iter_mut().zip(own) {
            let mut ids = in_tabs.clone();
            ids.extend(own);
            for message in &mut notice.messages {
                let key = told_key(&notice.user_id, &message.text);
                if message.id.is_some()
                    && let Some(emotes) = self.whisper_emotes.told.get(&key)
                {
                    message.emotes = emotes.clone();
                    message.told = true;
                }
                match message.id {
                    Some(_) => message.find_emotes(&ids, &notice.user_id, &registry),
                    None => message.find_emotes(&HashMap::new(), &me, &registry),
                }
            }
        }
        self.changed(cx);
    }

    /// Sends what was typed in the notice about `user_id`. It stays in the
    /// field until Twitch took it.
    fn answer_whisper(&mut self, user_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let helix = self.helix_authed();
        let saved_id = self.config.user_id.clone();
        let Some(notice) = self.whisper_notice(user_id) else {
            return;
        };
        let typed = notice.reply.read(cx).value();
        // A `:shortcode:` typed just before Enter is not an emoji yet.
        let tone = config::settings().emoji_tone;
        let text = on_one_line(&crate::emotes::emoji::replace_shortcodes(&typed, tone));
        if text.is_empty() || notice.sending {
            return;
        }
        let Some(helix) = helix else {
            notice.error = Some("Sign in to answer.".into());
            self.changed(cx);
            return;
        };
        notice.sending = true;
        notice.error = None;
        let reply = notice.reply.downgrade();
        let user_id = user_id.to_string();
        cx.spawn_in(window, async move |weak, cx| {
            let result = async {
                let me = account_id(&helix, saved_id).await?;
                helix.whisper(&me, &user_id, &text).await
            }
            .await;
            let _ = weak.update_in(cx, |this, window, cx| {
                this.sync_tokens();
                let Some(notice) = this.whisper_notice(&user_id) else {
                    return;
                };
                // Closed meanwhile, and opened again by another whisper.
                if notice.reply.downgrade() != reply {
                    return;
                }
                notice.sending = false;
                match result {
                    Ok(()) => {
                        add_message(&mut notice.messages, Message::new(None, text));
                        notice.scroll.scroll_to_bottom();
                        // Otherwise the user is typing the next one.
                        if notice.reply.read(cx).value() == typed {
                            notice
                                .reply
                                .update(cx, |reply, cx| reply.set_value("", window, cx));
                        }
                        this.show_whisper_emotes(cx);
                    }
                    Err(e) => notice.error = Some(format!("Not sent: {}", reason(&e))),
                }
                this.changed(cx);
            });
        })
        .detach();
        self.changed(cx);
    }

    fn open_whisper_reply(&mut self, user_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(notice) = self.whisper_notice(user_id) {
            notice.replying = true;
            notice.reply.update(cx, |reply, cx| reply.focus(window, cx));
            self.changed(cx);
        }
    }

    /// Hides the field for the answer. What was typed is there again when it is
    /// opened the next time.
    fn close_whisper_reply(&mut self, user_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(notice) = self.whisper_notice(user_id) else {
            return;
        };
        notice.replying = false;
        notice.error = None;
        if notice.reply.focus_handle(cx).is_focused(window) {
            self.focus_message_input(window, cx);
        }
        self.changed(cx);
    }

    fn close_whisper_notice(&mut self, user_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.whisper_notices.retain(|n| n.user_id != user_id);
        // Not away from another answer: the rest of it would go to the chat.
        let answering = self
            .whisper_notices
            .iter()
            .any(|n| n.reply.focus_handle(cx).is_focused(window));
        if !answering {
            self.focus_message_input(window, cx);
        }
        self.changed(cx);
    }

    /// The notices, the last user to start whispering on top.
    pub(super) fn render_whisper_notices(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if self.whisper_notices.is_empty() {
            return None;
        }
        let colors = cx.theme().colors;
        let rows = self
            .whisper_notices
            .iter()
            .map(|notice| render_notice(notice, window, cx))
            .collect();
        Some(
            style::notice(&colors)
                .id("whisper-notices")
                .min_h_0()
                .overflow_y_scroll()
                .children(style::separated(rows, &colors))
                .into_any_element(),
        )
    }

    /// The emotes that complete what is typed in an answer.
    pub(super) fn render_whisper_autocomplete(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let mut notices = self.whisper_notices.iter();
        let notice = notices.find(|notice| notice.completing(window, cx))?;
        let (list, bounds) = (notice.emote_list.clone(), notice.reply_bounds.clone());
        Some(render_autocomplete_popup(
            list,
            bounds,
            completion_side(),
            cx,
        ))
    }
}

/// The side of the field its emote list is on: below, to leave the whispers in
/// view, but there is no room for it when the notices are at the bottom.
fn completion_side() -> Placement {
    if config::settings().notifications_at_bottom() {
        Placement::Top
    } else {
        Placement::Bottom
    }
}

fn new_notice(
    whisper: &Whisper,
    app: WeakEntity<App>,
    window: &mut Window,
    cx: &mut gpui_kit::App,
) -> WhisperNotice {
    let placeholder = format!("Whisper to {}…", whisper.name);
    let reply = cx.new(|cx| {
        TextareaState::new(window, cx)
            .placeholder(placeholder)
            .auto_grow(1, 5)
            .submit_on_enter(true)
    });
    let emote_list = build_emote_list(&reply, &app, window, cx);
    let list_changes = cx.observe(&emote_list, {
        let app = app.clone();
        move |_, cx| {
            let _ = app.update(cx, |this, cx| this.changed(cx));
        }
    });
    let user_id = whisper.user_id.clone();
    let list = emote_list.clone();
    let reply_events = window.subscribe(&reply, cx, move |reply, event, window, cx| {
        let _ = app.update(cx, |this, cx| match event {
            InputEvent::PressEnter { .. } => this.answer_whisper(&user_id, window, cx),
            _ => this.complete_typed(&reply, &list, event, window, cx),
        });
    });
    WhisperNotice {
        user_id: whisper.user_id.clone(),
        login: whisper.login.clone(),
        name: whisper.name.clone(),
        avatar: None,
        messages: Vec::new(),
        own_emotes: Vec::new(),
        scroll: ScrollHandle::new(),
        reply,
        emote_list,
        reply_bounds: Default::default(),
        replying: false,
        sending: false,
        error: None,
        _subscriptions: [reply_events, list_changes],
    }
}

/// The avatar beside the name, the messages and the field for the answer.
fn render_notice(notice: &WhisperNotice, window: &Window, cx: &mut Context<App>) -> AnyElement {
    let colors = cx.theme().colors;
    let id = |part: &str| ElementId::Name(format!("whisper-{part}-{}", notice.user_id).into());
    let messages: Vec<_> = notice
        .messages
        .iter()
        .enumerate()
        .map(|(ix, message)| {
            let own = message.id.is_none();
            let color = match own {
                true => colors.muted_foreground,
                false => colors.foreground,
            };
            let mut items =
                fragment_items(&message.fragments, color, style::notice_bg(&colors), cx);
            if own {
                items.insert(0, LineItem::text("You: ", color, false));
            }
            let line = ChatLine::new(id(&format!("message-{ix}")), items);
            div().flex_none().text_sm().child(line)
        })
        .collect();
    let error = notice.error.clone().map(|error| {
        div()
            .mt(px(4.0))
            .text_xs()
            .text_color(readable_on(colors.danger, style::notice_bg(&colors)))
            .child(error)
    });
    let reply = if notice.replying {
        render_reply_field(notice, window, cx).into_any_element()
    } else {
        let user_id = notice.user_id.clone();
        let button = notice_button(id("reply"), "Reply", cx).on_click(
            cx.listener(move |this, _, window, cx| this.open_whisper_reply(&user_id, window, cx)),
        );
        h_flex().mt(px(8.0)).child(button).into_any_element()
    };
    let user_id = notice.user_id.clone();
    h_flex()
        .flex_none()
        .items_start()
        .gap(px(12.0))
        .p(px(12.0))
        .child(render_avatar(notice.avatar.as_deref(), &notice.login, cx))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(1.0))
                .child(
                    div()
                        .truncate()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(notice.name.clone()),
                )
                .child(
                    h_flex()
                        .gap(px(4.0))
                        .text_xs()
                        .text_color(colors.muted_foreground)
                        .child(Icon::new(IconName::MessageSquare).size(px(12.0)))
                        .child("Whisper"),
                )
                .child(
                    // The scrollbar is beside the scrolling element, as it would
                    // scroll away inside it. It is in the gap before the close
                    // button, not over the text.
                    div()
                        .relative()
                        .mt(px(4.0))
                        .mr(px(-12.0))
                        .child(
                            v_flex()
                                .id(id("messages"))
                                .max_h(px(160.0))
                                .pr(px(12.0))
                                .gap(px(4.0))
                                .overflow_y_scroll()
                                .track_scroll(&notice.scroll)
                                .children(messages),
                        )
                        .child(Scrollbar::vertical(&notice.scroll).id(id("scrollbar"))),
                )
                .child(reply)
                .children(error),
        )
        .child(
            style::notice_close_button(id("close"), cx)
                .tooltip("Close")
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.close_whisper_notice(&user_id, window, cx)
                })),
        )
        .into_any_element()
}

/// The field for the answer. It wraps long text, but takes no line breaks.
fn render_reply_field(
    notice: &WhisperNotice,
    window: &Window,
    cx: &mut Context<App>,
) -> impl IntoElement {
    let colors = cx.theme().colors;
    let user_id = notice.user_id.clone();
    let input = notice.reply.clone();
    let completing = notice.completing(window, cx);
    let list_above = completion_side() == Placement::Top;
    let bounds = notice.reply_bounds.clone();
    let weak = cx.weak_entity();
    let field = div()
        .capture_action(|enter: &Enter, _, cx| {
            if enter.shift {
                cx.stop_propagation();
            }
        })
        .capture_action(cx.listener(move |this, _: &Escape, window, cx| {
            this.close_whisper_reply(&user_id, window, cx);
            cx.stop_propagation();
        }))
        .child(
            Textarea::new(&notice.reply)
                .small()
                .bordered(false)
                .rounded(px(8.0))
                .when(completing, |el| match list_above {
                    true => el.rounded_t(px(0.0)),
                    false => el.rounded_b(px(0.0)),
                })
                .bg(colors.background)
                .token({
                    let (input, weak) = (input.clone(), weak.clone());
                    // Above the layer that moves the emotes of the chat.
                    let animate = Animate::View(cx.entity_id());
                    move |ctx, _, cx| render_input_token(ctx, &input, animate, &weak, cx)
                })
                .on_paste(move |item, window, cx| {
                    let Some(text) = item.text().filter(|text| !text.is_empty()) else {
                        return false;
                    };
                    let text = match text.contains(['\n', '\r']) {
                        true => on_one_line(&text),
                        false => text,
                    };
                    input.update(cx, |input, cx| input.replace(text, window, cx));
                    let _ = weak.update(cx, |this, cx| this.tokenize_emotes(&input, window, cx));
                    true
                }),
        )
        // While completing, the list has the rest of the border.
        .child(
            div()
                .absolute()
                .inset_0()
                .border_1()
                .map(|el| match (completing, list_above) {
                    (false, _) => el.rounded(px(8.0)),
                    (true, true) => el.rounded_b(px(8.0)).border_t_0(),
                    (true, false) => el.rounded_t(px(8.0)).border_b_0(),
                })
                .border_color(joined_border(&colors)),
        );
    // The keys of the list come first: Esc closes it, and then the field.
    completion_keys(div(), &notice.reply, &notice.emote_list, None)
        .relative()
        .mt(px(8.0))
        .on_prepaint(move |b, _, _| bounds.set(b))
        .child(field)
}

#[cfg(test)]
mod tests {
    use super::{MAX_MESSAGES, Message, add_message, on_one_line, places_of};
    use crate::chat::Fragment;

    #[test]
    fn emotes_are_found_by_character() {
        let ids = [("catHi", "1"), ("catBye", "2")];
        let ids = ids.map(|(name, id)| (name.to_string(), id.to_string()));
        let ids = ids.into_iter().collect();
        assert_eq!(
            places_of("é catHi  catBye catHi, catHi", &ids),
            [
                ("1".to_string(), vec![(2, 6), (23, 27)]),
                ("2".to_string(), vec![(9, 14)]),
            ]
        );
    }

    #[test]
    fn an_emote_stays_after_its_source_is_gone() {
        let mut message = Message::new(Some("1".into()), "hey catHi".into());
        let ids = [("catHi".to_string(), "7".to_string())];
        message.find_emotes(&ids.into_iter().collect(), "5", &Default::default());
        message.find_emotes(&Default::default(), "5", &Default::default());
        assert!(matches!(
            message.fragments.as_slice(),
            [Fragment::Text(text), Fragment::Emote { name, .. }]
                if text == "hey " && name == "catHi"
        ));
    }

    #[test]
    fn emotes_that_twitch_told_are_not_guessed() {
        let mut message = Message::new(Some("1".into()), "catHi catBye".into());
        message.emotes = vec![("7".into(), vec![(0, 4)])];
        message.told = true;
        let ids = [("catBye".to_string(), "8".to_string())];
        message.find_emotes(&ids.into_iter().collect(), "5", &Default::default());
        assert!(matches!(
            message.fragments.as_slice(),
            [Fragment::Emote { url, .. }, Fragment::Text(text)]
                if url.contains("/7/") && text == " catBye"
        ));
    }

    #[test]
    fn an_answer_has_no_line_breaks() {
        assert_eq!(on_one_line(" one \r\n\n two\n"), "one two");
        assert_eq!(on_one_line("\n \n"), "");
    }

    #[test]
    fn a_whisper_is_added_once_and_answers_always() {
        let mut messages = Vec::new();
        let mut add = |id: Option<&str>| {
            let (id, text) = (id.map(str::to_string), "hi".to_string());
            add_message(&mut messages, Message::new(id, text))
        };
        assert!(add(Some("1")));
        assert!(!add(Some("1")));
        assert!(add(None));
        assert!(add(None));
        for id in 0..MAX_MESSAGES {
            assert!(add(Some(&format!("later {id}"))));
        }
        assert_eq!(messages.len(), MAX_MESSAGES);
        assert_eq!(messages[0].id.as_deref(), Some("later 0"));
    }
}
