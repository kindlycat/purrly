//! Main window: channel bar, tabs, chat list, message input, auth panel.

mod account;
mod archive;
pub mod body;
mod chat_view;
mod compose;
mod composer_view;
mod contrast;
mod emote_picker;
mod follows;
mod input_tokens;
mod live_events;
mod message_row;
mod moderation;
mod pasta_popup;
pub mod presets;
mod status_bar;
mod tab_bar;
mod tabs;
mod thread;
mod update_notice;

use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::ElementExt as _;
use gpui_kit::component::IndexPath;
use gpui_kit::component::input::MoveDown;
use gpui_kit::component::input::{InputEvent, InputState, TextareaMode, TextareaState};
use gpui_kit::component::list::{ListDelegate as _, ListState};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::http_client::HttpClient;
use gpui_kit::*;

use crate::actions::{OpenTabStream, ReplyMentions, ResyncEmotes, SelectTab, ToggleMentions};
use crate::chat::{self, ChatTab};
use crate::config::{self, Config};
use crate::platform::window::{
    TITLEBAR_HEIGHT, WINDOW_CAPTION_INSET, WindowCaptionButtons, set_window_always_on_top,
};
use crate::twitch::oauth::{self, PendingAuth};
use crate::ui::autocomplete::{
    CandidatesFn, EmoteImageFn, MentionItem, MentionPickedFn, MentionRowFn, NickDelegate,
};
use archive::{ArchivePopup, ArchiveView, render_archive_overlay};
use body::{AppBody, EmoteOverlay};
use chat_view::{ChatHandlers, ChatRowStyles, ChatSnapshot, LineRow};
use composer_view::render_autocomplete_popup;
use contrast::readable_on;
use emote_picker::{EmoteItemsKey, render_emote_panel_overlay};
use follows::FollowsState;
use message_row::line_items;
use moderation::{ModPopup, render_mod_overlay};
use pasta_popup::{PastaPopup, PastaView, render_pasta_overlay};
use presets::{CHAT_APP, PresetOp, run_preset_op};
use status_bar::AuthNotice;
use thread::{THREAD_ROW_OFFSET, ThreadPopup, ThreadView, render_thread_overlay};

type OnCloseFn = Rc<dyn Fn(&mut Window, &mut gpui_kit::App)>;

type OnPickFn = Rc<dyn Fn(&str, &mut Window, &mut gpui_kit::App)>;

pub struct App {
    config: Config,
    http: Arc<dyn HttpClient>,
    pub(crate) tabs: Vec<Entity<ChatTab>>,
    active: usize,
    channel_input: Option<Entity<InputState>>,
    message_input: Entity<TextareaState>,
    nick_list: Entity<ListState<NickDelegate<TextareaMode>>>,
    /// Bounds of the message box in window coordinates, measured each frame;
    /// the autocomplete popup is positioned against them.
    input_bounds: Rc<std::cell::Cell<Bounds<Pixels>>>,
    /// Sign-in progress or trouble, shown in the status bar.
    auth_notice: Option<AuthNotice>,
    pending_auth: Option<PendingAuth>,
    /// Set on a title-bar press until the pointer moves: dragging the tab bar
    /// background moves the window.
    titlebar_should_move: bool,
    /// Left/right tab bar resize drag: (pointer x at press, width at press).
    side_tab_drag: Option<(f32, f32)>,
    /// Height of the title bar area in window pixels, measured each frame
    /// (34 for the compact/side bars; the wrapped tab strip grows taller).
    titlebar_height: Rc<std::cell::Cell<f32>>,
    /// Top-strip mode: the tab whose close button is showing on hover, and
    /// the horizontal spans of the TabBar tabs (window coordinates).
    hovered_tab: Option<usize>,
    tab_spans: Rc<std::cell::RefCell<Vec<(f32, f32)>>>,
    /// The reply-thread popup, when open.
    thread: Option<ThreadPopup>,
    /// The mentions archive panel, when open.
    archive: Option<ArchivePopup>,
    /// The copypasta search popup (`/pasta <query>`), when open.
    pasta: Option<PastaPopup>,
    /// The moderation popup (Cmd+click on a message), when open.
    mod_popup: Option<ModPopup>,
    /// Focus handle of the moderation popup (focused while it is open, so
    /// Esc closes it).
    mod_popup_focus: FocusHandle,
    /// Custom-timeout text field of the moderation popup, created while the
    /// popup is open.
    mod_timeout_input: Option<Entity<InputState>>,
    /// Cached per-tab render snapshot (rows + user colours), rebuilt only
    /// when the tab's lines or user colours change — not every frame.
    snapshot: Option<(EntityId, Rc<ChatSnapshot>)>,
    /// The message row currently under the mouse (tab entity, snapshot row
    /// index); only that row renders its hover action buttons.
    hovered_row: Option<(EntityId, usize)>,
    /// Whether the window is the active (key) window.
    window_active: bool,
    /// Window geometry waiting to be saved (the save is debounced while the
    /// window is being moved or resized).
    pending_window: Option<crate::config::WindowGeometry>,
    /// The debounce timer task for saving the window geometry.
    window_save_task: Option<gpui_kit::Task<()>>,
    /// Set while a preset moves the window: bounds reported until then are
    /// not saved, so a clamped or in-between position does not overwrite the
    /// preset.
    ignore_bounds_until: Option<std::time::Instant>,
    /// Image uploads in flight, by id (shown in the status bar). Dropping a
    /// task cancels its upload.
    uploads: Vec<(u64, Task<()>)>,
    next_upload_id: u64,
    /// Last upload error, shown in the status bar until dismissed.
    upload_error: Option<String>,
    /// Handle of this chat window (the action handlers in `App::new` have no
    /// `Window` of their own and look it up through this).
    window_handle: AnyWindowHandle,
    /// Whether the window is pinned above all other windows (title bar pin
    /// button).
    always_on_top: bool,
    /// Whether the account menu popover (person icon in the tab bar) is open.
    account_popover_open: bool,
    /// Whether the followed-live-channels popover (heart icon) is open.
    follows_popover_open: bool,
    /// Whether the emote panel popover (face icon in the message box) is open.
    emote_panel_open: bool,
    /// The emote panel's selected tab.
    emote_tab: crate::ui::emote_panel::EmoteTab,
    /// The emote panel's search text field.
    emote_search: Option<Entity<InputState>>,
    /// The emote panel's full item list for the selected tab, loaded when the
    /// panel opens or the tab changes (searching filters it without touching
    /// disk).
    emote_items: Vec<crate::ui::emote_panel::PanelItem>,
    /// The (channel tab, its registry version, panel tab, emoji style, emoji
    /// tone) `emote_items` was loaded for; re-loaded when any changes (or when
    /// the panel is reopened).
    emote_items_key: Option<EmoteItemsKey>,
    /// Scroll position of the emote panel's item grid.
    emote_scroll: gpui_kit::ScrollHandle,
    follows: FollowsState,
    /// The signed-in account's Twitch emotes (global + every emote usable
    /// across all channels), loaded once per login and shared by every tab.
    /// `None` (inner option) when signed out or not loaded yet.
    account_emotes: crate::chat::AccountEmotesHandle,
    /// Bumped on every account-emote reload / clear so in-flight fetches for
    /// a previous account (or before sign-out) are dropped.
    account_emotes_gen: u64,
    /// Scroll position of the vertical tab strip (when the tabs are on a side).
    side_tab_scroll: gpui_kit::ScrollHandle,
    /// EventSub subsystem (one WebSocket session for all topics: AutoMod
    /// review, chat notifications, stream online/offline): the signed-in
    /// user's id, the current session id, and the generation of the running
    /// listener (bumped to stop it on sign-out / re-sign-in).
    eventsub_user_id: Option<String>,
    eventsub_session: Option<String>,
    eventsub_gen: u64,
    /// Waits for an expired token's refresh before reconnecting the tabs;
    /// replaced (cancelled) by a later reconnect.
    reconnect_task: Option<Task<()>>,
    /// Whether a token that chat rejected is being replaced.
    replacing_tokens: bool,
    /// Channels (broadcaster ids) and event types subscribed to in the current
    /// EventSub session.
    subscribed: std::collections::HashSet<(String, &'static str)>,

    /// Open time and channel of the last second-click on a tab; a click
    /// within 400 ms of it counts as a double click (opens the streamer in
    /// the browser).
    last_tab_click: Option<(std::time::Instant, String)>,
    /// The cached view holding the whole window content (title bar, chat list,
    /// composer). Animation ticks only notify the emote overlay, so this view's
    /// past output is reused instead of re-rendering the chat every tick.
    body: Option<Entity<AppBody>>,
    /// The uncached view that paints the animated emote atoms on top of the
    /// cached body. Notified by the animation tick.
    emote_overlay: Option<Entity<EmoteOverlay>>,
}

impl App {
    pub fn new(window: &mut Window, cx: &mut Context<Self>, http: Arc<dyn HttpClient>) -> Self {
        let config = Config::load();
        crate::images::preview::set_helix_auth(
            oauth::CLIENT_ID,
            config.tokens.as_ref().map(|t| t.access_token.as_str()),
        );

        // Auto-growing chat box: one row when empty, growing with the text
        // up to a cap; Enter sends, Shift+Enter starts a new line.
        let message_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder("Send a message…")
                .auto_grow(1, 8)
                .submit_on_enter(true)
        });

        cx.subscribe_in(
            &message_input,
            window,
            |this, _, ev: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = ev {
                    this.send_message(window, cx);
                }
            },
        )
        .detach();

        // Re-render when the window is activated or deactivated: emote
        // animations pause while it is not focused and resume on activation.
        cx.observe_window_activation(window, |this, window, cx| {
            this.window_active = window.is_window_active();
            this.changed(cx);
        })
        .detach();

        // Remember the window's position and size (saved shortly after it
        // settles, so dragging/resizing does not write the config on every
        // frame).
        cx.observe_window_bounds(window, |this, window, cx| {
            if this
                .ignore_bounds_until
                .is_some_and(|until| std::time::Instant::now() < until)
            {
                return;
            }
            if let WindowBounds::Windowed(bounds) = window.window_bounds() {
                this.pending_window =
                    Some(crate::platform::window_place::current(window, bounds, cx));
                this.window_save_task = Some(cx.spawn(async move |weak, cx| {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(500))
                        .await;
                    cx.update(|cx| {
                        if let Some(app) = weak.upgrade() {
                            app.update(cx, |this, _| {
                                if let Some(geometry) = this.pending_window.take() {
                                    this.config.window = Some(geometry);
                                    this.config.save();
                                }
                            });
                        }
                    });
                }));
            }
        })
        .detach();

        // Nickname autocomplete list for the message input. Its candidates
        // are the display names seen in the active tab's messages.
        let weak_app = cx.weak_entity();
        let nicknames: CandidatesFn = {
            let weak_app = weak_app.clone();
            Rc::new(move |cx: &gpui_kit::App| {
                let Some(entity) = weak_app.upgrade() else {
                    return Vec::new();
                };
                let this = entity.read(cx);
                this.tabs
                    .get(this.active)
                    .map(|tab| tab.read(cx).nicknames.clone())
                    .unwrap_or_default()
            })
        };
        let emotes: CandidatesFn = {
            let weak_app = weak_app.clone();
            Rc::new(move |cx: &gpui_kit::App| {
                let Some(entity) = weak_app.upgrade() else {
                    return Vec::new();
                };
                let this = entity.read(cx);
                let Some(tab) = this.tabs.get(this.active) else {
                    return Vec::new();
                };
                let mut names: Vec<String> =
                    tab.read(cx).registry.by_name.keys().cloned().collect();
                names.sort_unstable();
                names
            })
        };
        let emote_image: EmoteImageFn = {
            let weak_app = weak_app.clone();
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
                    return crate::emotes::emoji::variant_image_url(
                        emoji,
                        settings.emoji_tone,
                        style,
                    )
                    .map(|url| {
                        (
                            crate::images::cache::image_source(&url, cx),
                            size(px(24.0), px(24.0)),
                        )
                    });
                }
                let entity = weak_app.upgrade()?;
                let (url, dims) = {
                    let this = entity.read(cx);
                    let tab = this.tabs.get(this.active)?.read(cx);
                    let emote = tab.registry.by_name.get(name)?;
                    (
                        crate::images::cache::animated_url(&emote.images.url_2x).into_owned(),
                        tab.registry.emote_dims(name),
                    )
                };
                if url.is_empty() {
                    return None;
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
                Some((source, size(width, height)))
            })
        };
        // Resolves a user's chat colour (readable on the autocomplete popup
        // and the message box backgrounds) by login or display name.
        let user_color: crate::ui::autocomplete::UserColorFn = {
            let weak_app = weak_app.clone();
            Rc::new(move |cx: &gpui_kit::App, name: &str| {
                let entity = weak_app.upgrade()?;
                let this = entity.read(cx);
                let tab = this.tabs.get(this.active)?.read(cx);
                let hex = tab.user_colors.get(&name.to_lowercase())?;
                let color = crate::chat::parse_color(hex)?;
                Some(readable_on(color, cx.theme().colors.background))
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
        // name colour, mentions, links, emotes) from the chat snapshot.
        let mention_row: MentionRowFn = {
            let weak_app = weak_app.clone();
            Rc::new(
                move |cx: &mut gpui_kit::App, item: &MentionItem| -> AnyElement {
                    let Some(entity) = weak_app.upgrade() else {
                        return div().into_any_element();
                    };
                    // Read the message's render data out of the snapshot (the
                    // snapshot is rebuilt when the tab's lines change).
                    let found = {
                        let this = entity.read(cx);
                        let tab_id = this.tabs.get(this.active).map(|t| t.entity_id());
                        this.snapshot.as_ref().and_then(|(id, snap)| {
                            if Some(*id) != tab_id {
                                return None;
                            }
                            let row = snap.rows.iter().find(|r| r.id == item.id).cloned()?;
                            Some((row, snap.user_colors.clone()))
                        })
                    };
                    let base_bg = cx.theme().colors.background;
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
        let nick_list = cx.new(|cx| {
            ListState::new(
                NickDelegate::new(
                    message_input.clone(),
                    nicknames,
                    emotes,
                    emote_image,
                    user_color,
                    mention_row,
                    on_mention_picked,
                ),
                window,
                cx,
            )
        });

        // The autocomplete popup is rendered by the app (not by the input's
        // own list popup, which animates in): search the list as the
        // message text changes and highlight the first match.
        //
        // The search runs in a task, not in the change listener: the
        // delegate's candidate lookups read the app entity, and the app
        // entity is still leased while its own listener runs.
        cx.subscribe_in(
            &message_input,
            window,
            |this, _, ev: &InputEvent, window, cx| match ev {
                InputEvent::Change => {
                    let raw = this.message_input.read(cx).value().to_string();
                    // A word just finished with a space: if it names an emote,
                    // make it an emote token (drawn as the emote image).
                    if let Some((range, word)) =
                        crate::ui::autocomplete::word_before_trailing_space(&raw)
                    {
                        let is_emote = this
                            .tabs
                            .get(this.active)
                            .is_some_and(|tab| tab.read(cx).registry.by_name.contains_key(word));
                        // Skip when the range is already an emote token.
                        let already_token =
                            this.message_input.read(cx).tokens().iter().any(|span| {
                                span.range() == range && span.token().id().as_ref() == word
                            });
                        if is_emote && !already_token {
                            let input = this.message_input.clone();
                            let name = word.to_string();
                            // The input is mid-update while it emits Change:
                            // replace the word once the event has returned.
                            cx.spawn_in(window, async move |_, cx| {
                                _ = cx.update(|window, cx| {
                                    input.update(cx, |input, cx| {
                                        let token = gpui_kit::component::input::InlineToken::new(
                                            name.clone(),
                                            name,
                                        );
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
                    let value = raw.trim().to_string();
                    // A typed `:shortcode:` or raw unicode emoji becomes an
                    // emoji token (rendered as the emoji image/glyph). Done
                    // after the change event returns, since the input is
                    // mid-update here.
                    let has_emoji = !crate::emotes::emoji::find_shortcodes(&raw).is_empty()
                        || !crate::emotes::emoji::find_raw(&raw).is_empty();
                    if has_emoji {
                        let input = this.message_input.clone();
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
                    let list = this.nick_list.clone();
                    cx.spawn_in(window, async move |_, cx| {
                        _ = cx.update(|window, cx| {
                            list.update(cx, |list, cx| {
                                list.set_query(&value, window, cx);
                                let has_items = list.delegate().len() > 0;
                                list.set_selected_index(
                                    has_items.then(IndexPath::default),
                                    window,
                                    cx,
                                );
                                cx.notify();
                            });
                        });
                    })
                    .detach();
                }
                InputEvent::Blur => {
                    // Losing focus hides the popup (clearing the rows also
                    // keeps them from coming back on refocus).
                    let list = this.nick_list.clone();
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
            },
        )
        .detach();
        // Re-render when the list's rows or selection change (searches are
        // started by the delegate, Cmd+R and the key captures).
        cx.observe(&nick_list, |this, _, cx| this.changed(cx))
            .detach();

        // Text typed before the emoji catalogue loaded (e.g. `:point_right:`
        // right at startup) is turned into emoji tokens once it arrives.
        {
            let weak = cx.weak_entity();
            let input = message_input.clone();
            let loaded = crate::emotes::emoji::on_catalogue_loaded();
            cx.spawn(async move |_, cx| {
                while loaded.recv().await.is_ok() {
                    cx.update(|cx| {
                        let Some(app) = weak.upgrade() else { return };
                        let windows = app.update(cx, |this, cx| {
                            this.emote_items_key = None;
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
                let weak = weak_tabs.clone();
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
                    // Focus the message box and open its list popup once the
                    // current update (which holds the window) has finished.
                    // MoveDown only opens the popup (selecting the first row):
                    // a row left selected from a previous open must not be
                    // stepped past with the key that opened the list.
                    let weak = weak_mentions.clone();
                    cx.defer(move |cx| {
                        for window in cx.windows() {
                            let _ = window.update(cx, |_, window, cx| {
                                if let Some(app) = weak.upgrade() {
                                    app.update(cx, |this, cx| {
                                        this.focus_message_input(window, cx);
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
            }
        });

        // Cmd+M: open or close the mentions archive panel; Esc closes it.
        let weak_archive = cx.weak_entity();
        gpui_kit::App::on_action(cx, move |_: &ToggleMentions, cx: &mut gpui_kit::App| {
            if let Some(app) = weak_archive.upgrade() {
                let opened = app.update(cx, |this, cx| {
                    let was_open = this.archive.is_some();
                    this.toggle_archive(cx);
                    !was_open
                });
                if opened {
                    // Focus the message box so Esc closes the panel and
                    // typing still goes to chat.
                    let weak = weak_archive.clone();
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
            }
        });

        // F5: drop the emote caches and reload emotes/badges for every
        // open tab.
        let weak_resync = cx.weak_entity();
        gpui_kit::App::on_action(cx, move |_: &ResyncEmotes, cx: &mut gpui_kit::App| {
            if let Some(app) = weak_resync.upgrade() {
                app.update(cx, |this, cx| {
                    crate::emotes::clear_cache();
                    // Drop the account's Twitch emotes and reload them fresh;
                    // reload_account_emotes applies the new set to every tab.
                    *this.account_emotes.borrow_mut() = None;
                    this.reconnect_tabs(cx);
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
                    let handle = app.read_with(cx, |this, _| this.window_handle);
                    let _ = handle.update(cx, |_, window, cx| {
                        app.update(cx, |this, cx| this.toggle_always_on_top(window, cx));
                    });
                });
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

        crate::ui::theme::register_view(cx);
        // Theme colours are read when each message row is rendered: drop the
        // chat lists' cached rows so existing messages repaint with the new
        // colours instead of only new ones.
        {
            let weak_app = cx.weak_entity();
            crate::ui::theme::on_change(move |cx| {
                if let Some(app) = weak_app.upgrade() {
                    app.update(cx, |this, cx| {
                        for tab in &this.tabs {
                            tab.update(cx, |tab, cx| tab.remeasure_rows(cx));
                        }
                    });
                }
            });
        }
        let mut app = Self {
            config,
            http,
            tabs: Vec::new(),
            active: 0,
            channel_input: None,
            message_input,
            nick_list,
            input_bounds: Rc::new(std::cell::Cell::new(Bounds::default())),
            auth_notice: None,
            pending_auth: None,
            titlebar_should_move: false,
            side_tab_drag: None,
            titlebar_height: Rc::new(std::cell::Cell::new(TITLEBAR_HEIGHT)),
            hovered_tab: None,
            tab_spans: Rc::new(std::cell::RefCell::new(Vec::new())),
            thread: None,
            archive: None,
            pasta: None,
            mod_popup: None,
            mod_popup_focus: cx.focus_handle(),
            mod_timeout_input: None,
            snapshot: None,
            hovered_row: None,
            window_active: window.is_window_active(),
            pending_window: None,
            window_save_task: None,
            ignore_bounds_until: None,
            uploads: Vec::new(),
            next_upload_id: 0,
            upload_error: None,
            account_popover_open: false,
            always_on_top: false,
            window_handle: window.window_handle(),
            follows_popover_open: false,
            emote_panel_open: false,
            emote_tab: crate::ui::emote_panel::EmoteTab::default(),
            emote_search: None,
            emote_items: Vec::new(),
            emote_items_key: None,
            emote_scroll: gpui_kit::ScrollHandle::new(),
            follows: FollowsState::default(),
            account_emotes: Default::default(),
            account_emotes_gen: 0,
            side_tab_scroll: gpui_kit::ScrollHandle::new(),
            eventsub_user_id: None,
            eventsub_session: None,
            eventsub_gen: 0,
            reconnect_task: None,
            replacing_tokens: false,
            subscribed: std::collections::HashSet::new(),
            last_tab_click: None,
            body: None,
            emote_overlay: None,
        };

        let channels = app.config.channels.clone();
        // Restoring each tab selects it while adding (and updates the saved
        // last channel), so remember the last-used one and re-select it after.
        let last_channel = app.config.last_channel.clone();
        for ch in channels {
            app.create_tab(ch, window, cx);
        }
        app.connect_tabs(app.tabs.clone(), cx);
        if let Some(last) = &last_channel {
            if let Some(idx) = app.tabs.iter().position(|t| t.read(cx).login == *last) {
                app.select_tab(idx, cx);
            } else {
                app.config.last_channel = Some(last.clone());
                app.config.save();
            }
        }

        // If we have a saved token but no remembered login, look it up so the
        // IRC session can authenticate (required to send messages).
        if (app.config.login.is_none() || app.config.display_name.is_none())
            && app.config.tokens.is_some()
        {
            let helix = app.helix_authed().unwrap();
            cx.spawn(async move |weak, cx| {
                let user = helix.current_user().await.ok().flatten();
                cx.update(|cx| {
                    if let Some(view) = weak.upgrade() {
                        view.update(cx, |this, cx| {
                            let Some(user) = user else { return };
                            let login_was_missing = this.config.login.is_none();
                            if this.config.login.is_none() {
                                this.config.login = Some(user.login);
                            }
                            this.config.display_name = Some(user.display_name);
                            this.config.save();
                            if login_was_missing {
                                this.reconnect_tabs(cx);
                            }
                        });
                    }
                });
            })
            .detach();
        }

        // EventSub session (AutoMod review, chat notifications, stream
        // online/offline): started at app startup in parallel with the IRC
        // connections; per-channel topics are subscribed as each tab's
        // broadcaster id becomes known.
        app.start_eventsub(cx);

        // Load the signed-in account's Twitch emotes once; they are shared by
        // every tab (and re-applied to tabs already started above).
        app.reload_account_emotes(cx);

        // Silent check for a newer release; a notice pops up in the top-right
        // corner only when one is available and not ignored.
        app.check_updates_periodically(cx);

        // Bring the window above normal windows if it was pinned when last
        // saved.
        app.always_on_top = config::settings().always_on_top;
        if app.always_on_top {
            set_window_always_on_top(window, true);
        }

        // Start with keyboard focus in the message box so the user can type
        // right away.
        app.focus_message_input(window, cx);
        app
    }

    /// Notifies the views showing App state: the cached content view and, in
    /// turn (as its ancestor), App itself.
    fn changed(&mut self, cx: &mut Context<Self>) {
        if let Some(body) = &self.body {
            body.update(cx, |_, cx| cx.notify());
        } else {
            cx.notify();
        }
    }
}

impl Render for App {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Auto-scrolling to new messages pauses while Option or Cmd is held
        // down: while held the scroller updates are held back, and they are
        // applied (resuming tail following) once the modifier is released.
        // `on_modifiers_changed` below re-renders the app as the modifier is
        // pressed and released, so this sees each change.
        let modifiers_held = {
            let m = window.modifiers();
            match config::settings().pause_scroll_modifier.as_str() {
                "cmd" => m.platform,
                "control" => m.control,
                "shift" => m.shift,
                _ => m.alt,
            }
        };
        chat::set_autoscroll_suppressed(modifiers_held);
        if !modifiers_held && self.tabs.iter().any(|tab| tab.read(cx).scroller_stale()) {
            for tab in self.tabs.clone() {
                tab.update(cx, |tab, cx| tab.flush_scroller(cx));
            }
        }
        let colors = cx.theme().colors;

        if self.active >= self.tabs.len() {
            self.active = self.tabs.len().saturating_sub(1);
        }

        // The cached content view: reused on animation ticks (which only
        // notify the emote overlay), re-rendered when App state changes
        // (`App::changed`) or an observed entity notifies.
        let body = self.body_entity(cx);
        let overlay = self.emote_overlay_entity(cx);

        // The emote panel (and its images) is rendered from this view, not
        // from the cached body. The panel loads the images of the band of
        // cells scrolled into view; evict the ones it no longer references,
        // or scrolling through a channel's large emote set would keep every
        // page decoded in memory. Only panel-noted images are considered (the
        // cached chat body is not repainted while the panel scrolls, so its
        // on-screen images would otherwise look unreferenced).
        if self.emote_panel_open || crate::images::cache::has_panel_images() {
            cx.defer(crate::images::cache::evict_unseen_panel_images);
            // Scrolling stops between pages and only static emotes may be on
            // screen (no animation ticks), so schedule a follow-up pass for
            // when the keep-alive window of the pages scrolled away expires.
            // (This also runs after the panel is closed, until the images it
            // loaded have all expired.)
            crate::images::cache::arm_eviction(cx);
        }

        // Popups sit above the emote overlay (so the overlay cannot paint
        // over their backdrops) and are not cached: they are only shown while
        // open, and an animation tick re-renders them cheaply.
        let popups = self.render_popups(window, cx);

        let tab_bar_height = self.titlebar_height.clone();
        let click_height = tab_bar_height.clone();
        let hover_height = tab_bar_height.clone();
        let show_escape = self.emote_panel_open
            || self.mod_popup.is_some()
            || self.archive.is_some()
            || self.thread.is_some()
            || self.pasta.is_some()
            || self
                .tabs
                .get(self.active)
                .is_some_and(|tab| tab.read(cx).reply_target.is_some());
        let mut root = v_flex()
            .id("app-root")
            .key_context(crate::settings::APP_KEY_CONTEXT)
            .on_modifiers_changed(cx.listener(|this, _: &ModifiersChangedEvent, _window, cx| {
                // Re-render so the auto-scroll pause (read from the
                // window's modifiers in `render`) follows the modifier
                // being pressed and released. A modifier press alone
                // changes no app state, so nothing else would trigger it.
                this.changed(cx);
            }))
            .relative()
            .size_full()
            .text_color(colors.foreground)
            .bg(colors.background);
        if show_escape {
            root = root.capture_action(cx.listener(
                |this, _: &gpui_kit::base::input::Escape, window, cx| {
                    this.close_topmost_overlay(window, cx);
                    cx.stop_propagation();
                },
            ));
        }
        root.on_click(cx.listener(move |this, event: &ClickEvent, window, _cx| {
            // Only the title bar's background zooms: a control under the
            // pointer consumed the press (`titlebar_should_move` is set
            // on mouse-down from the same check), so double-clicking a
            // button or a tab does not maximise the window.
            if event.click_count() >= 2
                && this.titlebar_should_move
                && event.position().y <= px(click_height.get())
                && !window.default_prevented()
            {
                window.titlebar_double_click();
            }
        }))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, event: &MouseDownEvent, window, _cx| {
                // Windows moves the window natively from the caption hit-test
                // (`WindowControlArea::Drag`), so only the other platforms use
                // the manual move below.
                if cfg!(target_os = "windows") {
                    return;
                }
                // Controls (tabs, buttons) consume their press first.
                this.titlebar_should_move =
                    event.position.y <= px(tab_bar_height.get()) && !window.default_prevented();
            }),
        )
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(|this, _, _, cx| {
                this.titlebar_should_move = false;
                if this.side_tab_drag.take().is_some() {
                    // Persist the new width when the drag ends.
                    let width = config::settings().side_tab_width;
                    let mut config = config::Config::read_file();
                    config.settings.side_tab_width = width;
                    config.save();
                    this.changed(cx);
                }
            }),
        )
        .on_mouse_move(
            cx.listener(move |this, event: &MouseMoveEvent, window, cx| {
                // The tab bar's own mouse-move only fires while the pointer is
                // over it; once the pointer leaves, clear the hovered tab so
                // its close button disappears.
                if this.hovered_tab.is_some()
                    && matches!(
                        config::settings().tab_bar_position.as_str(),
                        "top" | "top_wrapped"
                    )
                    && event.position.y > px(hover_height.get())
                {
                    this.hovered_tab = None;
                    this.changed(cx);
                }
                if let Some((start_x, start_width)) = this.side_tab_drag {
                    // Drag the side tab bar's inner edge: the bar grows
                    // when the pointer moves away from it (left bar:
                    // rightwards; right bar: leftwards).
                    if event.pressed_button == Some(MouseButton::Left) {
                        let dx = f32::from(event.position.x) - start_x;
                        let delta = if config::settings().tab_bar_position == "left" {
                            dx
                        } else {
                            -dx
                        };
                        let width = (start_width + delta).clamp(120.0, 480.0);
                        let mut settings = (*config::settings()).clone();
                        if (settings.side_tab_width - width).abs() > 0.5 {
                            settings.side_tab_width = width;
                            config::set_settings(settings);
                            this.changed(cx);
                        }
                    }
                    return;
                }
                if event.pressed_button != Some(MouseButton::Left) {
                    this.titlebar_should_move = false;
                    return;
                }
                if cfg!(target_os = "windows") {
                    return;
                }
                if this.titlebar_should_move {
                    this.titlebar_should_move = false;
                    cx.stop_active_drag(window);
                    window.start_window_move();
                }
            }),
        )
        .child(body.cached(StyleRefinement::default().size_full()))
        // The caption buttons are drawn outside the cached body: when the
        // body is reused from the previous frame, the control hitboxes it
        // painted would not be recorded for the new frame, and Windows's
        // caption hit-test (which asks for the hitbox under the pointer at
        // `WM_NCHITTEST`) would stop finding the buttons. Keeping them in
        // the always-built window root keeps their hitboxes fresh every
        // frame.
        .child(
            h_flex()
                .absolute()
                .top_0()
                .right_0()
                .h(px(TITLEBAR_HEIGHT))
                .items_center()
                .on_prepaint(move |bounds, _, _| {
                    WINDOW_CAPTION_INSET.with(|inset| inset.set(f32::from(bounds.size.width)));
                })
                .child(WindowCaptionButtons),
        )
        .child(overlay)
        .children(popups)
    }
}

impl App {
    /// The popups drawn over the chat body and the emote overlay: the
    /// autocomplete list, the reply thread, the mentions archive, the
    /// copypasta search and the moderation popup.
    fn render_popups(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let colors = cx.theme().colors;
        let styles = ChatRowStyles::new(colors);
        let mut popups: Vec<AnyElement> = Vec::new();
        let Some(tab_entity) = self.tabs.get(self.active).cloned() else {
            return popups;
        };
        let snapshot = self.snapshot_for(&tab_entity, cx);
        let hovered_row = self
            .hovered_row
            .filter(|(id, _)| *id == tab_entity.entity_id())
            .map(|(_, ix)| ix);
        let authorized = self.config.tokens.is_some();
        let autocomplete_visible = authorized
            && self.message_input.focus_handle(cx).is_focused(window)
            && self.nick_list.read(cx).delegate().visible_count(cx) > 0;
        if autocomplete_visible {
            popups.push(render_autocomplete_popup(
                self.nick_list.clone(),
                self.input_bounds.clone(),
                cx,
            ));
        }
        if let Some(popup) = render_emote_panel_overlay(self, window, colors, cx) {
            popups.push(popup);
        }
        let has_overlays = self.thread.is_some()
            || self.archive.is_some()
            || self.pasta.is_some()
            || self.mod_popup.is_some();
        if !has_overlays {
            return popups;
        }
        let thread = self
            .thread
            .as_ref()
            .filter(|t| t.channel == tab_entity.read(cx).login)
            .map(|t| {
                let lines = tab_entity.read(cx).thread_lines(&t.thread_id);
                ThreadView {
                    rows: Rc::new(
                        lines
                            .into_iter()
                            .enumerate()
                            .map(|(ix, line)| {
                                let mut row = LineRow::from(line);
                                row.stream_ix = THREAD_ROW_OFFSET + ix;
                                row
                            })
                            .collect(),
                    ),
                    scroll: t.scroll.clone(),
                }
            });
        let archive = self.archive.as_ref().map(|a| ArchiveView {
            rows: Rc::new(self.mention_archive_rows(cx)),
            user_colors: snapshot.user_colors.clone(),
            scroll: a.scroll.clone(),
        });
        let pasta = self.pasta.as_ref().map(|p| PastaView {
            query: p.query.clone(),
            items: Rc::new(p.items.clone()),
            loading: p.loading,
            error: p.error.clone(),
            scroll: p.scroll.clone(),
        });
        let handlers = ChatHandlers::new(tab_entity.clone(), cx);
        if let Some(popup) = render_thread_overlay(
            thread,
            hovered_row,
            &handlers,
            styles,
            colors,
            snapshot.user_colors.clone(),
            cx,
        ) {
            popups.push(popup);
        }
        if let Some(popup) = render_archive_overlay(archive, styles, colors, cx) {
            popups.push(popup);
        }
        if let Some(popup) = render_pasta_overlay(pasta, colors, cx) {
            popups.push(popup);
        }
        if let Some(popup) = render_mod_overlay(
            self.mod_popup.clone(),
            &self.mod_popup_focus,
            self.mod_timeout_input.as_ref(),
            colors,
            cx,
        ) {
            popups.push(popup);
        }
        popups
    }

    /// Esc: closes the topmost overlay, or cancels an active reply.
    fn close_topmost_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.emote_panel_open {
            self.close_emote_panel(window, cx);
        } else if self.mod_popup.is_some() {
            self.close_mod_popup(window, cx);
        } else if self.pasta.is_some() {
            self.close_pasta(cx);
        } else if self.archive.is_some() {
            self.close_archive(cx);
        } else if self.thread.is_some() {
            self.close_thread(cx);
        } else {
            self.cancel_reply(cx);
        }
    }
}
