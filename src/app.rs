//! Main window: channel bar, tabs, chat list, message input, auth panel.

use std::rc::Rc;
use std::sync::Arc;

use gpui::prelude::FluentBuilder as _;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::ElementExt as _;
use gpui_kit::component::IndexPath;
use gpui_kit::component::Selectable as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{DialogAction, DialogFooter};
use gpui_kit::component::input::{Enter, Escape, IndentInline, MoveDown, MoveUp};
use gpui_kit::component::input::{
    Input, InputEvent, InputState, Textarea, TextareaMode, TextareaState,
};
use gpui_kit::component::list::{List, ListDelegate as _, ListState};
use gpui_kit::component::message_scroller::MessageScroller;
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{WindowExt as _, h_flex, v_flex};
use gpui_kit::http_client::HttpClient;
use gpui_kit::*;

use crate::autocomplete::{
    CandidatesFn, EmoteImageFn, MentionItem, MentionPickedFn, MentionRowFn, NickDelegate,
};
use crate::chat::{
    self, ChatTab, ChatTabEvent, ConnectionState, Fragment, RecentFetch, ReplyTarget,
};
use crate::config::{self, Config};
use crate::oauth::{self, PendingAuth};

/// Refreshes the saved access token when it is (nearly) expired, persisting
/// the new tokens to the config file. Runs on a background thread (the Helix
/// 401 refresher), so it goes through the config file rather than `Config` on
/// the app. Returns the token to use now; `None` when signed out or the
/// refresh failed.
fn refresh_saved_tokens() -> Option<String> {
    let client_id = oauth::CLIENT_ID;
    if client_id.is_empty() {
        return None;
    }
    let tokens = Config::read_file().tokens?;
    // `force_fresh` serializes with other refreshers, re-reads the saved
    // refresh token under the lock, persists the new tokens and returns
    // `None` on failure (so a 401 is not retried with the same token).
    let fresh = oauth::force_fresh(client_id, tokens)?;
    Some(fresh.access_token)
}
use crate::{OpenTabStream, ReplyMentions, ResyncEmotes, SelectTab, ToggleMentions};

type OnCloseFn = Rc<dyn Fn(&mut Window, &mut gpui_kit::App)>;
type OnPickFn = Rc<dyn Fn(&str, &mut Window, &mut gpui_kit::App)>;
type OnAutoModActionFn = Rc<dyn Fn(&str, AutoModAction, &mut Window, &mut gpui_kit::App)>;
type OnModActionFn = Rc<dyn Fn(ModAction, &mut Window, &mut gpui_kit::App)>;
type OnModTargetFn = Rc<dyn Fn(ModTarget, Point<Pixels>, &mut Window, &mut gpui_kit::App)>;
type OnReplyFn = Rc<dyn Fn(ReplyTarget, &mut Window, &mut gpui_kit::App)>;
type OnThreadFn = Rc<dyn Fn(String, &mut Window, &mut gpui_kit::App)>;
type OnOpenThreadFn = Rc<dyn Fn(String, ReplyTarget, &mut Window, &mut gpui_kit::App)>;
type OnRowHoverFn = Rc<dyn Fn(usize, bool, &mut Window, &mut gpui_kit::App)>;

/// Key the emote panel's item list is cached under: the channel tab and its
/// registry version, the panel tab, and the emoji style and tone.
type EmoteItemsKey = (
    Option<(EntityId, u64, crate::emote_panel::EmoteTab)>,
    String,
    u8,
    u64,
);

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
    emote_tab: crate::emote_panel::EmoteTab,
    /// The emote panel's search text field.
    emote_search: Option<Entity<InputState>>,
    /// The emote panel's full item list for the selected tab, loaded when the
    /// panel opens or the tab changes (searching filters it without touching
    /// disk).
    emote_items: Vec<crate::emote_panel::PanelItem>,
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
    /// Channels (broadcaster ids) subscribed to the AutoMod topics in the
    /// current EventSub session.
    automod_subscribed: std::collections::HashSet<String>,
    /// Channels (broadcaster ids) subscribed to `channel.chat.notification`
    /// in the current EventSub session.
    notification_subscribed: std::collections::HashSet<String>,
    /// Channels (broadcaster ids) subscribed to `stream.online` /
    /// `stream.offline` in the current EventSub session.
    stream_subscribed: std::collections::HashSet<String>,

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

/// A tab's lines and user colours, converted for rendering.
struct ChatSnapshot {
    version: u64,
    rows: Rc<Vec<LineRow>>,
    user_colors: Rc<std::collections::HashMap<String, String>>,
}

/// A reply thread shown in a popup panel over the chat.
struct ThreadPopup {
    /// Login of the channel tab the thread was opened in.
    channel: String,
    /// Id of the thread's root message.
    thread_id: String,
    scroll: gpui_kit::ScrollHandle,
}

/// The data needed to render the thread popup in one frame.
struct ThreadView {
    rows: Rc<Vec<LineRow>>,
    scroll: gpui_kit::ScrollHandle,
}

/// A message moderation target (clicking the sender's nickname).
#[derive(Clone)]
struct ModTarget {
    login: String,
    display_name: String,
    id: String,
    user_id: String,
    /// The message was sent by the signed-in user.
    own: bool,
}

/// The moderation popup opened by clicking the sender's nickname.
#[derive(Clone)]
struct ModPopup {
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

type ModClickFn = OnModTargetFn;
/// Called when the sender's name is clicked: inserts a mention of that login
/// into the message box at the cursor, or starts a reply to the message when
/// Shift is held.
type NameClickFn = Rc<dyn Fn(&str, ReplyTarget, bool, &mut Window, &mut gpui_kit::App)>;

/// What to do with an AutoMod-held message (the header buttons).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum AutoModAction {
    /// Post the held message.
    Allow,
    /// Refuse the held message.
    Deny,
    /// Deny the held message and ban its sender.
    Ban,
}

/// Called when an AutoMod "Allow"/"Deny"/"Ban" button is clicked: the held
/// message's id and the action.
type AutoModActionFn = OnAutoModActionFn;
type ModActionFn = OnModActionFn;

/// The mentions archive panel: a scrollable list of recent mentions of the
/// signed-in user across all tabs.
struct ArchivePopup {
    scroll: gpui_kit::ScrollHandle,
}

/// The copypasta search popup opened by `/pasta <query>`.
struct PastaPopup {
    /// The search query.
    query: String,
    /// Search results (empty while loading / on error / when nothing matched).
    items: Vec<crate::pasta::Pasta>,
    loading: bool,
    error: Option<String>,
    scroll: gpui_kit::ScrollHandle,
}

/// How long an opened follows popover reuses its list before refetching.
const FOLLOWS_FRESH: std::time::Duration = std::time::Duration::from_secs(120);

/// The followed live channels popover's list state.
#[derive(Default)]
struct FollowsState {
    streams: Vec<crate::twitch::FollowedStream>,
    cursor: Option<String>,
    loading: bool,
    loading_more: bool,
    error: Option<String>,
    /// When the list was last fetched (debounces reopening the popover).
    fetched_at: Option<std::time::Instant>,
    /// Bumped on sign-out so in-flight requests are dropped.
    generation: u64,
    scroll: Option<gpui_kit::ScrollHandle>,
}

/// The data needed to render the copypasta popup in one frame.
struct PastaView {
    query: String,
    items: Rc<Vec<crate::pasta::Pasta>>,
    loading: bool,
    error: Option<String>,
    scroll: gpui_kit::ScrollHandle,
}

/// The data needed to render the mentions archive in one frame.
struct ArchiveView {
    /// (channel login, mention message), latest first.
    rows: Rc<Vec<(String, LineRow)>>,
    user_colors: Rc<std::collections::HashMap<String, String>>,
    scroll: gpui_kit::ScrollHandle,
}

impl App {
    pub fn new(window: &mut Window, cx: &mut Context<Self>, http: Arc<dyn HttpClient>) -> Self {
        let config = Config::load();
        crate::preview::set_helix_auth(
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
                this.pending_window = Some(crate::window_place::current(window, bounds, cx));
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
                    .and_then(crate::emoji::shortcode)
                {
                    let settings = crate::config::settings();
                    let style = crate::emoji::Style::from_key(&settings.emoji_style);
                    return crate::emoji::variant_image_url(emoji, settings.emoji_tone, style).map(
                        |url| {
                            (
                                crate::image_cache::image_source(&url, cx),
                                size(px(24.0), px(24.0)),
                            )
                        },
                    );
                }
                let entity = weak_app.upgrade()?;
                let (url, dims) = {
                    let this = entity.read(cx);
                    let tab = this.tabs.get(this.active)?.read(cx);
                    let emote = tab.registry.by_name.get(name)?;
                    (
                        crate::image_cache::animated_url(&emote.images.url_2x).into_owned(),
                        tab.registry.emote_dims(name),
                    )
                };
                if url.is_empty() {
                    return None;
                }
                let source = crate::image_cache::image_source(&url, cx);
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
        let user_color: crate::autocomplete::UserColorFn = {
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
                            let row = LineRow {
                                id: item.id.clone(),
                                ts: 0,
                                display_name: item.display_name.clone(),
                                login: item.display_name.to_lowercase(),
                                user_id: String::new(),
                                color: None,
                                badges: Vec::new(),
                                fragments: vec![Fragment::Text(item.text.clone())],
                                mentions_me: false,
                                own: false,
                                reply: None,
                                text: item.text.clone(),
                                first_msg: false,
                                deleted: false,
                                system: false,
                                action: false,
                                announcement: None,
                                automod: None,
                                stream_ix: 0,
                            };
                            (row, Rc::new(std::collections::HashMap::new()))
                        }
                    };
                    let items = line_items(&row, base_bg, &user_colors, link_color, cx);
                    use crate::chatline::ChatLine;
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
                        crate::autocomplete::word_before_trailing_space(&raw)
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
                    let has_emoji = !crate::emoji::find_shortcodes(&raw).is_empty()
                        || !crate::emoji::find_raw(&raw).is_empty();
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
            let loaded = crate::emoji::on_catalogue_loaded();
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
        gpui_kit::App::on_action(cx, move |_: &crate::TogglePin, cx: &mut gpui_kit::App| {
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
        });

        // Switch to the next or previous settings preset.
        CHAT_APP.with(|app| *app.borrow_mut() = Some(cx.weak_entity()));
        gpui_kit::App::on_action(cx, |_: &crate::NextPreset, cx: &mut gpui_kit::App| {
            run_preset_op(cx, PresetOp::Next);
        });
        gpui_kit::App::on_action(cx, |_: &crate::PreviousPreset, cx: &mut gpui_kit::App| {
            run_preset_op(cx, PresetOp::Previous);
        });

        crate::theme::register_view(cx);
        // Theme colours are read when each message row is rendered: drop the
        // chat lists' cached rows so existing messages repaint with the new
        // colours instead of only new ones.
        {
            let weak_app = cx.weak_entity();
            crate::theme::on_change(move |cx| {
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
            emote_tab: crate::emote_panel::EmoteTab::default(),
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
            automod_subscribed: std::collections::HashSet::new(),
            notification_subscribed: std::collections::HashSet::new(),
            stream_subscribed: std::collections::HashSet::new(),
            last_tab_click: None,
            body: None,
            emote_overlay: None,
        };

        let channels = app.config.channels.clone();
        // Restoring each tab selects it while adding (and updates the saved
        // last channel), so remember the last-used one and re-select it after.
        let last_channel = app.config.last_channel.clone();
        for ch in channels {
            app.add_tab(ch, window, cx);
        }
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

    /// Checks GitHub Releases once at startup and then every hour; when a
    /// newer build exists that the user has not ignored, shows a notice in
    /// the top-right corner with "Download & Install", "Release Notes" and
    /// "Ignore".
    fn check_updates_periodically(&mut self, cx: &mut Context<Self>) {
        if !cfg!(any(target_os = "macos", target_os = "windows")) {
            return;
        }
        cx.spawn(async move |weak, cx| {
            loop {
                let last = config::Config::read_file().last_update_check;
                let due = crate::updater::check_due(crate::emotes::now_secs(), last);
                let result = if due {
                    let include_beta = config::settings().beta_updates;
                    let ignored = config::Config::read_file().ignored_update;
                    smol::unblock(move || {
                        crate::updater::check_excluding(include_beta, ignored.as_deref())
                    })
                    .await
                } else {
                    Ok(None)
                };
                if due {
                    // Even a failed check counts, so a blocked network does not
                    // retry every launch.
                    let _ = smol::unblock(crate::updater::record_check).await;
                }
                let Ok(Some(release)) = result else {
                    // Stop when the window has been closed.
                    if weak.upgrade().is_none() {
                        break;
                    }
                    smol::Timer::after(std::time::Duration::from_secs(60 * 60)).await;
                    continue;
                };
                let alive = cx.update(|cx| {
                    if weak.upgrade().is_some() {
                        show_update_notification(release, cx);
                        true
                    } else {
                        false
                    }
                });
                if !alive {
                    break;
                }
                smol::Timer::after(std::time::Duration::from_secs(60 * 60)).await;
            }
        })
        .detach();
    }

    /// Stops the EventSub listener (sign-out / token loss): bumps the
    /// generation so the running listener exits, and clears the session.
    /// `start_eventsub` opens a fresh session.
    fn stop_eventsub(&mut self, cx: &mut Context<Self>) {
        self.eventsub_gen = self.eventsub_gen.wrapping_add(1);
        self.eventsub_user_id = None;
        self.eventsub_session = None;
        self.automod_subscribed.clear();
        self.notification_subscribed.clear();
        self.stream_subscribed.clear();
        self.clear_live(cx);
    }

    /// Starts the EventSub listener (when signed in with a token that has
    /// the needed scopes): resolves the user id and connects to EventSub;
    /// the listener stops when superseded (`eventsub_gen` changes) or the
    /// app is dropped. Covers all EventSub topics for the open tabs.
    fn start_eventsub(&mut self, cx: &mut Context<Self>) {
        self.eventsub_gen = self.eventsub_gen.wrapping_add(1);
        let generation = self.eventsub_gen;
        self.eventsub_user_id = None;
        self.eventsub_session = None;
        self.automod_subscribed.clear();
        self.notification_subscribed.clear();
        self.stream_subscribed.clear();
        // Refresh an expired token before opening the EventSub session, so
        // subscriptions are not created with a stale token.
        self.refresh_expired_tokens();
        let Some(tokens) = self.sync_tokens() else {
            self.clear_live(cx);
            return;
        };
        if !oauth::has_required_scopes(&tokens.scopes) {
            return;
        }
        // The EventSub session also serves the live status (stream.online /
        // stream.offline), and the initial `/streams` check needs no extra
        // scope beyond a valid user token.
        self.check_live(cx);
        let helix = self.helix_authed().unwrap();
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let Ok(Some(me)) = helix.current_user().await else {
                return;
            };
            let installed = cx.update(|cx| {
                let Some(app) = weak.upgrade() else {
                    return false;
                };
                app.update(cx, |this, _| {
                    if this.eventsub_gen != generation {
                        return;
                    }
                    this.eventsub_user_id = Some(me.id.clone());
                });
                true
            });
            if !installed {
                return;
            }
            let events = crate::eventsub::connect_events();
            while let Ok(event) = events.recv().await {
                let alive = cx.update(|cx| {
                    let Some(app) = weak.upgrade() else {
                        return false;
                    };
                    let mut ours = false;
                    app.update(cx, |this, cx| {
                        if this.eventsub_gen != generation {
                            return;
                        }
                        ours = true;
                        this.handle_eventsub_event(event, cx);
                    });
                    ours
                });
                if !alive {
                    break;
                }
            }
        })
        .detach();
    }

    /// Handles any EventSub event (AutoMod holds/updates, chat notifications,
    /// stream online/offline) on the app's context.
    fn handle_eventsub_event(&mut self, event: crate::eventsub::Event, cx: &mut Context<Self>) {
        use crate::chat::AutoModStatus;
        use crate::eventsub::Event;
        match event {
            Event::Session(session_id) => {
                self.eventsub_session = Some(session_id.clone());
                self.automod_subscribed.clear();
                self.notification_subscribed.clear();
                self.stream_subscribed.clear();
                // Subscriptions from earlier sessions (a previous run or a
                // dropped WebSocket) are stale: they linger as
                // `websocket_disconnected` and count against the client's
                // subscription limit, so delete the ones not for this session.
                if let Some(tokens) = self.sync_tokens() {
                    let http = self.http.clone();
                    let sid = session_id.clone();
                    cx.spawn(async move |_, _cx| {
                        let helix = crate::twitch::Helix::new(
                            oauth::CLIENT_ID,
                            tokens.access_token.clone(),
                            http,
                        )
                        .with_refresher(Arc::new(refresh_saved_tokens));
                        let Ok(subs) = helix.eventsub_subscriptions().await else {
                            return;
                        };
                        for sub in subs {
                            let Some(id) = sub["id"].as_str() else {
                                continue;
                            };
                            let is_ours = sub["type"].as_str().is_some_and(|t| {
                                t.starts_with("automod.")
                                    || t == "channel.chat.notification"
                                    || t == "stream.online"
                                    || t == "stream.offline"
                            });
                            let sub_session = sub["transport"]["session_id"].as_str();
                            if is_ours && sub_session != Some(sid.as_str()) {
                                let _ = helix.delete_eventsub_subscription(id).await;
                            }
                        }
                    })
                    .detach();
                }
                // Every open channel gets chat notifications (announcements).
                let all: Vec<String> = self
                    .tabs
                    .iter()
                    .filter_map(|t| t.read(cx).broadcaster_id.clone())
                    .collect();
                self.subscribe_notifications(&all, &session_id, cx);
                // Every open channel gets stream online/offline events
                // (drives the live dot on the tab).
                self.subscribe_streams(&all, &session_id, cx);
                // AutoMod only for channels we may moderate (role known).
                let ids: Vec<String> = self
                    .tabs
                    .iter()
                    .filter(|t| t.read(cx).role_known() && t.read(cx).can_moderate())
                    .filter_map(|t| t.read(cx).broadcaster_id.clone())
                    .collect();
                self.subscribe_automod(&ids, &session_id, cx);
            }
            Event::AutoModHold(hold) => {
                let Some(tab) = self
                    .tabs
                    .iter()
                    .find(|t| {
                        t.read(cx)
                            .login
                            .eq_ignore_ascii_case(&hold.broadcaster_login)
                    })
                    .cloned()
                else {
                    return;
                };
                tab.update(cx, |tab, cx| tab.push_automod(&hold, cx));
            }
            Event::AutoModUpdate(update) => {
                let status = match update.status.as_str() {
                    "approved" => AutoModStatus::Allowed,
                    "denied" => AutoModStatus::Denied,
                    _ => return,
                };
                let Some(tab) = self
                    .tabs
                    .iter()
                    .find(|t| {
                        t.read(cx)
                            .login
                            .eq_ignore_ascii_case(&update.broadcaster_login)
                    })
                    .cloned()
                else {
                    return;
                };
                tab.update(cx, |tab, cx| {
                    tab.set_automod_status(&update.message_id, status, cx)
                });
            }
            Event::Announcement(ann) => {
                let Some(tab) = self
                    .tabs
                    .iter()
                    .find(|t| {
                        t.read(cx)
                            .login
                            .eq_ignore_ascii_case(&ann.broadcaster_login)
                    })
                    .cloned()
                else {
                    return;
                };
                tab.update(cx, |tab, cx| tab.push_announcement(&ann, cx));
            }
            Event::StreamOnline { broadcaster_login } => {
                self.set_tab_live(&broadcaster_login, true, cx);
            }
            Event::StreamOffline { broadcaster_login } => {
                self.set_tab_live(&broadcaster_login, false, cx);
            }
        }
    }

    /// Clears the live dot on every tab (signed out, or a token that cannot
    /// read stream status).
    fn clear_live(&mut self, cx: &mut Context<Self>) {
        for tab in &self.tabs {
            tab.update(cx, |tab, cx| tab.set_live(false, cx));
        }
        self.changed(cx);
    }

    /// Marks the tab for `login` live or offline (the live dot).
    fn set_tab_live(&mut self, login: &str, live: bool, cx: &mut Context<Self>) {
        let Some(tab) = self
            .tabs
            .iter()
            .find(|t| t.read(cx).login.eq_ignore_ascii_case(login))
            .cloned()
        else {
            return;
        };
        tab.update(cx, |tab, cx| tab.set_live(live, cx));
        self.changed(cx);
    }

    /// Checks which open channels are currently streaming (Helix `/streams`,
    /// which returns only live channels) and sets the live dot on their tabs.
    /// Best effort: on error the dots stay as they are (EventSub events
    /// still keep them up to date).
    fn check_live(&mut self, cx: &mut Context<Self>) {
        let Some(helix) = self.helix_authed() else {
            return;
        };
        let logins: Vec<String> = self.tabs.iter().map(|t| t.read(cx).login.clone()).collect();
        if logins.is_empty() {
            return;
        }
        let generation = self.eventsub_gen;
        cx.spawn(async move |weak, cx| {
            let Ok(live) = helix.live_streams(&logins).await else {
                return;
            };
            cx.update(|cx| {
                let Some(app) = weak.upgrade() else {
                    return;
                };
                app.update(cx, |this, cx| {
                    if this.eventsub_gen != generation {
                        return;
                    }
                    for tab in &this.tabs {
                        let login = tab.read(cx).login.clone();
                        let is_live = live.iter().any(|l| l.eq_ignore_ascii_case(&login));
                        tab.update(cx, |tab, cx| tab.set_live(is_live, cx));
                    }
                    this.changed(cx);
                });
            });
        })
        .detach();
    }

    /// Creates the `automod.message.hold` and `automod.message.update`
    /// EventSub subscriptions for `broadcaster_ids` on `session_id` (once per
    /// session; failures — e.g. not a moderator of the channel — are
    /// ignored).
    fn subscribe_automod(
        &mut self,
        broadcaster_ids: &[String],
        session_id: &str,
        cx: &mut Context<Self>,
    ) {
        let (Some(tokens), Some(user_id)) = (self.sync_tokens(), self.eventsub_user_id.clone())
        else {
            return;
        };
        let refresher: crate::twitch::TokenRefresher = Arc::new(refresh_saved_tokens);
        for broadcaster_id in broadcaster_ids {
            if !self.automod_subscribed.insert(broadcaster_id.clone()) {
                continue;
            }
            let http = self.http.clone();
            let session_id = session_id.to_string();
            let broadcaster_id = broadcaster_id.clone();
            let user_id = user_id.clone();
            let token = tokens.access_token.clone();
            let refresher = refresher.clone();
            cx.spawn(async move |_, _cx| {
                let helix = crate::twitch::Helix::new(oauth::CLIENT_ID, token, http)
                    .with_refresher(refresher);
                let condition = serde_json::json!({
                    "broadcaster_user_id": broadcaster_id,
                    "moderator_user_id": user_id,
                });
                // Version 2 carries the `reason` (and the AutoMod category /
                // blocked term details).
                let _ = helix
                    .create_eventsub_subscription(
                        "automod.message.hold",
                        "2",
                        condition.clone(),
                        &session_id,
                    )
                    .await;
                let _ = helix
                    .create_eventsub_subscription(
                        "automod.message.update",
                        "2",
                        condition,
                        &session_id,
                    )
                    .await;
            })
            .detach();
        }
    }

    /// Creates the `channel.chat.notification` subscription for each
    /// broadcaster (once per session). Needs no moderator rights; the
    /// announcement `notice_type` carries the colour we highlight with.
    fn subscribe_notifications(
        &mut self,
        broadcaster_ids: &[String],
        session_id: &str,
        cx: &mut Context<Self>,
    ) {
        let (Some(tokens), Some(user_id)) = (self.sync_tokens(), self.eventsub_user_id.clone())
        else {
            return;
        };
        let refresher: crate::twitch::TokenRefresher = Arc::new(refresh_saved_tokens);
        for broadcaster_id in broadcaster_ids {
            if !self.notification_subscribed.insert(broadcaster_id.clone()) {
                continue;
            }
            let http = self.http.clone();
            let session_id = session_id.to_string();
            let broadcaster_id = broadcaster_id.clone();
            let user_id = user_id.clone();
            let token = tokens.access_token.clone();
            let refresher = refresher.clone();
            cx.spawn(async move |_, _cx| {
                let helix = crate::twitch::Helix::new(oauth::CLIENT_ID, token, http)
                    .with_refresher(refresher);
                let result = helix
                    .create_eventsub_subscription(
                        "channel.chat.notification",
                        "1",
                        serde_json::json!({
                            "broadcaster_user_id": broadcaster_id,
                            "user_id": user_id,
                        }),
                        &session_id,
                    )
                    .await;
                let _ = result;
            })
            .detach();
        }
    }

    /// Creates the `stream.online` and `stream.offline` subscriptions for
    /// each broadcaster (once per session); failures are ignored.
    fn subscribe_streams(
        &mut self,
        broadcaster_ids: &[String],
        session_id: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(tokens) = self.sync_tokens() else {
            return;
        };
        let refresher: crate::twitch::TokenRefresher = Arc::new(refresh_saved_tokens);
        for broadcaster_id in broadcaster_ids {
            if !self.stream_subscribed.insert(broadcaster_id.clone()) {
                continue;
            }
            let http = self.http.clone();
            let session_id = session_id.to_string();
            let broadcaster_id = broadcaster_id.clone();
            let token = tokens.access_token.clone();
            let refresher = refresher.clone();
            cx.spawn(async move |_, _cx| {
                let helix = crate::twitch::Helix::new(oauth::CLIENT_ID, token, http)
                    .with_refresher(refresher);
                let condition = serde_json::json!({
                    "broadcaster_user_id": broadcaster_id,
                });
                let _ = helix
                    .create_eventsub_subscription(
                        "stream.online",
                        "1",
                        condition.clone(),
                        &session_id,
                    )
                    .await;
                let _ = helix
                    .create_eventsub_subscription("stream.offline", "1", condition, &session_id)
                    .await;
            })
            .detach();
        }
    }

    /// Allows or denies a held AutoMod message (Helix "Manage Held AutoMod
    /// Messages"); the line is updated on success, a notice is added on
    /// failure.
    fn automod_action(&mut self, msg_id: &str, action: AutoModAction, cx: &mut Context<Self>) {
        let Some(tab) = self
            .tabs
            .iter()
            .find(|t| t.read(cx).has_automod(msg_id))
            .cloned()
        else {
            return;
        };
        let (Some(helix), Some(user_id)) = (self.helix_authed(), self.eventsub_user_id.clone())
        else {
            tab.update(cx, |tab, cx| {
                tab.add_notice(
                    "You must be signed in to manage AutoMod messages.".into(),
                    cx,
                )
            });
            self.changed(cx);
            return;
        };
        let broadcaster_id = tab.read(cx).broadcaster_id.clone();
        let target_user_id = tab
            .read(cx)
            .lines
            .iter()
            .find(|l| l.automod.as_ref().is_some_and(|a| a.msg_id == msg_id))
            .map(|l| l.user_id.clone())
            .unwrap_or_default();
        let msg_id = msg_id.to_string();
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let result: anyhow::Result<()> = async {
                match action {
                    AutoModAction::Allow => {
                        helix
                            .manage_automod_message(&user_id, &msg_id, "ALLOW")
                            .await
                    }
                    AutoModAction::Deny => {
                        helix
                            .manage_automod_message(&user_id, &msg_id, "DENY")
                            .await
                    }
                    AutoModAction::Ban => {
                        let broadcaster_id = broadcaster_id
                            .ok_or_else(|| anyhow::anyhow!("channel is not loaded yet"))?;
                        // The held message is denied; the sender is banned.
                        let _ = helix
                            .manage_automod_message(&user_id, &msg_id, "DENY")
                            .await;
                        helix
                            .ban_chat_user(&broadcaster_id, &user_id, &target_user_id, None, None)
                            .await
                    }
                }
            }
            .await;
            cx.update(|cx| {
                if let Some(app) = weak.upgrade() {
                    app.update(cx, |this, cx| {
                        this.sync_tokens();
                        match result {
                            Ok(()) => {
                                let status = match action {
                                    AutoModAction::Allow => crate::chat::AutoModStatus::Allowed,
                                    AutoModAction::Deny | AutoModAction::Ban => {
                                        crate::chat::AutoModStatus::Denied
                                    }
                                };
                                tab.update(cx, |tab, cx| {
                                    tab.set_automod_status(&msg_id, status, cx)
                                });
                            }
                            Err(e) => {
                                let verb = match action {
                                    AutoModAction::Allow => "allow",
                                    AutoModAction::Deny => "deny",
                                    AutoModAction::Ban => "ban",
                                };
                                tab.update(cx, |tab, cx| {
                                    tab.add_notice(
                                        format!("Failed to {verb} AutoMod message: {e}"),
                                        cx,
                                    )
                                });
                            }
                        }
                        this.changed(cx);
                    });
                }
            });
        })
        .detach();
    }

    /// Returns a Helix client authenticated with the saved tokens. A 401
    /// refreshes the token (from the saved tokens, persisting the new ones to
    /// the config file) and retries once, so actions taken after the access
    /// token's ~1 hour lifetime still work. `None` when signed out.
    fn helix_authed(&mut self) -> Option<crate::twitch::Helix> {
        let tokens = self.sync_tokens()?;
        let refresher: crate::twitch::TokenRefresher = Arc::new(refresh_saved_tokens);
        Some(
            crate::twitch::Helix::new(
                oauth::CLIENT_ID,
                tokens.access_token.clone(),
                self.http.clone(),
            )
            .with_refresher(refresher),
        )
    }

    /// Fetches the signed-in account's Twitch emotes (global + every emote
    /// usable across all channels) into `self.account_emotes` and applies
    /// them to every open tab. Nothing happens when signed out; an in-flight
    /// fetch is invalidated when the account changes (sign-out / re-login /
    /// another reload) by the generation counter.
    fn reload_account_emotes(&mut self, cx: &mut Context<Self>) {
        self.account_emotes_gen = self.account_emotes_gen.wrapping_add(1);
        let generation = self.account_emotes_gen;
        let Some(helix) = self.helix_authed() else {
            return;
        };
        cx.spawn(async move |weak, cx| {
            let data = async {
                let me = helix
                    .current_user()
                    .await?
                    .ok_or_else(|| anyhow::anyhow!("not signed in"))?;
                crate::chat::AccountEmotes::load(&helix, &me.id).await
            }
            .await;
            let Ok(emotes) = data else {
                return;
            };
            cx.update(|cx| {
                if let Some(app) = weak.upgrade() {
                    app.update(cx, |this, cx| {
                        if this.account_emotes_gen != generation || this.config.tokens.is_none() {
                            return;
                        }
                        *this.account_emotes.borrow_mut() = Some(Arc::new(emotes));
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
        self.account_emotes_gen = self.account_emotes_gen.wrapping_add(1);
        if self.account_emotes.borrow_mut().take().is_some() {
            self.apply_account_emotes_to_tabs(cx);
        }
    }

    /// Re-applies `self.account_emotes` to every open tab's registry.
    fn apply_account_emotes_to_tabs(&mut self, cx: &mut Context<Self>) {
        let account = self.account_emotes.borrow().clone();
        for tab in self.tabs.clone() {
            tab.update(cx, |tab, cx| {
                tab.apply_account_emotes(account.as_deref(), cx)
            });
        }
    }

    /// Refreshes an expired saved token and persists it. Runs on a background
    /// thread (the Helix refresher), so it reads/writes the config file.
    /// Returns `true` when a usable (unexpired) token is available afterwards,
    /// `false` when the tokens are expired and refreshing them failed.
    fn refresh_expired_tokens(&mut self) -> bool {
        let Some(tokens) = self.sync_tokens() else {
            return false;
        };
        if tokens.expires_at > crate::oauth::now_secs() + 60 {
            return true;
        }
        if oauth::CLIENT_ID.is_empty() {
            return false;
        }
        // `force_fresh`: `None` when the refresh failed (e.g. the refresh
        // token was revoked or already consumed), so callers do not attempt
        // authenticated connections with a dead token.
        let Some(fresh) = oauth::force_fresh(oauth::CLIENT_ID, tokens) else {
            return false;
        };
        if self.config.tokens.as_ref().map(|t| &t.access_token) != Some(&fresh.access_token) {
            self.config.tokens = Some(fresh.clone());
            self.config.save();
            crate::preview::set_helix_auth(oauth::CLIENT_ID, Some(fresh.access_token.as_str()));
        }
        true
    }

    /// Forces a refresh of the saved tokens even if they don't look expired
    /// (Twitch rejected them, e.g. a revoked token). Returns `true` when fresh
    /// tokens were obtained and saved.
    fn force_refresh_tokens(&mut self) -> bool {
        let Some(tokens) = self.sync_tokens() else {
            return false;
        };
        let Some(refresh_token) = tokens.refresh_token.as_deref() else {
            return false;
        };
        let _guard = oauth::refresh_lock()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let fresh = match oauth::refresh(oauth::CLIENT_ID, refresh_token) {
            Ok(fresh) => fresh,
            Err(_) => return false,
        };
        self.config.tokens = Some(fresh.clone());
        self.config.save();
        crate::preview::set_helix_auth(oauth::CLIENT_ID, Some(fresh.access_token.as_str()));
        true
    }

    fn reconnect_tabs(&mut self, cx: &mut Context<Self>) {
        // Refresh before reconnecting so an expired access token does not
        // make every IRC session fail with `Login authentication failed`.
        let fresh = self.refresh_expired_tokens();
        let tokens = fresh.then(|| self.config.tokens.clone()).flatten();
        for tab in self.tabs.clone() {
            tab.update(cx, |tab, _| tab.close());
            chat::start(
                &tab,
                cx,
                self.http.clone(),
                oauth::CLIENT_ID.to_string(),
                tokens.clone(),
                self.config.login.clone(),
                self.account_emotes.clone(),
            );
        }
        self.changed(cx);
    }

    /// Makes the tab at `idx` the active one and clears its unread-mention
    /// dot; remembers it as the last used channel.
    fn select_tab(&mut self, idx: usize, cx: &mut Context<Self>) {
        if idx >= self.tabs.len() {
            return;
        }
        self.active = idx;
        self.mod_popup = None;
        let tab = self.tabs[idx].clone();
        tab.update(cx, |tab, cx| {
            if tab.unread_mentions {
                tab.unread_mentions = false;
                cx.notify();
            }
        });
        let login = tab.read(cx).login.clone();
        self.config.last_channel = Some(login);
        self.config.save();
        self.changed(cx);
    }

    /// Closes the tab at `idx`: stops its chat, removes it from the tab list
    /// and the saved channels. The previously active tab stays active; if it
    /// was the one closed, the tab taking its slot (or the last one) becomes
    /// active.
    fn close_tab(&mut self, idx: usize, cx: &mut Context<Self>) {
        if idx >= self.tabs.len() {
            return;
        }
        self.hovered_tab = None;
        let active_tab = self.tabs.get(self.active).cloned();
        let tab = self.tabs.remove(idx);
        tab.update(cx, |tab, _| tab.close());
        let login = tab.read(cx).login.clone();
        self.config.channels.retain(|c| c != &login);
        if self.tabs.is_empty() {
            self.active = 0;
            self.config.last_channel = None;
            self.config.save();
            self.changed(cx);
            return;
        }
        self.active = active_tab
            .and_then(|t| self.tabs.iter().position(|x| *x == t))
            .unwrap_or_else(|| idx.min(self.tabs.len() - 1));
        if let Some(tab) = self.tabs.get(self.active) {
            let login = tab.read(cx).login.clone();
            self.config.last_channel = Some(login);
        }
        self.mod_popup = None;
        self.config.save();
        self.changed(cx);
    }

    /// Moves the tab at `from` to position `to` (drag-reordering the tab
    /// strip). The active tab stays the same one.
    fn move_tab(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        let n = self.tabs.len();
        if from >= n || to >= n || from == to {
            return;
        }
        self.hovered_tab = None;
        let active_tab = self.tabs.get(self.active).cloned();
        let tab = self.tabs.remove(from);
        self.tabs.insert(to, tab);
        if let Some(a) = active_tab
            && let Some(ix) = self.tabs.iter().position(|t| *t == a)
        {
            self.active = ix;
        }
        self.config.channels = self.tabs.iter().map(|t| t.read(cx).login.clone()).collect();
        self.config.save();
        self.changed(cx);
    }

    fn add_tab(&mut self, login: String, _window: &mut Window, cx: &mut Context<Self>) -> usize {
        let login = login.trim().trim_start_matches('#').to_lowercase();
        if login.is_empty() {
            return self.active;
        }
        if let Some(idx) = self.tabs.iter().position(|t| t.read(cx).login == login) {
            self.select_tab(idx, cx);
            return idx;
        }
        let tab = cx.new(|cx| ChatTab::new(login.clone(), cx));
        // A mention plays a notification sound unless it is in the active tab
        // of the focused window (where it is read right away). In the active
        // tab it is seen immediately, so it leaves no unread dot.
        cx.subscribe(&tab, |this, tab, event: &ChatTabEvent, cx| {
            if matches!(event, ChatTabEvent::ChannelLoaded) {
                // The channel id is known now: subscribe to its chat
                // notifications (announcements) and stream online/offline
                // events when the EventSub session is up, and check
                // whether it is live right away.
                if let Some(session) = this.eventsub_session.clone()
                    && let Some(id) = tab.read(cx).broadcaster_id.clone()
                {
                    this.subscribe_notifications(std::slice::from_ref(&id), &session, cx);
                    this.subscribe_streams(&[id], &session, cx);
                }
                this.check_live(cx);
                return;
            }
            if matches!(event, ChatTabEvent::RoleKnown) {
                // Our channel role is known now: subscribe to the channel's
                // AutoMod events only when we may moderate it (moderator or
                // broadcaster), so Twitch never gets a subscription it
                // would reject with 403.
                if tab.read(cx).can_moderate()
                    && let Some(session) = this.eventsub_session.clone()
                    && let Some(id) = tab.read(cx).broadcaster_id.clone()
                {
                    this.subscribe_automod(&[id], &session, cx);
                }
                return;
            }
            if matches!(event, ChatTabEvent::AuthFailed) {
                // IRC rejected the token: it is expired, revoked, or its
                // scopes changed, regardless of the saved expiry. Force a
                // refresh once; if that works reconnect all tabs with the
                // new token, otherwise the session can't be recovered
                // automatically — drop the dead credentials and ask the user
                // to sign in again.
                if this.force_refresh_tokens() {
                    this.auth_notice = None;
                    this.reconnect_tabs(cx);
                } else if this.config.tokens.is_some() {
                    this.config.tokens = None;
                    this.config.save();
                    crate::preview::set_helix_auth(oauth::CLIENT_ID, None);
                    this.auth_notice = Some(AuthNotice::SessionExpired);
                    this.stop_eventsub(cx);
                    this.clear_account_emotes(cx);
                    this.reconnect_tabs(cx);
                }
                return;
            }
            let tab_active = this.tabs.get(this.active) == Some(&tab);
            if tab_active {
                tab.update(cx, |tab, cx| {
                    if tab.unread_mentions {
                        tab.unread_mentions = false;
                        cx.notify();
                    }
                });
            }
            if config::settings().mention_sound
                && mention_sound_applies(tab_active, this.window_active)
            {
                play_mention_sound(config::settings().mention_sound_volume);
                this.changed(cx);
            }
        })
        .detach();
        let client_id = oauth::CLIENT_ID.to_string();
        let tokens = self.sync_tokens();
        let login_user = self.config.login.clone();
        self.tabs.push(tab.clone());
        let idx = self.tabs.len() - 1;
        self.config.add_channel(&login);
        self.select_tab(idx, cx);

        // Refresh expired tokens before connecting, then start the tab.
        let http = self.http.clone();
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            // `force_fresh` serializes refreshes and re-reads the saved
            // refresh token under the lock, so opening several tabs at once
            // doesn't race Twitch's refresh-token rotation. `None` means the
            // token is expired and could not be refreshed: connect read-only
            // instead of sending a dead token (which Twitch rejects with
            // `Login authentication failed`).
            let fresh = match tokens {
                Some(t) if !client_id.is_empty() => {
                    let client_id = client_id.clone();
                    smol::unblock(move || oauth::force_fresh(&client_id, t)).await
                }
                other => other,
            };
            let tokens = fresh.clone();
            // Persist a refreshed token if it changed.
            cx.update(|cx| {
                if let Some(view) = weak.upgrade() {
                    view.update(cx, |this, cx| {
                        if let Some(t) = &fresh {
                            if this.config.tokens.as_ref().map(|old| &old.access_token)
                                != Some(&t.access_token)
                            {
                                this.config.tokens = Some(t.clone());
                                this.config.save();
                                crate::preview::set_helix_auth(
                                    oauth::CLIENT_ID,
                                    Some(t.access_token.as_str()),
                                );
                            }
                        } else if this.config.tokens.is_some() {
                            // Expired and unrefreshable: prompt to sign in
                            // again rather than silently failing in chat.
                            this.auth_notice = Some(AuthNotice::SessionExpired);
                            this.changed(cx);
                        }
                        let http = http.clone();
                        chat::start(
                            &tab,
                            cx,
                            http,
                            client_id.clone(),
                            tokens.clone(),
                            login_user.clone(),
                            this.account_emotes.clone(),
                        );
                        this.changed(cx);
                    });
                }
            });
        })
        .detach();
        idx
    }

    fn open_new_channel_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Channel nickname"));
        self.channel_input = Some(input.clone());

        let enter_input = input.clone();
        cx.subscribe_in(
            &input,
            window,
            move |this, _, ev: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = ev {
                    let value = enter_input.read(cx).value().to_string();
                    if !value.trim().is_empty() {
                        this.add_tab(value, window, cx);
                    }
                    this.channel_input = None;
                    this.changed(cx);
                    window.close_dialog(cx);
                    this.focus_message_input(window, cx);
                }
            },
        )
        .detach();

        let weak_ok = cx.weak_entity();
        let ok_input = input.clone();
        window.open_dialog(cx, move |dialog, _window, _cx| {
            let input = ok_input.clone();
            let ok_input = ok_input.clone();
            let weak = weak_ok.clone();
            dialog
                .title("Add channel")
                .content(move |content, _window, _cx| content.child(Input::new(&input).w_full()))
                .footer(DialogFooter::new().child(
                    DialogAction::new().child(Button::new("add-channel-ok").primary().label("Add")),
                ))
                .on_ok(move |_, window, cx| {
                    let value = ok_input.read(cx).value().to_string();
                    if let Some(app) = weak.upgrade() {
                        app.update(cx, |this, cx| {
                            if !value.trim().is_empty() {
                                this.add_tab(value, window, cx);
                            }
                            this.channel_input = None;
                            this.focus_message_input(window, cx);
                            this.changed(cx);
                        });
                    }
                    true
                })
        });
    }

    /// A click on the tab at `idx`: selects it, or, when it is the second
    /// click of a double click on that tab, opens the streamer's Twitch page
    /// in the browser.
    fn click_tab(&mut self, idx: usize, window: &mut Window, cx: &mut Context<Self>) {
        if idx >= self.tabs.len() {
            return;
        }
        let login = self.tabs[idx].read(cx).login.clone();
        let now = std::time::Instant::now();
        let double = self.last_tab_click.as_ref().is_some_and(|(t, l)| {
            *l == login && now.duration_since(*t) < std::time::Duration::from_millis(400)
        });
        self.last_tab_click = if double {
            None
        } else {
            Some((now, login.clone()))
        };
        if double {
            cx.open_url(&format!("https://www.twitch.tv/{login}"));
            return;
        }
        self.select_tab(idx, cx);
        self.focus_message_input(window, cx);
        self.changed(cx);
    }

    /// Returns keyboard focus to the message box after actions that take it
    /// away (clicking a tab, adding or closing one, …).
    fn focus_message_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.message_input
            .update(cx, |input, cx| input.focus(window, cx));
    }

    /// Uploads an image file in the background and appends its public link to
    /// the message box when it finishes.
    fn upload_image_file(&mut self, path: std::path::PathBuf, cx: &mut Context<Self>) {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "image".into());
        if !crate::upload::is_image_path(&path) {
            self.upload_error = Some(format!("{name} is not an image"));
            self.changed(cx);
            return;
        }
        let id = self.next_upload_id;
        self.next_upload_id += 1;
        self.upload_error = None;
        let weak = cx.weak_entity();
        let task = cx.spawn(async move |_, cx| {
            let result = smol::unblock(move || crate::upload::upload_file(&path)).await;
            cx.update(|cx| {
                if let Some(app) = weak.upgrade() {
                    app.update(cx, |this, cx| {
                        this.uploads.retain(|(upload, _)| *upload != id);
                        this.finish_upload(result, cx);
                    });
                }
            });
        });
        self.uploads.push((id, task));
        self.changed(cx);
    }

    /// Uploads raw image bytes (e.g. from the clipboard).
    fn upload_image_bytes(
        &mut self,
        bytes: Vec<u8>,
        format: gpui_kit::ImageFormat,
        cx: &mut Context<Self>,
    ) {
        let ext = format.extension();
        let name = format!("image.{ext}");
        let mime = format.mime_type();
        let id = self.next_upload_id;
        self.next_upload_id += 1;
        self.upload_error = None;
        let weak = cx.weak_entity();
        let task = cx.spawn(async move |_, cx| {
            let result =
                smol::unblock(move || crate::upload::upload_bytes(bytes, &name, mime)).await;
            cx.update(|cx| {
                if let Some(app) = weak.upgrade() {
                    app.update(cx, |this, cx| {
                        this.uploads.retain(|(upload, _)| *upload != id);
                        this.finish_upload(result, cx);
                    });
                }
            });
        });
        self.uploads.push((id, task));
        self.changed(cx);
    }

    /// Called on the main thread when an upload finishes: appends the link to
    /// the message box or shows the error.
    fn finish_upload(&mut self, result: Result<String, String>, cx: &mut Context<Self>) {
        match result {
            Ok(link) => {
                // The message box lives on the window; insert the link through
                // the input entity (needs a window, so defer to the active
                // window's update).
                let weak = cx.weak_entity();
                cx.defer(move |cx| {
                    for window in cx.windows() {
                        let _ = window.update(cx, |_, window, cx| {
                            if let Some(app) = weak.upgrade() {
                                app.update(cx, |this, cx| {
                                    let value = this.message_input.read(cx).value().to_string();
                                    let sep = if value.is_empty()
                                        || value.ends_with(char::is_whitespace)
                                    {
                                        ""
                                    } else {
                                        " "
                                    };
                                    let new_value = format!("{value}{sep}{link}");
                                    this.message_input.update(cx, |input, cx| {
                                        input.set_value(new_value, window, cx)
                                    });
                                    this.focus_message_input(window, cx);
                                    this.changed(cx);
                                });
                            }
                        });
                    }
                });
            }
            Err(e) => {
                self.upload_error = Some(e);
                self.changed(cx);
            }
        }
    }

    fn send_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.message_input.read(cx).value().to_string();
        if text.trim().is_empty() {
            return;
        }
        // A message that could not be sent stays in the box.
        if self.send_text(&text, cx) {
            self.message_input
                .update(cx, |s, cx| s.set_value("", window, cx));
        }
    }

    /// Sends `text` in the active tab as the signed-in user (as a reply when
    /// a reply target is set). Twitch echoes the message back over IRC (with
    /// its real id and tags), which is what adds it to the transcript.
    /// Returns `false` when the connection is down and nothing was sent.
    fn send_text(&mut self, text: &str, cx: &mut Context<Self>) -> bool {
        // A `:shortcode:` still in the text (e.g. typed just before Enter,
        // before the deferred tokenizer ran) goes out as the unicode symbol.
        let replaced = crate::emoji::replace_shortcodes(text, crate::config::settings().emoji_tone);
        let text = replaced.as_str();
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return true;
        }
        let Some(tab) = self.tabs.get(self.active).cloned() else {
            return true;
        };
        // A `/command` is handled here (Twitch's IRC server no longer
        // accepts chat commands over PRIVMSG: it answers "Unrecognized
        // command"). Moderation commands go through the Helix API; `/me` is
        // still sent as a chat message.
        if let Some(command) = crate::command::parse_command(trimmed) {
            let sent = self.run_chat_command(command, tab.clone(), cx);
            if sent {
                tab.update(cx, |tab, cx| {
                    tab.reply_target = None;
                    cx.notify();
                });
            }
            return sent;
        }
        let target = tab.read(cx).reply_target.clone();
        match target {
            Some(target) => tab.update(cx, |tab, cx| {
                let sent = tab.send_reply(text, &target.id, cx);
                if sent {
                    tab.reply_target = None;
                    cx.notify();
                }
                sent
            }),
            None => tab.update(cx, |tab, cx| tab.send(text, cx)),
        }
    }

    /// Runs a `/command` typed in the message box. Moderation commands go
    /// through the Helix API; `/me` is sent as an ordinary message; unknown
    /// commands get a notice in the tab.
    fn run_chat_command(
        &mut self,
        command: crate::command::ChatCommand,
        tab: Entity<ChatTab>,
        cx: &mut Context<Self>,
    ) -> bool {
        use crate::command::ChatCommand;
        let notice = |tab: &Entity<ChatTab>, text: String, cx: &mut Context<Self>| {
            tab.update(cx, |tab, cx| tab.add_notice(text, cx));
        };
        match command {
            ChatCommand::Unknown(name) => {
                notice(&tab, format!("Unrecognized command: {name}"), cx);
            }
            ChatCommand::Me(text) => {
                // Twitch turns `/me` into a CTCP ACTION and echoes it back.
                return tab.update(cx, |tab, cx| tab.send(&format!("/me {text}"), cx));
            }
            ChatCommand::Pasta { query } => {
                if query.trim().is_empty() {
                    notice(&tab, "Usage: /pasta <query>".into(), cx);
                } else {
                    self.open_pasta_popup(query, cx);
                }
            }
            ChatCommand::PastaAdd => {
                cx.open_url("https://ext.rte.net.ru/pasta/add");
            }
            ChatCommand::Delete { msg_id } => {
                let Some(helix) = self.helix_authed() else {
                    notice(&tab, "You must be signed in to delete messages.".into(), cx);
                    self.changed(cx);
                    return true;
                };
                let broadcaster_id = tab.read(cx).broadcaster_id.clone();
                let tab = tab.clone();
                let weak = cx.weak_entity();
                cx.spawn(async move |_weak, cx| {
                    let result: anyhow::Result<()> = async {
                        let broadcaster_id = broadcaster_id
                            .ok_or_else(|| anyhow::anyhow!("channel is not loaded yet"))?;
                        let moderator_id = helix
                            .current_user()
                            .await?
                            .ok_or_else(|| anyhow::anyhow!("not signed in"))?
                            .id;
                        helix
                            .delete_chat_message(&broadcaster_id, &moderator_id, &msg_id)
                            .await
                    }
                    .await;
                    if let Err(e) = result {
                        cx.update(|cx| {
                            tab.update(cx, |tab, cx| {
                                tab.add_notice(format!("Failed to delete message: {e}"), cx)
                            });
                        });
                    }
                    cx.update(|cx| {
                        if let Some(app) = weak.upgrade() {
                            app.update(cx, |this, _| this.sync_tokens());
                        }
                    });
                })
                .detach();
            }
            ChatCommand::Ban { user, reason } => {
                self.run_ban_command(&tab, user, None, reason, cx);
            }
            ChatCommand::Timeout {
                user,
                duration_secs,
                reason,
            } => {
                let secs = duration_secs.unwrap_or(600);
                self.run_ban_command(&tab, user, Some(secs), reason, cx);
            }
            ChatCommand::Unban { user } => {
                let Some(helix) = self.helix_authed() else {
                    notice(&tab, "You must be signed in to unban users.".into(), cx);
                    self.changed(cx);
                    return true;
                };
                let broadcaster_id = tab.read(cx).broadcaster_id.clone();
                let weak = cx.weak_entity();
                cx.spawn(async move |_weak, cx| {
                    let result: anyhow::Result<()> = async {
                        let broadcaster_id = broadcaster_id
                            .ok_or_else(|| anyhow::anyhow!("channel is not loaded yet"))?;
                        let moderator_id = helix
                            .current_user()
                            .await?
                            .ok_or_else(|| anyhow::anyhow!("not signed in"))?
                            .id;
                        let target = helix
                            .user_by_login(&user)
                            .await?
                            .ok_or_else(|| anyhow::anyhow!("user {user} not found"))?;
                        helix
                            .unban_chat_user(&broadcaster_id, &moderator_id, &target.id)
                            .await
                    }
                    .await;
                    if let Err(e) = result {
                        cx.update(|cx| {
                            tab.update(cx, |tab, cx| {
                                tab.add_notice(format!("Failed to unban {user}: {e}"), cx)
                            });
                        });
                    }
                    cx.update(|cx| {
                        if let Some(app) = weak.upgrade() {
                            app.update(cx, |this, _| this.sync_tokens());
                        }
                    });
                })
                .detach();
            }
        }
        self.changed(cx);
        true
    }

    /// Runs `/ban` (duration `None`) or `/timeout` (`Some(secs)`) for `user`
    /// through the Helix bans API, reporting failures in the tab.
    fn run_ban_command(
        &mut self,
        tab: &Entity<ChatTab>,
        user: String,
        duration_secs: Option<u64>,
        reason: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(helix) = self.helix_authed() else {
            tab.update(cx, |tab, cx| {
                tab.add_notice("You must be signed in to moderate.".into(), cx)
            });
            self.changed(cx);
            return;
        };
        let broadcaster_id = tab.read(cx).broadcaster_id.clone();
        let tab = tab.clone();
        let user_for_msg = user.clone();
        let weak = cx.weak_entity();
        cx.spawn(async move |_weak, cx| {
            let result: anyhow::Result<()> = async {
                let broadcaster_id =
                    broadcaster_id.ok_or_else(|| anyhow::anyhow!("channel is not loaded yet"))?;
                let moderator_id = helix
                    .current_user()
                    .await?
                    .ok_or_else(|| anyhow::anyhow!("not signed in"))?
                    .id;
                let target = helix
                    .user_by_login(&user)
                    .await?
                    .ok_or_else(|| anyhow::anyhow!("user {user} not found"))?;
                helix
                    .ban_chat_user(
                        &broadcaster_id,
                        &moderator_id,
                        &target.id,
                        duration_secs,
                        reason.as_deref(),
                    )
                    .await
            }
            .await;
            if let Err(e) = result {
                cx.update(|cx| {
                    tab.update(cx, |tab, cx| {
                        tab.add_notice(format!("Failed to moderate {user_for_msg}: {e}"), cx)
                    });
                });
            }
            cx.update(|cx| {
                if let Some(app) = weak.upgrade() {
                    app.update(cx, |this, _| this.sync_tokens());
                }
            });
        })
        .detach();
        self.changed(cx);
    }

    /// Picks up tokens refreshed on a background thread (a Helix 401 retry)
    /// into the in-memory config, so later actions and the account menu see
    /// the new access token instead of the stale one. Only a strictly newer
    /// pair on disk wins, so an in-memory sign-out is not undone. Returns the
    /// current tokens, or `None` when signed out.
    fn sync_tokens(&mut self) -> Option<crate::oauth::Tokens> {
        let on_disk = Config::read_file().tokens;
        let newer = Config::newer_tokens(self.config.tokens.as_ref(), on_disk.as_ref());
        if newer.as_ref().map(|t| t.expires_at) > self.config.tokens.as_ref().map(|t| t.expires_at)
        {
            crate::preview::set_helix_auth(
                oauth::CLIENT_ID,
                newer.as_ref().map(|t| t.access_token.as_str()),
            );
            self.config.tokens = newer;
        }
        self.config.tokens.clone()
    }

    /// Copies the message text and sends it in the active tab.
    fn copy_and_send(&mut self, text: String, cx: &mut Context<Self>) {
        let text = crate::emoji::replace_shortcodes(&text, crate::config::settings().emoji_tone);
        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(text.clone()));
        // Sends as a plain message, not as a reply.
        if let Some(tab) = self.tabs.get(self.active).cloned() {
            tab.update(cx, |tab, cx| tab.send(&text, cx));
        }
        self.changed(cx);
    }

    /// Messages mentioning the signed-in user in the active tab, latest first.
    fn mention_candidates(&self, cx: &mut Context<Self>) -> Vec<MentionItem> {
        let Some(tab) = self.tabs.get(self.active) else {
            return Vec::new();
        };
        tab.read(cx)
            .lines
            .iter()
            .rev()
            .filter(|l| l.mentions_me && !l.own && !l.deleted)
            .take(10)
            .map(|l| MentionItem {
                id: l.id.clone(),
                display_name: l.display_name.clone(),
                text: l.text.clone(),
            })
            .collect()
    }

    /// Opens the reply-to-mention list in the message box's autocomplete
    /// popup. Returns whether there is anything to show.
    fn open_mentions_popup(&mut self, cx: &mut Context<Self>) -> bool {
        let items = self.mention_candidates(cx);
        self.nick_list.update(cx, |list, cx| {
            let opened = list.delegate_mut().begin_mentions(items, cx);
            if opened {
                cx.notify();
            }
            opened
        })
    }

    /// Sets the active tab's reply target to a message picked in the
    /// reply-to-mention list.
    fn start_reply_to(&mut self, item: MentionItem, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.get(self.active).cloned() {
            tab.update(cx, |tab, cx| {
                tab.reply_target = Some(ReplyTarget {
                    id: item.id,
                    display_name: item.display_name,
                    body: item.text,
                });
                cx.notify();
            });
        }
        self.changed(cx);
    }

    /// Sets the active tab's reply target: the next sent message is a reply
    /// to `target`.
    fn start_reply(&mut self, target: ReplyTarget, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.get(self.active).cloned() {
            tab.update(cx, |tab, cx| {
                tab.reply_target = Some(target);
                cx.notify();
            });
        }
        self.focus_message_input(window, cx);
        self.changed(cx);
    }

    /// Inserts `@name ` into the message box at the cursor (replacing any
    /// selection) and turns it into a mention token, as when typing or
    /// pasting a mention. Called when the sender's name is clicked in a chat
    /// line; `name` keeps the display name's casing.
    fn insert_mention(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        if name.is_empty() {
            return;
        }
        let mention = format!("@{name} ");
        self.message_input
            .update(cx, |input, cx| input.replace(mention, window, cx));
        let input = self.message_input.clone();
        self.tokenize_emotes(&input, window, cx);
        self.focus_message_input(window, cx);
        self.changed(cx);
    }

    /// Cancels replying (the next message is sent normally).
    fn cancel_reply(&mut self, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.get(self.active).cloned() {
            tab.update(cx, |tab, cx| {
                tab.reply_target = None;
                cx.notify();
            });
        }
        self.changed(cx);
    }

    /// Opens the reply-thread popup for the thread rooted at `thread_id` in
    /// the active tab.
    fn open_thread(&mut self, thread_id: String, cx: &mut Context<Self>) {
        let channel = self
            .tabs
            .get(self.active)
            .map(|t| t.read(cx).login.clone())
            .unwrap_or_default();
        self.thread = Some(ThreadPopup {
            channel,
            thread_id,
            scroll: gpui_kit::ScrollHandle::new(),
        });
        self.archive = None;
        self.changed(cx);
    }

    fn close_thread(&mut self, cx: &mut Context<Self>) {
        self.thread = None;
        self.changed(cx);
    }

    /// All recent mentions of the signed-in user across every tab, latest
    /// first: (channel login, message row).
    fn mention_archive_rows(&self, cx: &mut Context<Self>) -> Vec<(String, LineRow)> {
        let mut mentions: Vec<(u64, String, chat::Line)> = Vec::new();
        for tab in &self.tabs {
            let t = tab.read(cx);
            for line in &t.lines {
                if line.mentions_me && !line.own {
                    mentions.push((line.ts, t.login.clone(), line.clone()));
                }
            }
        }
        mentions.sort_by_key(|m| std::cmp::Reverse(m.0));
        mentions
            .into_iter()
            .map(|(_, channel, line)| (channel, LineRow::from(line)))
            .collect()
    }

    /// Opens or closes the mentions archive panel.
    fn toggle_archive(&mut self, cx: &mut Context<Self>) {
        if self.archive.is_some() {
            self.archive = None;
        } else {
            // The archive and the thread panel share the right-side slot.
            self.thread = None;
            self.archive = Some(ArchivePopup {
                scroll: gpui_kit::ScrollHandle::new(),
            });
        }
        self.changed(cx);
    }

    fn close_archive(&mut self, cx: &mut Context<Self>) {
        self.archive = None;
        self.changed(cx);
    }

    /// Toggles whether the window floats above all other windows and saves
    /// the choice in the settings.
    fn toggle_always_on_top(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.always_on_top = !self.always_on_top;
        set_window_always_on_top(window, self.always_on_top);
        let mut settings = config::settings();
        settings.always_on_top = self.always_on_top;
        config::set_settings(settings.clone());
        let mut config = config::Config::read_file();
        config.settings = settings;
        config.save();
        cx.notify();
    }

    /// Changes the presets and applies the resulting settings and window
    /// geometry. Use [`run_preset_op`].
    fn apply_preset_op(&mut self, op: PresetOp, window: &mut Window, cx: &mut Context<Self>) {
        // Save the geometry of the preset being left, including a move still
        // waiting for its debounce, or one never recorded with a monitor.
        self.window_save_task = None;
        let unrecorded = self
            .config
            .window
            .as_ref()
            .is_none_or(|g| g.display.is_none());
        let mut geometry = self.pending_window.take();
        if geometry.is_none()
            && unrecorded
            && let WindowBounds::Windowed(bounds) = window.window_bounds()
        {
            geometry = Some(crate::window_place::current(window, bounds, cx));
        }
        if let Some(geometry) = geometry {
            self.config.window = Some(geometry);
            self.config.save();
        }

        let previous_window = self.config.window.clone();
        let saved = Config::update_presets(|config| match op {
            PresetOp::Add => config.add_preset(),
            PresetOp::Select(index) => config.switch_preset(index),
            PresetOp::Next => config.next_preset(),
            PresetOp::Previous => config.previous_preset(),
            PresetOp::Delete(index) => config.delete_preset(index),
        });
        self.config.settings = saved.settings;
        self.config.window = saved.window;
        self.config.presets = saved.presets;
        self.config.active_preset = saved.active_preset;

        self.always_on_top = self.config.settings.always_on_top;
        set_window_always_on_top(window, self.always_on_top);
        self.side_tab_drag = None;
        // Deferred: its change callbacks update this view.
        cx.defer(crate::theme::apply);

        // A fullscreen or maximized window keeps its geometry. (macOS calls
        // any window filling the screen "zoomed", so only fullscreen counts.)
        let fixed = window.is_fullscreen() || (!cfg!(target_os = "macos") && window.is_maximized());
        if self.config.window != previous_window
            && !fixed
            && let Some(geometry) = &self.config.window
        {
            self.ignore_bounds_until =
                Some(std::time::Instant::now() + std::time::Duration::from_millis(500));
            crate::window_place::apply(geometry, window, cx);
        }
        self.changed(cx);
        cx.refresh_windows();
    }

    /// Opens the copypasta search popup for `query` and fetches its results.
    fn open_pasta_popup(&mut self, query: String, cx: &mut Context<Self>) {
        let query = query.trim().to_string();
        self.pasta = Some(PastaPopup {
            query: query.clone(),
            items: Vec::new(),
            loading: true,
            error: None,
            scroll: gpui_kit::ScrollHandle::new(),
        });
        self.changed(cx);
        let weak = cx.weak_entity();
        let http = self.http.clone();
        cx.spawn(async move |_, cx| {
            let result = crate::pasta::search(http, &query).await;
            cx.update(|cx| {
                if let Some(app) = weak.upgrade() {
                    app.update(cx, |this, cx| {
                        // Ignore a result for a popup that was closed or
                        // replaced by another search meanwhile.
                        let Some(popup) = this.pasta.as_mut() else {
                            return;
                        };
                        if popup.query != query {
                            return;
                        }
                        popup.loading = false;
                        match result {
                            Ok(items) => popup.items = items,
                            Err(e) => popup.error = Some(e),
                        }
                        this.changed(cx);
                    });
                }
            });
        })
        .detach();
    }

    fn close_pasta(&mut self, cx: &mut Context<Self>) {
        self.pasta = None;
        self.changed(cx);
    }

    /// Replaces every emote-named word and every `@name` mention in the
    /// message box with inline tokens, so pasted text renders its emote names
    /// as images and its mentions in the user's chat colour. Existing tokens
    /// (and words overlapping them) are left alone.
    fn tokenize_emotes(
        &self,
        input: &Entity<TextareaState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use gpui_kit::component::input::InlineToken;
        let text = input.read(cx).value().to_string();
        // (range, token): emote names, `@name` mentions, emoji shortcodes and
        // raw unicode emoji. Emoji shortcodes are replaced by their glyph
        // text, so ranges are applied back-to-front (later replacements can
        // change the length of the text before them).
        let mut tokens: Vec<(std::ops::Range<usize>, InlineToken)> = Vec::new();
        if let Some(tab) = self.tabs.get(self.active) {
            let registry = &tab.read(cx).registry;
            for (range, word) in
                crate::autocomplete::emote_words(&text, &|w| registry.by_name.contains_key(w))
            {
                tokens.push((range, InlineToken::new(word.to_string(), word.to_string())));
            }
        }
        for (range, name) in crate::autocomplete::mention_words(&text) {
            tokens.push((
                range,
                InlineToken::new(format!("mention:{name}"), format!("@{name}")),
            ));
        }
        // Emoji: `:shortcode:` tokens become their (toned) glyph text, raw
        // emoji keep their glyph text.
        let tone = crate::config::settings().emoji_tone;
        for (range, emoji) in crate::emoji::find_shortcodes(&text) {
            let glyph = crate::emoji::resolve_glyph(emoji, tone);
            tokens.push((
                range,
                InlineToken::new(format!("emoji:{}", emoji.code), glyph),
            ));
        }
        for (range, emoji, raw_tone) in crate::emoji::find_raw(&text) {
            let original_text = text[range.clone()].to_string();
            let tone_applied = if raw_tone == 0 { tone } else { raw_tone };
            // A base-form raw emoji takes the configured tone (so the text
            // sent carries it); an explicit tone in the text stays as is.
            let token_text = if tone_applied != raw_tone {
                crate::emoji::resolve_glyph(emoji, tone_applied)
            } else {
                original_text
            };
            tokens.push((
                range,
                InlineToken::new(format!("emoji:{}:{tone_applied}", emoji.code), token_text),
            ));
        }
        if tokens.is_empty() {
            return;
        }
        let selection = input.read(cx).selected_range();
        let existing: Vec<std::ops::Range<usize>> = input
            .read(cx)
            .tokens()
            .iter()
            .map(|span| span.range())
            .collect();
        // Apply back-to-front so a replacement that changes the text length
        // does not shift the ranges still to be replaced.
        tokens.sort_by_key(|(range, _)| std::cmp::Reverse(range.start));
        let original = text.clone();
        let mut changed = false;
        let mut new_selection = selection;
        for (range, token) in tokens {
            let overlaps = existing
                .iter()
                .any(|r| r.start < range.end && range.start < r.end);
            if overlaps {
                continue;
            }
            let delta = token.text().len() as isize - original[range.clone()].len() as isize;
            let old_end = range.end;
            input.update(cx, |input, cx| {
                let _ = input.replace_range_with_token(range, token, window, cx);
            });
            if delta != 0 {
                let shift = |pos: usize| -> usize {
                    if pos >= old_end {
                        (pos as isize + delta).max(0) as usize
                    } else {
                        pos
                    }
                };
                new_selection = shift(new_selection.start)..shift(new_selection.end);
            }
            changed = true;
        }
        if changed {
            input.update(cx, |input, cx| input.set_selected_range(new_selection, cx));
        }
    }

    /// Puts a picked copypasta into the message box (replacing a still-typed
    /// `/pasta ...` command, if any) and closes the popup.
    fn paste_pasta(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.message_input.read(cx).value().to_string();
        let trimmed = current.trim();
        let prefix = if let Some(rest) = trimmed.strip_prefix("/pasta") {
            // The command may still be in the box (Esc closes the popup, the
            // text is cleared on Enter): drop it.
            if rest.is_empty() || rest.starts_with(char::is_whitespace) {
                ""
            } else {
                &current[..]
            }
        } else {
            trimmed
        };
        let value = if prefix.is_empty() {
            text.to_string()
        } else {
            format!("{prefix} {text}")
        };
        self.message_input
            .update(cx, |input, cx| input.set_value(value, window, cx));
        self.pasta = None;
        self.focus_message_input(window, cx);
        self.changed(cx);
    }

    /// Opens the moderation popup at `position` (window coordinates) for the
    /// clicked message. Only moderators and the broadcaster can moderate, so
    /// for anyone else nothing opens.
    fn open_mod_popup(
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
        self.mod_popup = Some(ModPopup {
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
        self.mod_timeout_input = Some(input);
        self.changed(cx);
    }

    /// Applies the custom timeout typed in the moderation popup's field
    /// (a number of seconds or a duration like `10m`).
    fn mod_custom_timeout(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(input) = self.mod_timeout_input.clone() else {
            return;
        };
        let raw = input.read(cx).value().to_string();
        let Some(secs) = crate::command::parse_duration(raw.trim()) else {
            return;
        };
        self.mod_action(ModAction::Timeout(secs), cx);
        self.focus_message_input(window, cx);
    }

    fn close_mod_popup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.mod_popup = None;
        self.mod_timeout_input = None;
        self.focus_message_input(window, cx);
        self.changed(cx);
    }

    /// Runs a moderation action on the message of the open popup by sending
    /// the matching Twitch chat command in the active tab.
    fn mod_action(&mut self, action: ModAction, cx: &mut Context<Self>) {
        let Some(popup) = self.mod_popup.take() else {
            return;
        };
        self.mod_timeout_input = None;
        let Some(tab) = self.tabs.get(self.active).cloned() else {
            return;
        };
        let broadcaster_id = tab.read(cx).broadcaster_id.clone();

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
        let weak = cx.weak_entity();
        cx.spawn(async move |_weak, cx| {
            let _: anyhow::Result<()> = async {
                let broadcaster_id =
                    broadcaster_id.ok_or_else(|| anyhow::anyhow!("channel is not loaded yet"))?;
                let moderator_id = helix
                    .current_user()
                    .await?
                    .ok_or_else(|| anyhow::anyhow!("not signed in"))?
                    .id;
                match action {
                    ModAction::DeleteMessage => {
                        helix
                            .delete_chat_message(&broadcaster_id, &moderator_id, &popup.msg_id)
                            .await
                    }
                    ModAction::Timeout(secs) => {
                        helix
                            .ban_chat_user(
                                &broadcaster_id,
                                &moderator_id,
                                &popup.user_id,
                                Some(secs),
                                None,
                            )
                            .await
                    }
                    ModAction::Ban => {
                        helix
                            .ban_chat_user(
                                &broadcaster_id,
                                &moderator_id,
                                &popup.user_id,
                                None,
                                None,
                            )
                            .await
                    }
                }
            }
            .await;
            cx.update(|cx| {
                if let Some(app) = weak.upgrade() {
                    app.update(cx, |this, _| this.sync_tokens());
                }
            });
        })
        .detach();
        self.changed(cx);
    }

    /// A mention in the archive was clicked: switch to its tab and start
    /// replying to it.
    fn reply_from_archive(
        &mut self,
        channel: String,
        target: ReplyTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(idx) = self.tabs.iter().position(|t| t.read(cx).login == channel) {
            self.select_tab(idx, cx);
        }
        if let Some(tab) = self.tabs.get(self.active).cloned() {
            tab.update(cx, |tab, cx| {
                tab.reply_target = Some(target);
                cx.notify();
            });
        }
        self.archive = None;
        self.focus_message_input(window, cx);
        self.changed(cx);
    }

    /// Records the hovered message row (from the row's hover listener).
    fn set_row_hover(&mut self, tab: EntityId, ix: usize, hovered: bool, cx: &mut Context<Self>) {
        let next = if hovered { Some((tab, ix)) } else { None };
        if hovered {
            if self.hovered_row != next {
                self.hovered_row = next;
                self.changed(cx);
            }
        } else if self.hovered_row == Some((tab, ix)) {
            self.hovered_row = None;
            self.changed(cx);
        }
    }

    /// The render snapshot for `tab`, reusing the cached one when the tab has
    /// not changed since it was built.
    fn snapshot_for(&mut self, tab: &Entity<ChatTab>, cx: &mut Context<Self>) -> Rc<ChatSnapshot> {
        let version = tab.read(cx).version;
        if let Some((id, snapshot)) = &self.snapshot
            && *id == tab.entity_id()
            && snapshot.version == version
        {
            return snapshot.clone();
        }
        let t = tab.read(cx);
        let base = t.line_base;
        let snapshot = Rc::new(ChatSnapshot {
            version,
            rows: Rc::new(
                t.lines
                    .iter()
                    .enumerate()
                    .map(|(ix, line)| {
                        let mut row = LineRow::from(line.clone());
                        row.stream_ix = base + ix;
                        row
                    })
                    .collect(),
            ),
            user_colors: Rc::new(t.user_colors.clone()),
        });
        self.snapshot = Some((tab.entity_id(), snapshot.clone()));
        snapshot
    }

    /// Signs the user out: forgets the tokens/login and reconnects the open
    /// tabs without credentials (read-only).
    fn sign_out(&mut self, cx: &mut Context<Self>) {
        self.config.tokens = None;
        crate::preview::set_helix_auth(oauth::CLIENT_ID, None);
        self.config.login = None;
        self.config.display_name = None;
        self.config.save();
        self.auth_notice = None;
        self.pending_auth = None;
        self.follows = FollowsState {
            generation: self.follows.generation + 1,
            ..Default::default()
        };
        self.follows_popover_open = false;
        self.stop_eventsub(cx);
        self.clear_account_emotes(cx);
        self.reconnect_tabs(cx);
        self.changed(cx);
    }

    fn start_auth(&mut self, cx: &mut Context<Self>) {
        self.account_popover_open = false;
        let pending = PendingAuth::new(oauth::CLIENT_ID.to_string());
        let url = pending.authorize_url();
        let state = pending.state.clone();
        let verifier = pending.verifier.clone();
        let client_id = pending.client_id.clone();
        self.pending_auth = Some(pending);
        self.auth_notice = Some(AuthNotice::Waiting);
        cx.open_url(&url);

        let http = self.http.clone();
        cx.spawn(async move |weak, cx| {
            let pending = PendingAuth {
                state,
                verifier,
                client_id: client_id.clone(),
            };
            let result = smol::unblock(move || oauth::wait_for_code_and_exchange(&pending)).await;
            let result = match result {
                Ok(tokens) => {
                    // Fetch the account login so the IRC connection can
                    // authenticate as this user and send messages.
                    let helix = crate::twitch::Helix::new(
                        client_id.clone(),
                        tokens.access_token.clone(),
                        http.clone(),
                    );
                    let user = helix.current_user().await.ok().flatten();
                    Ok((tokens, user))
                }
                Err(e) => Err(e),
            };
            cx.update(|cx| {
                if let Some(view) = weak.upgrade() {
                    view.update(cx, |this, cx| {
                        match result {
                            Ok((tokens, user)) => {
                                crate::preview::set_helix_auth(
                                    oauth::CLIENT_ID,
                                    Some(tokens.access_token.as_str()),
                                );
                                this.config.tokens = Some(tokens);
                                if let Some(user) = user {
                                    this.config.login = Some(user.login);
                                    this.config.display_name = Some(user.display_name);
                                }
                                this.config.save();
                                this.auth_notice = None;
                                this.pending_auth = None;
                                // Reconnect open tabs with the new credentials
                                // so sending works without reopening them.
                                // EventSub starts in parallel with IRC.
                                this.start_eventsub(cx);
                                // The signed-in account may differ from any
                                // previous one: drop the old account's emotes
                                // and load the new account's.
                                this.clear_account_emotes(cx);
                                this.reconnect_tabs(cx);
                                this.reload_account_emotes(cx);
                            }
                            Err(e) => {
                                // Nothing is listening for that browser tab any more.
                                this.pending_auth = None;
                                this.auth_notice = Some(AuthNotice::Failed(e.to_string()));
                            }
                        }
                        this.changed(cx);
                    });
                }
            });
        })
        .detach();
        self.changed(cx);
    }
}

/// Height of the title bar / tab strip (the window's top strip; also the
/// drag area for moving the window).
const TITLEBAR_HEIGHT: f32 = 34.0;

/// Lets Windows move the window from the title bar: the platform has no
/// `start_window_move` equivalent, it natively drags a window when the caption
/// hit-test (`HTCAPTION`) wins at a point, which gpui wires to an element
/// marked `WindowControlArea::Drag`. Only the title bar's empty space carries
/// it: the hit-test prefers a control area over anything else, so a drag area
/// under the tabs or buttons would turn them into caption clicks.
#[cfg(target_os = "windows")]
pub(crate) fn window_drag_area() -> Div {
    div().window_control_area(WindowControlArea::Drag)
}

#[cfg(not(target_os = "windows"))]
pub(crate) fn window_drag_area() -> Div {
    div()
}

/// A change to the settings presets.
#[derive(Debug, Clone, Copy)]
pub(crate) enum PresetOp {
    Add,
    Select(usize),
    Next,
    Previous,
    Delete(usize),
}

thread_local! {
    /// The chat window's view, which carries out preset operations (it owns
    /// the window geometry and the pin state).
    static CHAT_APP: std::cell::RefCell<Option<gpui_kit::WeakEntity<App>>> =
        const { std::cell::RefCell::new(None) };
}

/// Runs a preset operation once the current update has finished, then brings
/// an open settings window up to date.
pub(crate) fn run_preset_op(cx: &mut gpui_kit::App, op: PresetOp) {
    cx.defer(move |cx| {
        let Some(app) = CHAT_APP.with(|app| app.borrow().as_ref().and_then(|a| a.upgrade())) else {
            return;
        };
        let handle = app.read_with(cx, |this, _| this.window_handle);
        let _ = handle.update(cx, |_, window, cx| {
            app.update(cx, |this, cx| this.apply_preset_op(op, window, cx));
        });
        // After the deferred theme change, which the colour pickers read.
        cx.defer(crate::settings::presets_changed);
    });
}

/// Toggles whether the window floats above all other (non-topmost) windows.
/// gpui has no API for this, so it goes through each platform's native window:
/// macOS sets the NSWindow level, Windows sets WS_EX_TOPMOST, and other
/// platforms (Linux) are a no-op.
#[cfg(target_os = "macos")]
pub(crate) fn set_window_always_on_top(window: &Window, on_top: bool) {
    use objc2::msg_send;
    use raw_window_handle::RawWindowHandle;

    // The window level values from AppKit (NSNormalWindowLevel /
    // NSFloatingWindowLevel).
    const NORMAL_LEVEL: isize = 0;
    const FLOATING_LEVEL: isize = 3;

    let Ok(handle) = raw_window_handle::HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return;
    };
    // SAFETY: `handle.ns_view` is the live GPUIView in this window; asking it
    // for its `window` returns the NSWindow that owns it.
    let level = if on_top { FLOATING_LEVEL } else { NORMAL_LEVEL };
    unsafe {
        let view = handle.ns_view.as_ptr().cast::<objc2::runtime::AnyObject>();
        let ns_window: *mut objc2::runtime::AnyObject = msg_send![view, window];
        if !ns_window.is_null() {
            let () = msg_send![ns_window, setLevel: level];
        }
    }
}

#[cfg(target_os = "windows")]
pub(crate) fn set_window_always_on_top(window: &Window, on_top: bool) {
    use raw_window_handle::RawWindowHandle;
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        HWND_NOTOPMOST, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowPos,
    };

    let Ok(handle) = raw_window_handle::HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return;
    };
    let insert_after = if on_top { HWND_TOPMOST } else { HWND_NOTOPMOST };
    // SAFETY: `handle.hwnd` is this window's live top-level HWND.
    unsafe {
        SetWindowPos(
            handle.hwnd.get() as HWND,
            insert_after,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub(crate) fn set_window_always_on_top(_window: &Window, _on_top: bool) {}

/// The window's caption buttons — minimize, maximize/restore and close — as
/// drawn at the end of a title bar on the platforms where the window hides
/// the system title bar (Windows, Linux with client-side decorations):
/// without them a window with a transparent title bar has no way to close.
/// On Windows the platform reads `WindowControlArea::{Min, Max, Close}` and
/// handles the click itself (the native caption hit-test); elsewhere the
/// button acts on the window directly. macOS keeps its traffic lights, so
/// the buttons are not drawn there.
#[derive(Clone, Copy, IntoElement)]
pub(crate) struct WindowCaptionButtons;

impl WindowCaptionButtons {
    /// Whether this platform draws the caption buttons at all.
    fn visible(window: &Window) -> bool {
        if cfg!(target_os = "macos") {
            false
        } else if cfg!(target_os = "linux") {
            matches!(window.window_decorations(), Decorations::Client { .. })
        } else {
            true
        }
    }
}

// Width of the caption-button overlay drawn at the top-right of the main
// window, measured as it is painted. The title bars inside the cached body
// reserve this much room on their right edge. Zero when the platform hides
// the buttons (macOS traffic lights, Linux server-side decorations).
thread_local! {
    static WINDOW_CAPTION_INSET: std::cell::Cell<f32> = const { std::cell::Cell::new(0.0) };
}

impl RenderOnce for WindowCaptionButtons {
    fn render(self, window: &mut Window, cx: &mut gpui_kit::App) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors;
        let mut buttons: Vec<Stateful<Div>> = Vec::new();
        // macOS draws its traffic lights; elsewhere the window hides the
        // system title bar. On Linux the window manager may still draw its
        // own (server-side decorations, e.g. without a compositor), in which
        // case our buttons would double it up.
        if !Self::visible(window) {
            return div().into_any_element();
        }
        let normal = CaptionColors {
            fg: colors.secondary_foreground,
            hover_bg: colors.secondary_hover,
            active_bg: colors.secondary_active,
        };
        if window.window_controls().minimize {
            buttons.push(caption_button(
                "window-minimize",
                "Minimize",
                WindowControlArea::Min,
                gpui_kit::assets::IconName::WindowMinimize,
                normal,
                |window, _cx| window.minimize_window(),
            ));
        }
        if window.window_controls().maximize {
            let icon = if window.is_maximized() {
                gpui_kit::assets::IconName::WindowRestore
            } else {
                gpui_kit::assets::IconName::WindowMaximize
            };
            buttons.push(caption_button(
                "window-maximize",
                "Maximize",
                WindowControlArea::Max,
                icon,
                normal,
                |window, _cx| window.zoom_window(),
            ));
        }
        buttons.push(caption_button(
            "window-close",
            "Close",
            WindowControlArea::Close,
            gpui_kit::assets::IconName::WindowClose,
            CaptionColors {
                fg: colors.danger_foreground,
                hover_bg: colors.danger,
                active_bg: colors.danger_active,
            },
            |window, _cx| window.remove_window(),
        ));
        h_flex()
            .h_full()
            .flex_shrink_0()
            .children(buttons)
            .into_any_element()
    }
}

/// Foreground, hover and active colours of one caption button.
#[derive(Clone, Copy)]
struct CaptionColors {
    fg: Hsla,
    hover_bg: Hsla,
    active_bg: Hsla,
}

/// One caption button: a square matching the title bar's height, with the
/// hover/active colours of the platform's own caption buttons.
fn caption_button(
    id: &'static str,
    label: &'static str,
    area: WindowControlArea,
    icon: gpui_kit::assets::IconName,
    colors: CaptionColors,
    on_click: impl Fn(&mut Window, &mut gpui_kit::App) + 'static,
) -> Stateful<Div> {
    let CaptionColors {
        fg,
        hover_bg,
        active_bg,
    } = colors;
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label)
        .flex()
        .w(px(TITLEBAR_HEIGHT))
        .h_full()
        .flex_shrink_0()
        .justify_center()
        .items_center()
        .hover(|style| style.bg(hover_bg).text_color(fg))
        .active(|style| style.bg(active_bg).text_color(fg))
        // On Windows the platform handles the click from the caption hit-test
        // (WM_NCLBUTTONDOWN/UP): the press must reach DefWindowProc, so the
        // button must not consume it.
        .when(cfg!(target_os = "windows"), |el| {
            el.window_control_area(area)
        })
        // Elsewhere (Linux client decorations) it is an ordinary button: take
        // the press so the title bar does not start moving the window from
        // under it.
        .when(cfg!(target_os = "linux"), |el| {
            el.on_mouse_down(MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                on_click(window, cx);
            })
        })
        .child(gpui_kit::component::Icon::new(icon).small())
}

/// The payload carried while a tab is dragged along the strip: the dragged
/// tab's entity id (and its label, for the drag preview).
#[derive(Clone)]
struct DraggedTab {
    id: EntityId,
    label: SharedString,
}

/// The preview that follows the cursor while a tab is dragged.
struct TabDragPreview {
    label: SharedString,
}

impl Render for TabDragPreview {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .items_center()
            .h(px(30.0))
            .px_3()
            .rounded_t(cx.theme().radius)
            .border_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().tokens.tab_active)
            .text_color(cx.theme().tab_active_foreground)
            .opacity(0.8)
            .child(self.label.clone())
    }
}

/// The cached view holding the window content: title bar, chat panel and
/// composer. GPUI reuses a cached view's last layout and paint while the view
/// is not notified, so an animation tick (which only notifies
/// [`EmoteOverlay`]) does not re-render, re-lay-out or repaint the chat rows.
///
/// It is notified when App state changes (`App::changed`) and observes the
/// entities it shows directly (the channel tabs, the theme revision, the
/// message input and the nick list).
pub struct AppBody {
    app: WeakEntity<App>,
    /// The tabs currently observed for changes (new messages, live state).
    observed_tabs: Vec<EntityId>,
    /// Subscriptions keeping the observed tabs (and their scrollers) wired to
    /// this view.
    tab_subscriptions: Vec<Subscription>,
}

thread_local! {
    /// The cached chat-body view showing the window's content (registered on
    /// every render). Image downloads notify it directly instead of refreshing
    /// the whole window, which would rebuild it and its hover listeners.
    static BODY_VIEW: std::cell::Cell<Option<gpui_kit::EntityId>> =
        const { std::cell::Cell::new(None) };
}

/// Notifies the cached chat-body view (if any) so it repaints after an image
/// download, without refreshing the whole window.
pub fn notify_body_view(cx: &mut gpui_kit::App) {
    if let Some(view) = BODY_VIEW.with(|v| v.get()) {
        cx.notify(view);
    }
}

impl AppBody {
    fn new(
        app: WeakEntity<App>,
        message_input: Entity<TextareaState>,
        nick_list: Entity<ListState<NickDelegate<TextareaMode>>>,
        cx: &mut Context<Self>,
    ) -> Self {
        // The input's and the nick list's own notifications (typing, the
        // autocomplete list) repaint the body.
        cx.observe(&message_input, |_, _, cx| cx.notify()).detach();
        cx.observe(&nick_list, |_, _, cx| cx.notify()).detach();
        // Theme changes repaint the body.
        crate::theme::register_view(cx);
        Self {
            app,
            observed_tabs: Vec::new(),
            tab_subscriptions: Vec::new(),
        }
    }

    /// (Re)wires the observation of the App's tabs: a tab notifies when a new
    /// message arrives or its live state changes, and its scroller when the
    /// list is reset/remapped.
    fn observe_tabs(&mut self, tabs: Vec<Entity<ChatTab>>, cx: &mut Context<Self>) {
        let ids: Vec<EntityId> = tabs.iter().map(|tab| tab.entity_id()).collect();
        if ids == self.observed_tabs {
            return;
        }
        self.tab_subscriptions.clear();
        for tab in &tabs {
            self.tab_subscriptions
                .push(cx.observe(tab, |_, _, cx| cx.notify()));
            let scroller = tab.read(cx).scroller.clone();
            self.tab_subscriptions
                .push(cx.observe(&scroller, |_, _, cx| cx.notify()));
        }
        self.observed_tabs = ids;
    }
}

impl Render for AppBody {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        BODY_VIEW.with(|v| v.set(Some(window.current_view())));
        let Some(app) = self.app.upgrade() else {
            return div().size_full().into_any_element();
        };
        let tabs = app.read(cx).tabs.clone();
        self.observe_tabs(tabs, cx);
        // A fresh body render pass: the lines painted in it re-register their
        // animated emote atoms for the overlay.
        crate::chatline::begin_emote_pass();
        // Once this frame has painted (its prepaint re-noted every visible
        // image), drop decoded images that have not been referenced for a
        // while: keeps the asset cache bounded to roughly what is on screen.
        cx.defer(crate::image_cache::evict_unseen_images);
        app.update(cx, |app, app_cx| app.render_body(window, app_cx))
            .into_any_element()
    }
}

/// The uncached view painted above the cached [`AppBody`]: it repaints the
/// animated emote atoms registered by the chat lines inside the body, paced
/// by the animation clock. The animation tick notifies this view, not the
/// body, so only the overlay re-renders.
pub struct EmoteOverlay;

impl Render for EmoteOverlay {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The emote/emoji hover tooltip card (chat lines, the message box and
        // the emote panel). It is a deferred draw one priority step above the
        // popups (the emote panel among them), so it draws over the panel,
        // which would otherwise cover a cell's tooltip. Animation ticks notify
        // this view (not the App view), so the preview keeps animating.
        let tooltip: AnyElement =
            match crate::emote_tip::visible(window.viewport_size(), window, cx) {
                Some(card) => deferred(card)
                    .with_priority(gpui_kit::base::POPUP_PRIORITY + 1)
                    .into_any_element(),
                None => div().into_any_element(),
            };
        div()
            .absolute()
            .inset_0()
            .child(canvas(
                |_, _, _| {},
                |_bounds, (), window, cx| {
                    crate::chatline::paint_registered_emotes(window, cx);
                },
            ))
            .child(tooltip)
    }
}

impl App {
    /// Notifies the views showing App state: the cached content view and, in
    /// turn (as its ancestor), App itself.
    fn changed(&mut self, cx: &mut Context<Self>) {
        if let Some(body) = &self.body {
            body.update(cx, |_, cx| cx.notify());
        } else {
            cx.notify();
        }
    }

    /// The cached content view, created on first use.
    fn body_entity(&mut self, cx: &mut Context<Self>) -> Entity<AppBody> {
        if let Some(body) = &self.body {
            return body.clone();
        }
        let weak = cx.weak_entity();
        let message_input = self.message_input.clone();
        let nick_list = self.nick_list.clone();
        let body = cx.new(|cx| AppBody::new(weak, message_input, nick_list, cx));
        self.body = Some(body.clone());
        body
    }

    /// The emote overlay view, created on first use.
    fn emote_overlay_entity(&mut self, cx: &mut Context<Self>) -> Entity<EmoteOverlay> {
        if let Some(overlay) = &self.emote_overlay {
            return overlay.clone();
        }
        let overlay = cx.new(|_| EmoteOverlay);
        self.emote_overlay = Some(overlay.clone());
        overlay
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
        if self.emote_panel_open || crate::image_cache::has_panel_images() {
            cx.defer(crate::image_cache::evict_unseen_panel_images);
            // Scrolling stops between pages and only static emotes may be on
            // screen (no animation ticks), so schedule a follow-up pass for
            // when the keep-alive window of the pages scrolled away expires.
            // (This also runs after the panel is closed, until the images it
            // loaded have all expired.)
            crate::image_cache::arm_eviction(cx);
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
                        let mut settings = config::settings();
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
    /// Renders the window content (title bar, chat panel, composer) without
    /// the popups: the content of the cached [`AppBody`] view. Popups and the
    /// emote overlay are drawn over it by [`App::render`].
    fn render_body(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let colors = theme.colors;

        if self.active >= self.tabs.len() {
            self.active = self.tabs.len().saturating_sub(1);
        }

        // The top strip (the tab bar when it is at the top, or the window's
        // title bar when the tabs live on a side) is the window's drag area:
        // dragging its background moves the window; double-clicking it does
        // the title bar's zoom/restore. Controls (tabs, buttons) consume
        // their press first (`default_prevented`). The strip's height is
        // measured each frame: 34 for the compact bar, more when the tabs
        // wrap onto several rows.
        let position = config::settings().tab_bar_position;
        let side = match position.as_str() {
            "left" => Some(true),
            "right" => Some(false),
            _ => None,
        };

        let body: AnyElement = if let Some(tab_entity) = self.tabs.get(self.active).cloned() {
            self.render_chat_panel(&tab_entity, window, cx)
        } else if self.config.tokens.is_none() {
            // First launch (not signed in): a centred Sign in button.
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    Button::new("empty-sign-in")
                        .primary()
                        .label("Sign in")
                        .on_click(cx.listener(|this, _, _window, cx| {
                            this.account_popover_open = false;
                            this.start_auth(cx);
                        })),
                )
                .into_any_element()
        } else {
            // Signed in, no tabs: a centred "Add a channel" prompt that opens
            // the add-channel dialog.
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .id("empty-add-channel")
                        .cursor_pointer()
                        .text_color(colors.muted_foreground)
                        .hover(|el| el.text_color(colors.foreground))
                        .child("Add a channel")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_new_channel_dialog(window, cx);
                        })),
                )
                .into_any_element()
        };

        // With no channel open there is no chat to hold the status bar, but
        // signing in still has to report there.
        let body = match &self.auth_notice {
            Some(notice) if self.tabs.is_empty() => {
                let rows = vec![auth_status_row(notice)];
                v_flex()
                    .size_full()
                    .child(div().flex_1().min_h_0().child(body))
                    .children(render_status_bar(rows, colors, cx))
                    .into_any_element()
            }
            _ => body,
        };

        let content: AnyElement = match side {
            // Tabs on a side: a slim title bar on top (traffic lights, drag
            // area, app controls), then the vertical tab strip beside the
            // chat body.
            Some(left) => {
                let topbar = self.render_topbar(cx);
                let strip = self.render_side_tabs(cx);
                let main = if left {
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .child(strip)
                        .child(div().flex_1().min_w_0().h_full().child(body))
                } else {
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .child(div().flex_1().min_w_0().h_full().child(body))
                        .child(strip)
                };
                v_flex()
                    .size_full()
                    .child(topbar)
                    .child(main)
                    .into_any_element()
            }
            // Top: the tab strip doubles as the title bar.
            None => {
                // The title bar grows when the tabs wrap onto several rows;
                // the chat body takes the remaining height (its own root is
                // `size_full()`, so constrain it with `flex_1` + `min_h_0` or
                // it would overlap the taller bar).
                let titlebar = self.render_titlebar(cx);
                v_flex()
                    .size_full()
                    .child(titlebar)
                    .child(div().flex_1().min_h_0().w_full().child(body))
                    .into_any_element()
            }
        };
        content
    }
}

impl App {
    /// The title bar / tab strip: a leading space for the macOS traffic
    /// lights, the channel tabs (a `TabBar`), and the trailing app controls
    /// (account, archive, add channel).
    fn render_titlebar(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if config::settings().tab_bar_position == "top_wrapped" {
            return self.render_wrapped_titlebar(cx);
        }
        let colors = cx.theme().colors;
        let active = self.active;
        let hovered = self.hovered_tab;
        if self.tab_spans.borrow().len() != self.tabs.len() {
            self.tab_spans
                .borrow_mut()
                .resize(self.tabs.len(), (0.0, 0.0));
        }
        let spans = self.tab_spans.clone();
        let mut tabs: Vec<Tab> = Vec::new();
        for (i, tab) in self.tabs.iter().enumerate() {
            let (login, mentioned, live) = {
                let t = tab.read(cx);
                (t.login.clone(), t.unread_mentions && i != active, t.live)
            };
            let tab_entity = tab.entity_id();
            let label: SharedString = login.clone().into();
            let live_dot = live.then(live_dot);
            // TabBar tabs can't carry their own hover handler, and the bar's
            // shared `tab-bar` group would light up every tab at once. Each
            // tab plants two zero-size canvases — one in its prefix, one in
            // its suffix — that record its horizontal span; a mouse-move
            // handler on the bar picks the tab under the pointer. The close
            // button is an absolute overlay on the tab's right edge (the tab
            // renders `relative()`), so it takes no layout space and the
            // tabs don't shift on hover.
            let left = spans.clone();
            let right = spans.clone();
            let mention_color = crate::theme::tab_mention_color(colors);
            tabs.push(
                Tab::new()
                    .prefix(div().flex().items_center().gap_1().child(canvas(
                        move |bounds, _, _| {
                            left.borrow_mut()[i].0 = f32::from(bounds.origin.x);
                        },
                        |_, _, _, _| {},
                    )))
                    .when(mentioned, |this| {
                        // Unread mention: the label is drawn in the mention
                        // colour instead of a badge dot.
                        this.child(div().text_color(mention_color).child(login.clone()))
                    })
                    .when(!mentioned, |this| this.label(login))
                    .suffix(
                        div()
                            .relative()
                            // Fill the tab's height (`Segmented` default size is
                            // 2rem) so the live dot's `top_0`/`right_0` anchor
                            // to the tab's outer top-right corner (the library
                            // wraps the suffix in a plain, unsized div).
                            .h(rems(2.0))
                            .child(canvas(
                                move |bounds, _, _| {
                                    right.borrow_mut()[i].1 =
                                        f32::from(bounds.origin.x) + f32::from(bounds.size.width);
                                },
                                |_, _, _, _| {},
                            ))
                            .when_some(live_dot, |el, dot| {
                                // Live dot: top-right corner, overlaying (not
                                // taking layout space in) the tab.
                                el.child(div().absolute().top(px(8.)).right(px(5.)).child(dot))
                            })
                            .when(hovered == Some(i), |el| {
                                el.child(
                                    div()
                                        .absolute()
                                        .top_0()
                                        .right_0()
                                        .bottom_0()
                                        .flex()
                                        .items_center()
                                        .child(
                                            Button::new(("close-tab", i))
                                                .ghost()
                                                .xsmall()
                                                .icon(gpui_kit::component::Icon::new(
                                                    gpui_kit::assets::IconName::Close,
                                                ))
                                                .tooltip("Close tab")
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        // Don't select the tab as well.
                                                        cx.stop_propagation();
                                                        this.close_tab(i, cx);
                                                        this.focus_message_input(window, cx);
                                                    },
                                                )),
                                        ),
                                )
                            }),
                    )
                    // Drag a tab along the strip to reorder it.
                    .on_drag(
                        DraggedTab {
                            id: tab_entity,
                            label,
                        },
                        |drag: &DraggedTab, _offset, _window, cx| {
                            let label = drag.label.clone();
                            cx.new(|_| TabDragPreview { label })
                        },
                    )
                    // Dropping a dragged tab on this one moves it to this
                    // tab's place in the strip.
                    .drag_over::<DraggedTab>(|style, _, _, cx| {
                        style
                            .bg(cx.theme().tokens.tab_active)
                            .border_color(cx.theme().drag_border)
                    })
                    .on_drop(cx.listener(move |this, drag: &DraggedTab, _window, cx| {
                        if let Some(from) = this.tabs.iter().position(|t| t.entity_id() == drag.id)
                        {
                            this.move_tab(from, i, cx);
                        }
                    })),
            );
        }

        let height = self.titlebar_height.clone();
        let move_spans = self.tab_spans.clone();
        h_flex()
            .id("titlebar")
            .w_full()
            .h(px(TITLEBAR_HEIGHT))
            .items_center()
            .gap_2()
            .bg(colors.tab_bar)
            .on_prepaint(move |bounds, _, _| {
                height.set(f32::from(bounds.size.height));
            })
            // Room for the macOS traffic lights, which float over the top of
            // the content (transparent title bar).
            .when(cfg!(target_os = "macos"), |el| el.pl(px(80.0)))
            .child(
                div().flex_1().min_w_0().h_full().child(
                    h_flex()
                        .id("tab-strip")
                        .items_end()
                        .h_full()
                        .w_full()
                        .child(
                            div().flex_1().min_w_0().child(
                                TabBar::new("channel-tabs")
                                    //.folder()
                                    //.pill()
                                    .segmented()
                                    .selected_index(active)
                                    .children(tabs)
                                    // The (empty) suffix makes the bar lay
                                    // out its `last_empty_space` after the
                                    // tabs — the drop zone that takes a
                                    // dragged tab to the end of the strip.
                                    .suffix(div())
                                    .last_empty_space(
                                        window_drag_area()
                                            .id("tab-strip-tail")
                                            .self_stretch()
                                            .flex_grow_1()
                                            .min_w_16()
                                            .on_drop(cx.listener(
                                                |this, drag: &DraggedTab, _window, cx| {
                                                    if let Some(from) = this
                                                        .tabs
                                                        .iter()
                                                        .position(|t| t.entity_id() == drag.id)
                                                    {
                                                        let to = this.tabs.len().saturating_sub(1);
                                                        this.move_tab(from, to, cx);
                                                    }
                                                },
                                            )),
                                    )
                                    .on_click(cx.listener(|this, ix: &usize, window, cx| {
                                        // Double clicking a tab selects it and
                                        // opens its Twitch page; it does not
                                        // zoom the window.
                                        window.prevent_default();
                                        // The tab bar also reports clicks on a
                                        // tab's close button; the tab may
                                        // already be gone by now.
                                        this.click_tab(*ix, window, cx);
                                    })),
                            ),
                        ),
                ),
            )
            .child(
                h_flex()
                    .h_full()
                    .items_center()
                    .gap_1()
                    .pl(px(8.0))
                    .pr(px(4.0))
                    // Leave room for the caption buttons, which the window
                    // draws over the title bar (see `App::render`).
                    .when(self.caption_buttons_inset() > 0., |el| {
                        el.pr(px(4.0 + self.caption_buttons_inset()))
                    })
                    .child(self.render_title_suffix(cx)),
            )
            // Picks the tab whose recorded span contains the pointer. Leaving
            // the bar is handled on the root (see `on_mouse_move` below): a
            // mouse-move only reaches this handler while the pointer is over
            // the bar.
            .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
                if config::settings().tab_bar_position != "top" {
                    return;
                }
                let x = f32::from(event.position.x);
                let next = move_spans
                    .borrow()
                    .iter()
                    .position(|(l, r)| *r > *l && x >= *l && x <= *r);
                if next != this.hovered_tab {
                    this.hovered_tab = next;
                    this.changed(cx);
                }
            }))
            .into_any_element()
    }

    /// The "Top" (wrapped) title bar: the app controls on the first row, the
    /// channel tabs as wrapping pills below them. Only the pill under the
    /// pointer shows its close button (an absolute overlay, so nothing
    /// shifts). Selection rides on each `Tab`'s own `on_click`; drag/drop
    /// reorders like the compact bar.
    fn render_wrapped_titlebar(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme().colors;
        let active = self.active;
        let hovered = self.hovered_tab;
        let mut row = h_flex()
            .id("tabs-wrap")
            .flex_wrap()
            .items_center()
            .gap_1()
            .w_full()
            .min_w_0();
        for (i, tab) in self.tabs.iter().enumerate() {
            let (login, mentioned, live) = {
                let t = tab.read(cx);
                (t.login.clone(), t.unread_mentions && i != active, t.live)
            };
            let tab_entity = tab.entity_id();
            let label: SharedString = login.clone().into();
            let selected = i == active;
            let mention_color = crate::theme::tab_mention_color(colors);
            // Each pill is its own id'd wrapper so GPUI element ids don't
            // collide across tabs (same trick as the side tab strip). The
            // active look is the same inset rounded fill the TabBar's
            // segmented indicator paints.
            row = row.child(
                h_flex()
                    .id(("wrap-tab", i))
                    .relative()
                    .items_center()
                    .gap_1()
                    .px_1()
                    .rounded_lg()
                    .when(selected, |el| {
                        el.bg(cx.theme().tokens.background).shadow_xs()
                    })
                    .text_color(if selected {
                        colors.tab_active_foreground
                    } else {
                        colors.muted_foreground
                    })
                    .hover(|el| el.text_color(colors.tab_active_foreground))
                    .child(
                        Tab::new()
                            .segmented()
                            .selected(selected)
                            .when(mentioned, |this| {
                                // Unread mention: the label is drawn in the
                                // mention colour instead of a badge dot.
                                this.child(div().text_color(mention_color).child(login.clone()))
                            })
                            .when(!mentioned, |this| this.label(login))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                // Double clicking a tab selects it and opens
                                // its Twitch page; it does not zoom the
                                // window.
                                window.prevent_default();
                                this.click_tab(i, window, cx);
                            }))
                            .on_drag(
                                DraggedTab {
                                    id: tab_entity,
                                    label,
                                },
                                |drag: &DraggedTab, _offset, _window, cx| {
                                    let label = drag.label.clone();
                                    cx.new(|_| TabDragPreview { label })
                                },
                            ),
                    )
                    .when(live, |el| {
                        // Live dot: top-right corner, overlaying the pill.
                        // Offset by the pill's `px_1` padding so the dot sits
                        // on the pill's outer edge, not inside the padding.
                        el.child(
                            div()
                                .absolute()
                                .top(px(-2.0))
                                .right(px(-2.0))
                                .child(live_dot()),
                        )
                    })
                    .when(hovered == Some(i), |el| {
                        el.child(
                            div()
                                .absolute()
                                .top_0()
                                .right_0()
                                .bottom_0()
                                .flex()
                                .items_center()
                                .child(
                                    Button::new(("close-tab-wrap", i))
                                        .ghost()
                                        .xsmall()
                                        .icon(gpui_kit::component::Icon::new(
                                            gpui_kit::assets::IconName::Close,
                                        ))
                                        .tooltip("Close tab")
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            cx.stop_propagation();
                                            this.close_tab(i, cx);
                                            this.focus_message_input(window, cx);
                                        })),
                                ),
                        )
                    })
                    .drag_over::<DraggedTab>(|style, _, _, cx| {
                        style
                            .bg(cx.theme().tokens.tab_active)
                            .border_color(cx.theme().drag_border)
                    })
                    .on_drop(cx.listener(move |this, drag: &DraggedTab, _window, cx| {
                        if let Some(from) = this.tabs.iter().position(|t| t.entity_id() == drag.id)
                        {
                            this.move_tab(from, i, cx);
                        }
                    }))
                    // Per-pill hover (not a whole-bar group): only the pill
                    // under the pointer shows its close button.
                    .on_hover(cx.listener(move |this, hovered, _, cx| {
                        let next = if *hovered { Some(i) } else { None };
                        let changed = match next {
                            Some(ix) => this.hovered_tab != Some(ix),
                            None => this.hovered_tab == Some(i),
                        };
                        if changed {
                            if let Some(ix) = next {
                                this.hovered_tab = Some(ix);
                            } else if this.hovered_tab == Some(i) {
                                this.hovered_tab = None;
                            }
                            this.changed(cx);
                        }
                    })),
            );
        }

        let height = self.titlebar_height.clone();
        h_flex()
            .id("titlebar")
            .w_full()
            .min_h(px(TITLEBAR_HEIGHT))
            // The bar grows with the wrapped rows; the chat body below it
            // takes the rest, so the bar must not be squeezed into the body.
            .flex_shrink_0()
            .items_start()
            .gap_2()
            .bg(colors.tab_bar)
            .on_prepaint(move |bounds, _, _| {
                height.set(f32::from(bounds.size.height).max(TITLEBAR_HEIGHT));
            })
            // No traffic-light inset in wrapped mode: the tab rows use the
            // full width.
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    // First row: the app controls, aligned right (same row
                    // height as the compact title bar).
                    .child(
                        h_flex()
                            .w_full()
                            .h(px(TITLEBAR_HEIGHT))
                            .items_center()
                            .justify_end()
                            .gap_1()
                            .pl(px(8.0))
                            .pr(px(4.0))
                            // Leave room for the caption buttons, which the
                            // window draws over the title bar (see
                            // `App::render`).
                            .when(self.caption_buttons_inset() > 0., |el| {
                                el.pr(px(4.0 + self.caption_buttons_inset()))
                            })
                            // The empty part of the row moves the window.
                            .when(cfg!(target_os = "windows"), |el| {
                                el.child(window_drag_area().flex_1().h_full())
                            })
                            .child(self.render_title_suffix(cx)),
                    )
                    // The wrapping tab pills.
                    .child(div().w_full().px_2().pb_1().child(row)),
            )
            .into_any_element()
    }
}

impl App {
    /// The slim top bar used when the tabs live on a side: room for the
    /// traffic lights and the window drag area, with the app controls on the
    /// right (the tabs are in the side strip).
    fn render_topbar(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme().colors;
        let height = self.titlebar_height.clone();
        h_flex()
            .id("titlebar")
            .w_full()
            .h(px(TITLEBAR_HEIGHT))
            .flex_shrink_0()
            .items_center()
            .bg(colors.tab_bar)
            .on_prepaint(move |bounds, _, _| {
                height.set(f32::from(bounds.size.height));
            })
            .when(cfg!(target_os = "macos"), |el| el.pl(px(80.0)))
            // The empty left side moves the window.
            .child(window_drag_area().flex_1().h_full())
            .child(
                h_flex()
                    .h_full()
                    .items_center()
                    .gap_1()
                    .pl(px(8.0))
                    .pr(px(4.0))
                    // Leave room for the caption buttons, which the window
                    // draws over the top bar (see `App::render`).
                    .when(self.caption_buttons_inset() > 0., |el| {
                        el.pr(px(4.0 + self.caption_buttons_inset()))
                    })
                    .child(self.render_title_suffix(cx)),
            )
            .into_any_element()
    }

    /// The vertical channel tab strip (same tab behaviour as the horizontal
    /// one: click, close button, unread-mention dot, drag to reorder).
    fn render_side_tabs(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme().colors;
        let active = self.active;
        let mut rows: Vec<AnyElement> = Vec::new();
        for (i, tab) in self.tabs.iter().enumerate() {
            let (login, mentioned, live) = {
                let t = tab.read(cx);
                (t.login.clone(), t.unread_mentions && i != active, t.live)
            };
            let tab_entity = tab.entity_id();
            let label: SharedString = login.clone().into();
            let selected = i == active;
            let mention_color = crate::theme::tab_mention_color(colors);
            // The row is its own id'd wrapper so GPUI element ids don't
            // collide across tabs (same trick as the wrapped top strip). It
            // looks like the top tabs: the active row is an inset rounded fill
            // (the segmented indicator's colour) with a subtle shadow, and the
            // close button only shows for the hovered row; the label takes the
            // hover fill and text colour the segmented `Tab` gives it.
            rows.push(
                h_flex()
                    .id(("side-tab", i))
                    .relative()
                    .w_full()
                    .items_center()
                    .gap_1()
                    .px_1()
                    .rounded_lg()
                    .when(selected, |el| {
                        el.bg(cx.theme().tokens.background).shadow_xs()
                    })
                    .text_color(if selected {
                        colors.tab_active_foreground
                    } else {
                        colors.muted_foreground
                    })
                    .hover(|el| el.text_color(colors.tab_active_foreground))
                    .child(
                        // The label keeps the same size as in the top bar and
                        // ellipsizes when the close button slides in on hover.
                        div()
                            .flex_1()
                            .min_w_0()
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .map(|this| {
                                if mentioned {
                                    // Unread mention: the label is drawn in
                                    // the mention colour instead of a badge dot.
                                    this.text_color(mention_color).child(login.clone())
                                } else {
                                    this.child(login)
                                }
                            }),
                    )
                    .when(live, |el| {
                        // Live dot: top-right corner, overlaying the row.
                        // Offset by the row's `px_1` padding so the dot sits
                        // on the row's outer edge, not inside the padding.
                        el.child(
                            div()
                                .absolute()
                                .top(px(-2.0))
                                .right(px(-2.0))
                                .child(live_dot()),
                        )
                    })
                    .when(self.hovered_tab == Some(i), |el| {
                        el.child(
                            Button::new(("close-tab-side", i))
                                .ghost()
                                .xsmall()
                                .icon(gpui_kit::component::Icon::new(
                                    gpui_kit::assets::IconName::Close,
                                ))
                                .tooltip("Close tab")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.close_tab(i, cx);
                                    this.focus_message_input(window, cx);
                                })),
                        )
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        // Double clicking a tab selects it and opens its
                        // Twitch page; it does not zoom the window.
                        window.prevent_default();
                        this.click_tab(i, window, cx);
                    }))
                    .on_drag(
                        DraggedTab {
                            id: tab_entity,
                            label,
                        },
                        |drag: &DraggedTab, _offset, _window, cx| {
                            let label = drag.label.clone();
                            cx.new(|_| TabDragPreview { label })
                        },
                    )
                    .on_hover(cx.listener(move |this, hovered, _, cx| {
                        let next = if *hovered { Some(i) } else { None };
                        let changed = match next {
                            Some(ix) => this.hovered_tab != Some(ix),
                            None => this.hovered_tab == Some(i),
                        };
                        if changed {
                            if let Some(ix) = next {
                                this.hovered_tab = Some(ix);
                            } else if this.hovered_tab == Some(i) {
                                this.hovered_tab = None;
                            }
                            this.changed(cx);
                        }
                    }))
                    .drag_over::<DraggedTab>(|style, _, _, cx| {
                        style
                            .bg(cx.theme().tokens.tab_active)
                            .border_color(cx.theme().drag_border)
                    })
                    .on_drop(cx.listener(move |this, drag: &DraggedTab, _window, cx| {
                        if let Some(from) = this.tabs.iter().position(|t| t.entity_id() == drag.id)
                        {
                            this.move_tab(from, i, cx);
                        }
                    }))
                    .into_any_element(),
            );
        }
        let scroll = self.side_tab_scroll.clone();
        let mut scroll_area = v_flex()
            .id("side-tabs-scroll")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&scroll)
            .gap_1()
            .p_2()
            .children(rows);
        // Drop zone under the last tab: drag a tab there to move it to the end.
        scroll_area = scroll_area.child(
            div()
                .id("side-tab-tail")
                .w_full()
                .min_h(px(24.0))
                .flex_grow_1()
                .on_drop(cx.listener(|this, drag: &DraggedTab, _window, cx| {
                    if let Some(from) = this.tabs.iter().position(|t| t.entity_id() == drag.id) {
                        let to = this.tabs.len().saturating_sub(1);
                        this.move_tab(from, to, cx);
                    }
                })),
        );
        let left = config::settings().tab_bar_position == "left";
        let width = config::settings().side_tab_width;
        // Drag handle on the bar's inner edge (right edge for a left bar, left
        // edge for a right bar) to resize it.
        let handle = div()
            .id("side-tabs-resize")
            .absolute()
            .top_0()
            .bottom_0()
            .when(left, |el| el.right_0())
            .when(!left, |el| el.left_0())
            .w(px(6.0))
            .cursor_col_resize()
            .hover(|el| el.bg(colors.accent.opacity(0.5)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _window, cx| {
                    cx.stop_propagation();
                    this.side_tab_drag = Some((
                        f32::from(event.position.x),
                        config::settings().side_tab_width,
                    ));
                    this.changed(cx);
                }),
            );
        v_flex()
            .id("side-tabs")
            .relative()
            .w(px(width))
            .h_full()
            .flex_shrink_0()
            .bg(colors.tab_bar)
            .when(left, |el| el.border_r_1())
            .when(!left, |el| el.border_l_1())
            .border_color(colors.border)
            .child(scroll_area)
            .child(handle)
            .into_any_element()
    }

    /// The width the caption buttons take out of the title bar's right edge.
    /// The buttons are drawn by the window root as an overlay (see
    /// `App::render`), so the title bars reserve room for them with this.
    fn caption_buttons_inset(&self) -> f32 {
        WINDOW_CAPTION_INSET.with(|inset| inset.get())
    }

    /// Renders the trailing controls of the title bar: the
    /// account menu, the mentions archive toggle and the add-channel button.
    pub fn render_title_suffix(&mut self, cx: &mut Context<Self>) -> AnyElement {
        h_flex()
            .items_center()
            .gap_1()
            .child(self.render_account_menu(cx))
            .child(self.render_follows_menu(cx))
            .child(
                Button::new("mentions-archive")
                    .ghost()
                    .xsmall()
                    .icon(gpui_kit::component::Icon::new(
                        gpui_kit::assets::IconName::Archive,
                    ))
                    .tooltip("Recent mentions")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.toggle_archive(cx);
                        // Focus the chat area so Esc closes the panel (and
                        // typing still goes to chat).
                        if this.archive.is_some() {
                            this.focus_message_input(window, cx);
                        }
                    })),
            )
            .child(
                Button::new("always-on-top")
                    .ghost()
                    .xsmall()
                    .selected(self.always_on_top)
                    .when(self.always_on_top, |this| this.bg(transparent_black()))
                    .icon(gpui_kit::component::Icon::new(if self.always_on_top {
                        gpui_kit::assets::IconName::Pin
                    } else {
                        gpui_kit::assets::IconName::PinOff
                    }))
                    .tooltip(if self.always_on_top {
                        "Unpin window"
                    } else {
                        "Pin window on top"
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.toggle_always_on_top(window, cx);
                    })),
            )
            .child(
                Button::new("open-settings")
                    .ghost()
                    .xsmall()
                    .icon(gpui_kit::component::Icon::new(
                        gpui_kit::assets::IconName::Cog,
                    ))
                    .tooltip("Settings")
                    .on_click(cx.listener(|_, _, _window, cx| {
                        crate::settings::open(cx);
                    })),
            )
            .child(
                Button::new("new-channel")
                    .ghost()
                    .xsmall()
                    .icon(gpui_kit::component::Icon::new(
                        gpui_kit::assets::IconName::Plus,
                    ))
                    .tooltip("Add channel")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_new_channel_dialog(window, cx);
                    })),
            )
            .into_any_element()
    }

    /// The account popover (person icon in the tab bar): a sign-in button
    /// when signed out; the login and a log-out button when signed in.
    fn render_account_menu(&mut self, cx: &mut Context<Self>) -> AnyElement {
        use gpui_kit::component::popover::Popover;
        let colors = cx.theme().colors;
        let logged_in = self.config.tokens.is_some();
        let login = self
            .config
            .display_name
            .clone()
            .or_else(|| self.config.login.clone())
            .unwrap_or_default();
        // A token obtained before scopes were added lacks them until signing
        // in again (moderation needs the extra scopes).
        let needs_reauth = self
            .config
            .tokens
            .as_ref()
            .is_some_and(|t| !oauth::has_required_scopes(&t.scopes));

        let weak_open = cx.weak_entity();
        let weak_sign_in = cx.weak_entity();
        let weak_reauth = cx.weak_entity();
        let weak_sign_out = cx.weak_entity();
        Popover::new("account-popover")
            .anchor(Anchor::TopRight)
            .open(self.account_popover_open)
            .on_open_change(move |open: &bool, _, cx| {
                if let Some(app) = weak_open.upgrade() {
                    app.update(cx, |this, cx| {
                        this.account_popover_open = *open;
                        this.changed(cx);
                    });
                }
            })
            .trigger(
                Button::new("account")
                    .ghost()
                    .xsmall()
                    .icon(gpui_kit::component::Icon::new(
                        gpui_kit::assets::IconName::User,
                    ))
                    .tooltip("Account"),
            )
            .child(
                v_flex()
                    .gap_2()
                    .min_w(px(180.0))
                    .when(!logged_in, |el| {
                        el.child(Button::new("sign-in").primary().label("Sign in").on_click(
                            move |_, _, cx| {
                                if let Some(app) = weak_sign_in.upgrade() {
                                    app.update(cx, |this, cx| {
                                        this.account_popover_open = false;
                                        this.start_auth(cx);
                                    });
                                }
                            },
                        ))
                    })
                    .when(logged_in, |el| {
                        el.child(div().text_sm().child(if login.is_empty() {
                            "Signed in".to_string()
                        } else {
                            format!("Signed in as {login}")
                        }))
                        .when(needs_reauth, |el| {
                            el.child(
                                div()
                                    .text_xs()
                                    .text_color(colors.muted_foreground)
                                    .child("Sign in again to grant moderation permissions"),
                            )
                            .child(
                                Button::new("reauth")
                                    .xsmall()
                                    .label("Re-authorize")
                                    .on_click(move |_, _, cx| {
                                        if let Some(app) = weak_reauth.upgrade() {
                                            app.update(cx, |this, cx| {
                                                this.account_popover_open = false;
                                                this.start_auth(cx);
                                            });
                                        }
                                    }),
                            )
                        })
                        .child(
                            Button::new("sign-out").xsmall().label("Log out").on_click(
                                move |_, _, cx| {
                                    if let Some(app) = weak_sign_out.upgrade() {
                                        app.update(cx, |this, cx| {
                                            this.account_popover_open = false;
                                            this.sign_out(cx);
                                        });
                                    }
                                },
                            ),
                        )
                    }),
            )
            .into_any_element()
    }

    /// The followed-live-channels popover (heart icon in the tab bar). Needs a
    /// signed-in user; the list is only refetched when it is older than
    /// [`FOLLOWS_FRESH`], not on every open.
    fn render_follows_menu(&mut self, cx: &mut Context<Self>) -> AnyElement {
        use gpui_kit::component::popover::Popover;
        let colors = cx.theme().colors;
        let logged_in = self.config.tokens.is_some();

        let weak_open = cx.weak_entity();
        let weak_more = cx.weak_entity();
        let scroll = self
            .follows
            .scroll
            .get_or_insert_with(gpui_kit::ScrollHandle::new)
            .clone();
        // Fetch the next page once the list is scrolled close to the bottom
        // (re-armed as new pages arrive). Not done while a page is in flight;
        // the completion re-renders and re-arms this check.
        let has_more = self.follows.cursor.is_some();
        if has_more && !self.follows.loading_more && !self.follows.loading {
            let scroll_obs = scroll.clone();
            let weak_app = cx.weak_entity();
            cx.defer(move |cx| {
                let Some(app) = weak_app.upgrade() else {
                    return;
                };
                let max_y = scroll_obs.max_offset().y;
                let near_bottom = max_y > px(0.0) && max_y - scroll_obs.offset().y < px(160.0);
                if near_bottom {
                    app.update(cx, |this, cx| {
                        if !this.follows.loading_more {
                            this.load_follows_page(cx);
                        }
                    });
                }
            });
        }

        let mut list = v_flex().id("follows-list").flex_1().min_h_0();
        let body: AnyElement = if self.follows.loading && self.follows.streams.is_empty() {
            div()
                .px_3()
                .py_3()
                .text_sm()
                .text_color(colors.muted_foreground)
                .child("Loading…")
                .into_any_element()
        } else if let Some(err) = &self.follows.error {
            div()
                .px_3()
                .py_3()
                .text_sm()
                .text_color(colors.danger)
                .child(err.clone())
                .into_any_element()
        } else if self.follows.streams.is_empty() {
            div()
                .px_3()
                .py_3()
                .text_sm()
                .text_color(colors.muted_foreground)
                .child("No followed channels are live.")
                .into_any_element()
        } else {
            for (ix, stream) in self.follows.streams.iter().enumerate() {
                let thumb = stream
                    .thumbnail_url
                    .replace("{width}", "320")
                    .replace("{height}", "180");
                let url = format!("https://www.twitch.tv/{}", stream.user_login);
                let login = stream.user_login.clone();
                let tip = stream.title.clone();
                let weak_app = cx.weak_entity();
                list = list.child(
                    h_flex()
                        .id(("followed-stream", ix))
                        .cursor_pointer()
                        .hover(|s| s.bg(colors.border))
                        .gap_2()
                        .px_3()
                        .py_2()
                        .items_start()
                        .border_b_1()
                        .border_color(colors.border)
                        .tooltip(move |window, cx| {
                            let max = f32::from(window.viewport_size().width) - 48.0;
                            let tip = tip.clone();
                            gpui_kit::component::tooltip::Tooltip::element(move |_, cx| {
                                div()
                                    .max_w(px(max.max(120.0)))
                                    .text_sm()
                                    .font_weight(gpui_kit::FontWeight::NORMAL)
                                    .text_color(cx.theme().popover_foreground)
                                    .child(tip.clone())
                            })
                            .build(window, cx)
                        })
                        .tooltip_show_delay(std::time::Duration::from_millis(1000))
                        .on_click(move |event: &ClickEvent, window, cx| {
                            // Shift+click opens the streamer in a new tab instead
                            // of in the browser.
                            if event.modifiers().shift {
                                if let Some(app) = weak_app.upgrade() {
                                    app.update(cx, |this, cx| {
                                        this.add_tab(login.clone(), window, cx);
                                    });
                                }
                            } else {
                                cx.open_url(&url);
                            }
                        })
                        .child(
                            gpui::img(crate::image_cache::image_source(&thumb, cx))
                                .w(px(128.0))
                                .h(px(72.0))
                                .flex_none()
                                .object_fit(gpui_kit::ObjectFit::Cover),
                        )
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_0p5()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(gpui_kit::FontWeight::BOLD)
                                        .text_color(colors.foreground)
                                        .child(stream.user_name.clone()),
                                )
                                .child(
                                    div()
                                        .text_sm()
                                        .text_color(colors.foreground)
                                        .truncate()
                                        .child(stream.title.clone()),
                                )
                                .child(div().text_xs().text_color(colors.muted_foreground).child(
                                    format!(
                                        "{} · {} viewers",
                                        stream.game_name, stream.viewer_count
                                    ),
                                )),
                        ),
                );
            }
            if self.follows.loading_more {
                list = list.child(
                    div()
                        .px_3()
                        .py_2()
                        .text_xs()
                        .text_color(colors.muted_foreground)
                        .child("Loading more…"),
                );
            }
            div()
                .id("follows-scroll")
                .flex_1()
                .min_h_0()
                .max_h(px(420.0))
                .overflow_y_scroll()
                .track_scroll(&scroll)
                .child(list)
                .into_any_element()
        };

        Popover::new("follows-popover")
            .anchor(Anchor::TopRight)
            .open(self.follows_popover_open)
            .on_open_change(move |open: &bool, _, cx| {
                if let Some(app) = weak_open.upgrade() {
                    app.update(cx, |this, cx| {
                        this.follows_popover_open = *open;
                        if *open {
                            this.refresh_follows_if_stale(cx);
                        }
                        this.changed(cx);
                    });
                }
            })
            .trigger(
                Button::new("follows")
                    .ghost()
                    .xsmall()
                    .disabled(!logged_in)
                    .icon(gpui_kit::component::Icon::new(
                        gpui_kit::assets::IconName::Heart,
                    ))
                    .tooltip(if logged_in {
                        "Followed channels"
                    } else {
                        "Sign in to see followed channels"
                    }),
            )
            .child(
                v_flex()
                    .gap_2()
                    .w(px(520.0))
                    .max_h(px(420.0))
                    .when(logged_in, |el| {
                        el.child(body)
                            .when(has_more && !self.follows.loading, |el| {
                                el.child(
                                    Button::new("follows-load-more")
                                        .xsmall()
                                        .label("Load more")
                                        .on_click(move |_, _, cx| {
                                            if let Some(app) = weak_more.upgrade() {
                                                app.update(cx, |this, cx| {
                                                    this.load_follows_page(cx)
                                                });
                                            }
                                        }),
                                )
                            })
                    }),
            )
            .into_any_element()
    }

    /// The account's usable Twitch sub emotes, grouped by the login of the
    /// channel that owns them, from the shared account emote store. Used by
    /// the emote panel's "My emotes" tab.
    fn my_sub_emote_groups(&self) -> Vec<(String, Vec<crate::twitch::Emote>)> {
        let account = self.account_emotes.borrow();
        let Some(account) = account.as_deref() else {
            return Vec::new();
        };
        crate::chat::my_sub_emote_groups(&account.mine, &account.mine_logins)
    }

    /// Loads the emote panel's full item list for `tab` (unfiltered; the
    /// search filters it while rendering). Items carry the section they belong
    /// to: the emote source (7TV, FrankerFaceZ, BetterTTV, Twitch) or the name
    /// of the channel whose sub emotes they are; sections follow each other in
    /// that fixed order.
    fn load_emote_panel_items(
        &mut self,
        tab: crate::emote_panel::EmoteTab,
        cx: &mut Context<Self>,
    ) -> Vec<crate::emote_panel::PanelItem> {
        use crate::emote_panel::PanelItem;

        // Adds one section: its emotes sorted by name, each name once.
        // `scope` is the Twitch emote set for Twitch sections (global or a
        // channel), `None` for the third-party sources.
        fn push_section(
            items: &mut Vec<PanelItem>,
            section: &str,
            source: crate::emotes::EmoteSource,
            scope: Option<crate::twitch::TwitchEmoteScope>,
            emotes: impl IntoIterator<Item = (String, String)>,
        ) {
            let mut list: Vec<(String, String)> = emotes.into_iter().collect();
            list.sort_by_key(|(name, _)| name.to_lowercase());
            let mut seen = std::collections::HashSet::new();
            for (name, url) in list {
                if !seen.insert(name.to_lowercase()) {
                    continue;
                }
                items.push(PanelItem {
                    tooltip: Some(crate::emote_tip::EmoteTip::emote_scoped(
                        name.clone(),
                        source,
                        scope.clone(),
                        &url,
                    )),
                    name: name.clone(),
                    image: Some(url),
                    text: name,
                    search: String::new(),
                    section: section.to_string(),
                });
            }
        }
        let third_party = |e: crate::emotes::Emote| (e.name, e.url);
        let twitch_url = |e: &crate::twitch::Emote| {
            (
                e.name.clone(),
                crate::image_cache::animated_url(&e.images.url_2x).into_owned(),
            )
        };

        match tab {
            crate::emote_panel::EmoteTab::Emoji => {
                let settings = crate::config::settings();
                let tone = settings.emoji_tone;
                let style = crate::emoji::Style::from_key(&settings.emoji_style);
                crate::emoji::all()
                    .iter()
                    .map(|e| crate::emote_panel::emoji_item(e, tone, style))
                    .collect()
            }
            crate::emote_panel::EmoteTab::Channel => {
                let Some(tab_entity) = self.tabs.get(self.active) else {
                    return Vec::new();
                };
                let broadcaster_id = {
                    let t = tab_entity.read(cx);
                    t.broadcaster_id
                        .clone()
                        .or_else(|| config::channel_id(&t.login))
                };
                let Some(id) = broadcaster_id else {
                    return Vec::new();
                };
                // Channel-scoped third-party sets: (FFZ, BTTV, 7TV).
                let (ffz, bttv, seven) = crate::chat::channel_emote_sets(&id);
                let mut items = Vec::new();
                use crate::emotes::EmoteSource;
                push_section(
                    &mut items,
                    "7TV",
                    EmoteSource::SevenTv,
                    None,
                    seven.into_iter().map(third_party),
                );
                push_section(
                    &mut items,
                    "FrankerFaceZ",
                    EmoteSource::Ffz,
                    None,
                    ffz.into_iter().map(third_party),
                );
                push_section(
                    &mut items,
                    "BetterTTV",
                    EmoteSource::Bttv,
                    None,
                    bttv.into_iter().map(third_party),
                );
                items
            }
            crate::emote_panel::EmoteTab::Mine => {
                // The account's usable sub emotes across all channels
                // (`/chat/emotes/user`), grouped by the owning channel, the
                // active one first.
                let active_login = self
                    .tabs
                    .get(self.active)
                    .map(|t| t.read(cx).login.to_lowercase());
                let mut groups = self.my_sub_emote_groups();
                groups.sort_by_key(|(login, _)| {
                    (
                        Some(login.to_lowercase()) != active_login,
                        login.to_lowercase(),
                    )
                });
                let mut items = Vec::new();
                for (login, emotes) in groups {
                    push_section(
                        &mut items,
                        &login,
                        crate::emotes::EmoteSource::Twitch,
                        Some(crate::twitch::TwitchEmoteScope::Channel(login.clone())),
                        emotes.iter().map(twitch_url),
                    );
                }
                items
            }
            crate::emote_panel::EmoteTab::Global => {
                let mut items = Vec::new();
                // Twitch's global emotes (from the shared account store).
                if let Some(account) = self.account_emotes.borrow().as_deref() {
                    let global = account.global.clone();
                    push_section(
                        &mut items,
                        "Twitch",
                        crate::emotes::EmoteSource::Twitch,
                        Some(crate::twitch::TwitchEmoteScope::Global),
                        global.iter().map(twitch_url),
                    );
                }
                for (section, file, source) in [
                    (
                        "7TV",
                        "7tv_global.json",
                        crate::emotes::EmoteSource::SevenTv,
                    ),
                    (
                        "FrankerFaceZ",
                        "ffz_global.json",
                        crate::emotes::EmoteSource::Ffz,
                    ),
                    (
                        "BetterTTV",
                        "bttv_global.json",
                        crate::emotes::EmoteSource::Bttv,
                    ),
                ] {
                    push_section(
                        &mut items,
                        section,
                        source,
                        None,
                        crate::emotes::cached_set(file).into_iter().map(third_party),
                    );
                }
                items
            }
        }
    }

    /// Inserts an emote name or emoji into the message box at the cursor (as
    /// an emote token when it names a channel emote), then refocuses it.
    fn pick_emote(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        if text.is_empty() {
            return;
        }
        let is_emote = self
            .tabs
            .get(self.active)
            .is_some_and(|tab| tab.read(cx).registry.by_name.contains_key(text));
        let needs_leading_space = is_emote && !text.starts_with(':') && {
            let input = self.message_input.read(cx);
            let sel = input.selected_range();
            let before = &input.value().to_string()[..sel.start.min(input.value().len())];
            !before.is_empty() && !before.ends_with(char::is_whitespace)
        };
        if is_emote {
            let insert = if needs_leading_space {
                format!(" {text}")
            } else {
                text.to_string()
            };
            self.message_input
                .update(cx, |input, cx| input.replace(insert.clone(), window, cx));
            let input = self.message_input.clone();
            self.tokenize_emotes(&input, window, cx);
        } else {
            self.message_input
                .update(cx, |input, cx| input.replace(text.to_string(), window, cx));
            // A picked emoji glyph becomes an emoji token (drawn as its
            // image), like one typed or completed.
            if !crate::emoji::find_raw(text).is_empty() {
                let input = self.message_input.clone();
                self.tokenize_emotes(&input, window, cx);
            }
        }
        self.focus_message_input(window, cx);
        self.changed(cx);
    }
}
/// The emote panel: the face icon in the message box opens a searchable grid
/// of the channel's emotes, the user's/global emotes and emoji. Drawn as a
/// deferred layer above the emote overlay (like the autocomplete popup),
/// anchored above the message box.
fn render_emote_panel_overlay(
    app: &mut App,
    window: &mut Window,
    colors: gpui_kit::component::theme::ThemeColor,
    cx: &mut Context<App>,
) -> Option<AnyElement> {
    if !app.emote_panel_open {
        // Dropping the key makes the next open reload the list.
        app.emote_items_key = None;
        return None;
    }
    let bounds = app.input_bounds.get();
    let mut created = false;
    if app.emote_search.is_none() {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Search emotes…"));
        cx.subscribe(&input, |this, _, ev: &InputEvent, cx| {
            if let InputEvent::Change = ev {
                // The app is being updated here (`this` is already borrowed),
                // so notify it directly instead of going through `update`.
                this.changed(cx);
            }
        })
        .detach();
        app.emote_search = Some(input);
        created = true;
    }
    if created && let Some(search) = app.emote_search.clone() {
        // Focus the search field as soon as the panel first opens.
        search.update(cx, |input, cx| input.focus(window, cx));
    }
    let search = app.emote_search.clone().unwrap();
    let query = search.read(cx).value().to_string();
    let query_lower = query.trim().to_lowercase();
    let tab = app.emote_tab;
    let settings = crate::config::settings();
    let emoji_style = settings.emoji_style.clone();
    let emoji_tone = settings.emoji_tone;
    let channel = app
        .tabs
        .get(app.active)
        .map(|t| (t.entity_id(), t.read(cx).registry_version));
    let key = channel.map(|(id, version)| (id, version, tab));
    // The emoji tab's items depend on the style and tone too, so refresh
    // them when those settings change (checked on every render).
    let item_key = (
        key,
        emoji_style.clone(),
        emoji_tone,
        crate::emoji::version(),
    );
    if created || app.emote_items_key.as_ref() != Some(&item_key) {
        // Load the list when the channel or panel tab changed (it reads the
        // cached emote sets from disk, so it is not done every frame); the
        // search filters it below.
        app.emote_items = app.load_emote_panel_items(tab, cx);
        app.emote_items_key = Some(item_key);
    }
    // Filter by reference: the panel only needs the items' fields for the
    // cells it renders. Cloning the whole list (strings, tooltips) on every
    // render — including on each scroll and animation tick — was wasteful
    // for a channel's multi-thousand-emote set.
    let items: Vec<&crate::emote_panel::PanelItem> = app
        .emote_items
        .iter()
        .filter(|item| item.matches(&query_lower))
        .collect();
    let scroll = app.emote_scroll.clone();

    let weak_close = cx.weak_entity();
    let on_close: OnCloseFn = std::rc::Rc::new(move |window, cx| {
        if let Some(app) = weak_close.upgrade() {
            app.update(cx, |this, cx| {
                this.close_emote_panel(window, cx);
            });
        }
    });
    let weak_tab = cx.weak_entity();
    let on_tab: crate::emote_panel::OnTabFn = std::rc::Rc::new(move |t, window, cx| {
        if let Some(app) = weak_tab.upgrade() {
            app.update(cx, |this, cx| {
                this.emote_tab = t;
                this.emote_items_key = None;
                this.emote_scroll = gpui_kit::ScrollHandle::new();
                if let Some(search) = this.emote_search.clone() {
                    search.update(cx, |input, cx| {
                        input.set_value(String::new(), window, cx);
                    });
                }
                this.changed(cx);
            });
        }
    });
    let weak_pick = cx.weak_entity();
    let on_pick: OnPickFn = std::rc::Rc::new(move |text, window, cx| {
        if let Some(app) = weak_pick.upgrade() {
            app.update(cx, |this, cx| {
                this.pick_emote(text, window, cx);
            });
        }
    });
    let weak_tone = cx.weak_entity();
    let on_tone: crate::emote_panel::OnToneFn = std::rc::Rc::new(move |tone, _window, cx| {
        if let Some(app) = weak_tone.upgrade() {
            app.update(cx, |this, cx| {
                let mut settings = crate::config::settings();
                settings.emoji_tone = tone;
                crate::config::set_settings(settings.clone());
                let mut config = crate::config::Config::read_file();
                config.settings = settings;
                config.save();
                this.emote_items_key = None;
                this.changed(cx);
            });
        }
    });

    let weak_scroll = cx.weak_entity();
    let on_scroll: crate::emote_panel::OnScrollFn = std::rc::Rc::new(move |_window, cx| {
        // A scroll of the item grid changes which cells are inside the
        // viewport (only those get their image decoded), so re-render.
        if let Some(app) = weak_scroll.upgrade() {
            app.update(cx, |_this, cx| cx.notify());
        }
    });

    let panel = crate::emote_panel::render_panel(
        tab,
        &query,
        &items,
        &search,
        &scroll,
        &colors,
        &on_tab,
        &on_pick,
        &on_close,
        Some(&on_tone),
        &on_scroll,
        bounds,
        cx,
    );
    Some(
        deferred(
            gpui_kit::base::Positioner::side(bounds)
                .placement(gpui_kit::base::Placement::Top)
                .align(gpui_kit::base::Align::End)
                .offset(px(4.))
                .child(panel),
        )
        .with_priority(gpui_kit::base::POPUP_PRIORITY)
        .into_any_element(),
    )
}

impl App {
    /// Fetches the followed-live list on popover open unless it was fetched
    /// within [`FOLLOWS_FRESH`] (so reopening does not hit the API).
    fn refresh_follows_if_stale(&mut self, cx: &mut Context<Self>) {
        if self.config.tokens.is_none() || self.follows.loading {
            return;
        }
        let fresh = self
            .follows
            .fetched_at
            .is_some_and(|t| t.elapsed() < FOLLOWS_FRESH);
        if fresh && self.follows.error.is_none() {
            return;
        }
        self.follows.loading = true;
        self.follows.error = None;
        self.follows.cursor = None;
        self.follows.streams.clear();
        self.load_follows_page(cx);
    }

    /// Loads one page of followed live channels (`cursor` in the state).
    fn load_follows_page(&mut self, cx: &mut Context<Self>) {
        let Some(helix) = self.helix_authed() else {
            return;
        };
        if self.follows.loading_more {
            return;
        }
        self.follows.loading = true;
        self.follows.loading_more = true;
        let after = self.follows.cursor.clone();
        let generation = self.follows.generation;
        cx.spawn(async move |weak, cx| {
            let result = async {
                let me = helix
                    .current_user()
                    .await?
                    .ok_or_else(|| anyhow::anyhow!("not signed in"))?;
                helix.followed_streams(&me.id, after.as_deref()).await
            }
            .await;
            if let Some(app) = weak.upgrade() {
                app.update(cx, |this, cx| {
                    if this.follows.generation != generation {
                        return;
                    }
                    this.follows.loading = false;
                    this.follows.loading_more = false;
                    match result {
                        Ok(page) => {
                            let first_page = after.is_none();
                            if first_page {
                                this.follows.streams = page.streams;
                            } else {
                                this.follows.streams.extend(page.streams);
                            }
                            this.follows.cursor = page.cursor;
                            this.follows.error = None;
                            if first_page {
                                this.follows.fetched_at = Some(std::time::Instant::now());
                            }
                        }
                        Err(e) => {
                            this.follows.error =
                                Some(format!("Failed to load followed channels: {e}"));
                            if after.is_none() {
                                this.follows.streams.clear();
                                this.follows.fetched_at = None;
                            }
                        }
                    }
                    this.changed(cx);
                });
            }
        })
        .detach();
    }

    /// Renders the chat view of `tab_entity` (the active tab's content).
    pub fn render_chat_panel(
        &mut self,
        tab_entity: &Entity<ChatTab>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let authorized = self.config.tokens.is_some();
        let tab_entity = tab_entity.clone();
        let snapshot = self.snapshot_for(&tab_entity, cx);
        let hovered_row = self
            .hovered_row
            .filter(|(id, _)| *id == tab_entity.entity_id())
            .map(|(_, ix)| ix);
        let autocomplete_visible = authorized
            && self.message_input.focus_handle(cx).is_focused(window)
            && self.nick_list.read(cx).delegate().visible_count(cx) > 0;
        render_chat(
            ChatRenderArgs {
                tab: tab_entity,
                snapshot,
                hovered_row,
                message_input: self.message_input.clone(),
                nick_list: self.nick_list.clone(),
                authorized,
                uploads_in_flight: self.uploads.len(),
                upload_error: self.upload_error.clone(),
                auth_notice: self.auth_notice.clone(),
                http: self.http.clone(),
                input_bounds: self.input_bounds.clone(),
                autocomplete_visible,
            },
            window,
            cx,
        )
        .into_any_element()
    }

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
}

/// The tooltip for a message-box token: an emoji token's shortcode and
/// category, or an emote token's name and source (from the active tab's
/// registry). Mentions and other tokens have none.
fn token_tip(
    id: &str,
    text: &str,
    weak: &WeakEntity<App>,
    cx: &mut gpui_kit::App,
) -> Option<crate::emote_tip::EmoteTip> {
    if id.starts_with("mention:") {
        return None;
    }
    // An emoji token (`emoji:<code>` or `emoji:<code>:<tone>`).
    if let Some(rest) = id.strip_prefix("emoji:") {
        let (code, tone) = match rest.split_once(':') {
            Some((code, tone)) => (code, tone.parse::<u8>().unwrap_or(0)),
            None => (rest, crate::config::settings().emoji_tone),
        };
        let emoji = crate::emoji::by_code(code)?;
        let style = crate::emoji::Style::from_key(&crate::config::settings().emoji_style);
        return Some(crate::emote_tip::EmoteTip::emoji(emoji, tone, style));
    }
    // An emote token: its id/text are the emote name.
    let name = text.to_string();
    let app = weak.upgrade()?;
    let this = app.read(cx);
    let tab = this.tabs.get(this.active)?.read(cx);
    let registry = &tab.registry;
    let emote = registry.by_name.get(&name)?;
    let source = registry
        .source_of(&name)
        .unwrap_or(crate::emotes::EmoteSource::Twitch);
    let scope = registry.twitch_scope_of(&name).cloned();
    let url = crate::image_cache::animated_url(&emote.images.url_2x);
    Some(crate::emote_tip::EmoteTip::emote_scoped(name, source, scope, &url).with_aspect(0, 0))
}

/// Reports a message-box token under the pointer to the shared emote tooltip
/// state (`emote_tip`), which the emote overlay paints during prepaint.
fn input_token_hover(
    weak: &WeakEntity<App>,
    event: &gpui_kit::component::input::InlineTokenHoverEvent,
    window: &mut Window,
    cx: &mut gpui_kit::App,
) {
    let Some(tip) = token_tip(event.token().id(), event.token().text(), weak, cx) else {
        return;
    };
    let target = crate::emote_tip::TipTarget {
        bounds: event.bounds(),
        tip,
    };
    if event.is_hovered() {
        crate::emote_tip::set_hovered(Some(target), window, cx);
    } else {
        // Leaving a token: clear its tooltip (only if it is the one shown).
        crate::emote_tip::clear_if(&target, window, cx);
    }
}

/// Draws an inline token in the message box: an emote token (id/text is the
/// emote name) draws the emote image at the input's line height; a mention
/// token (id `mention:<name>`, text `@name`) draws the text in the user's
/// chat colour, as mentions are drawn in chat. Other tokens get the default
/// look.
fn render_input_token(
    ctx: &gpui_kit::component::input::InlineTokenContext,
    weak: &WeakEntity<App>,
    cx: &mut gpui_kit::App,
) -> AnyElement {
    use gpui_kit::component::input::InputToken;
    let line_height = ctx.line_height();
    if let Some(name) = ctx.token().id().strip_prefix("mention:") {
        let name = name.to_lowercase();
        let color = weak.upgrade().and_then(|app| {
            // Like chat lines, mentioning colours follow the
            // `mention_username_colors` setting.
            if !crate::config::settings().mention_username_colors {
                return None;
            }
            let this = app.read(cx);
            let tab = this.tabs.get(this.active)?.read(cx);
            let hex = tab.user_colors.get(&name)?;
            let color = crate::chat::parse_color(hex)?;
            Some(readable_on(color, cx.theme().colors.background))
        });
        let selected = ctx.is_selected();
        return div()
            .id(("input-mention-token", ctx.range().start))
            .flex()
            .items_center()
            .h(line_height)
            .rounded(cx.theme().radius)
            .font_weight(gpui_kit::FontWeight::BOLD)
            .when_some(color, |el, c| el.text_color(c))
            .when(selected, |el| el.bg(cx.theme().selection))
            .child(ctx.token().text().to_string())
            .into_any_element();
    }
    // An emoji token (`emoji:<code>` or `emoji:<code>:<tone>`): drawn as its
    // set image (or its glyph in the native style), one line tall.
    if let Some(rest) = ctx.token().id().strip_prefix("emoji:") {
        let (code, tone) = match rest.split_once(':') {
            Some((code, tone)) => (code, tone.parse::<u8>().unwrap_or(0)),
            None => (rest, crate::config::settings().emoji_tone),
        };
        let emoji = crate::emoji::by_code(code);
        let glyph = emoji
            .map(|e| crate::emoji::resolve_glyph(e, tone))
            .unwrap_or_else(|| crate::emoji::glyph(code));
        let style = crate::emoji::Style::from_key(&crate::config::settings().emoji_style);
        let url = emoji.and_then(|e| crate::emoji::variant_image_url(e, tone, style));
        let selected = ctx.is_selected();
        let size = f32::from(line_height).max(12.0);
        let inner: AnyElement = match url {
            Some(url) => gpui::img(crate::image_cache::image_source(&url, cx))
                .id(("input-emoji-img", ctx.range().start))
                .w(px(size))
                .h(px(size))
                .object_fit(gpui_kit::ObjectFit::Contain)
                .into_any_element(),
            None => div().text_size(px(size)).child(glyph).into_any_element(),
        };
        return div()
            .id(("input-emoji-token", ctx.range().start))
            .flex()
            .items_center()
            .justify_center()
            .h(line_height)
            .w(px(size))
            .rounded(cx.theme().radius)
            .when(selected, |el| el.bg(cx.theme().selection))
            .child(inner)
            .into_any_element();
    }
    // Which emote image(s) this token draws, and how: a zero-width emote
    // that follows an emote overlays it, like in a chat line. The base
    // emote draws the overlays on top of it (the overlay token itself draws
    // nothing), with its slot widened to the widest of them so nothing
    // spills over neighbouring text.
    struct EmoteImage {
        url: String,
        width: f32,
        height: f32,
    }
    let emote = weak.upgrade().and_then(|app| {
        let this = app.read(cx);
        let tab = this.tabs.get(this.active)?.read(cx);
        let registry = &tab.registry;
        let line_height_f = f32::from(line_height);
        let emote_image = |name: &str| -> Option<EmoteImage> {
            let emote = registry.by_name.get(name)?;
            let raw = &emote.images.url_2x;
            if raw.is_empty() {
                return None;
            }
            let url = crate::image_cache::animated_url(raw).into_owned();
            let (w, h) = registry.emote_dims(name).unwrap_or((0, 0));
            // Natural pixel height, capped at the line height (smaller
            // emotes are not upscaled), keeping the aspect ratio.
            let height = if h > 0 {
                (h as f32).min(line_height_f)
            } else {
                line_height_f
            };
            let width = if w > 0 && h > 0 {
                height * w as f32 / h as f32
            } else {
                height
            };
            Some(EmoteImage { url, width, height })
        };
        let name = ctx.token().text().to_string();
        let current = emote_image(&name)?;

        let input = this.message_input.read(cx);
        let spans = input.tokens();
        let text = input.value().to_string();
        let range = ctx.range();
        let ix = spans.iter().position(|s| s.range() == range)?;
        // A token is an overlay when it is a zero-width emote and the token
        // right before it is an emote (with only whitespace between them).
        let is_overlay = |i: usize| -> bool {
            if i == 0 {
                return false;
            }
            let span = &spans[i];
            let name = span.token().text();
            if !registry.zero_width.contains(name.as_ref()) {
                return false;
            }
            let prev = &spans[i - 1];
            if prev.token().id().strip_prefix("mention:").is_some() {
                return false;
            }
            let prev_name = prev.token().text();
            if !registry.by_name.contains_key(prev_name.as_ref()) {
                return false;
            }
            let between = prev.range().end.min(text.len())..span.range().start.min(text.len());
            between.start <= between.end
                && text
                    .get(between)
                    .is_some_and(|s| s.chars().all(char::is_whitespace))
        };
        if is_overlay(ix) {
            // Drawn by the base emote's token: take no space of its own.
            return Some((current, Vec::new(), true));
        }
        // Consecutive overlay tokens following this emote are drawn over it.
        let mut overlays = Vec::new();
        let mut j = ix + 1;
        while j < spans.len() && is_overlay(j) {
            if let Some(image) = emote_image(spans[j].token().text()) {
                overlays.push(image);
            }
            j += 1;
        }
        Some((current, overlays, false))
    });
    let Some((base, overlays, overlay_only)) = emote else {
        return InputToken::new(ctx).into_any_element();
    };
    let selected = ctx.is_selected();
    fn img(
        image: &EmoteImage,
        id: (&'static str, usize),
        cx: &mut gpui_kit::App,
    ) -> gpui::Stateful<gpui::Img> {
        // Explicit size: the box is exactly one line tall (the token slot),
        // sized from the emote's aspect ratio, so the image never exceeds it.
        gpui::img(crate::image_cache::image_source(&image.url, cx))
            .id(id)
            .w(px(image.width))
            .h(px(image.height))
            .object_fit(gpui_kit::ObjectFit::Contain)
    }
    if overlay_only {
        // The overlay is drawn over its base emote (which follows it in
        // token order); this token only holds the place in the text.
        return div()
            .id(("input-emote-overlay", ctx.range().start))
            .h(line_height)
            .w(px(0.0))
            .into_any_element();
    }
    // The slot is as wide as the widest of the base and its overlays; each is
    // centred in it (so overlays centre on the base), as in chat lines.
    let slot = overlays
        .iter()
        .fold(base.width, |w, o| w.max(o.width))
        .max(1.0);
    let lx = |w: f32| px((slot - w) / 2.0);
    div()
        .id(("input-emote-token", ctx.range().start))
        .relative()
        .h(line_height)
        .w(px(slot))
        .rounded(cx.theme().radius)
        .when(selected, |el| el.bg(cx.theme().selection))
        .child(
            div()
                .absolute()
                .top(px((f32::from(line_height) - base.height).max(0.0)))
                .left(lx(base.width))
                // An element id is needed for animated emotes: GPUI keeps the
                // current frame in the element's state across frames.
                .child(img(&base, ("input-emote-img", ctx.range().start), cx)),
        )
        .children(overlays.iter().enumerate().map(|(k, overlay)| {
            div()
                .absolute()
                .top(px((f32::from(line_height) - overlay.height).max(0.0)))
                .left(lx(overlay.width))
                .child(img(
                    overlay,
                    ("input-emote-overlay-img", ctx.range().start + k + 1),
                    cx,
                ))
        }))
        .into_any_element()
}

/// A Twitch clip preview card: the thumbnail with the clip's title,
/// "<streamer> playing <game>" and "Clipped <date> by <user> – <num> views"
/// to its right, on a rounded panel.
fn render_clip_card(
    ix: usize,
    clip: &crate::preview::ClipInfo,
    external_emotes: bool,
    cx: &mut gpui_kit::App,
) -> AnyElement {
    let colors = cx.theme().colors;
    // Same slightly lighter panel as the alternating chat rows.
    let mut card_bg = colors.background;
    card_bg.l = (card_bg.l + 0.04).min(1.0);
    let text_color = readable_on(colors.foreground, card_bg);
    let muted_color = readable_on(colors.muted_foreground, card_bg);
    let (w, h) = crate::preview::CLIP_THUMBNAIL_SIZE;
    let thumbnail = crate::chatline::LineItem::Atom {
        source: crate::image_cache::image_source(&clip.thumbnail_url, cx),
        width: px(w),
        height: px(h),
        overlay: false,
        text: None,
        tag: None,
        tooltip: None,
    };
    let views = match clip.view_count {
        1 => "1 view".to_string(),
        n => format!("{n} views"),
    };
    let date = crate::preview::format_date(&clip.created_at);
    let meta = h_flex()
        .gap_1()
        .child(
            div()
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .child(clip.broadcaster.clone()),
        )
        .when(!clip.game.is_empty(), |el| {
            el.child(
                div()
                    .text_color(muted_color)
                    .child(format!("playing {}", clip.game)),
            )
        });
    h_flex()
        .items_start()
        .p_2()
        .bg(card_bg)
        .rounded(cx.theme().radius_lg)
        .child(
            crate::chatline::ChatLine::new(("chat-clip-thumb", ix), vec![thumbnail])
                .external_emotes(external_emotes),
        )
        .child(
            v_flex()
                .gap(px(0.))
                .text_sm()
                .text_color(text_color)
                .child(
                    div()
                        .line_height(relative(1.5))
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .child(clip.title.clone()),
                )
                .child(meta.line_height(relative(1.5)))
                .child(
                    div()
                        .line_height(relative(1.5))
                        .text_color(muted_color)
                        .child(format!("Clipped {date} by {} – {views}", clip.creator)),
                ),
        )
        .into_any_element()
}

/// Everything `render_chat` needs to draw the chat view.
struct ChatRenderArgs {
    tab: Entity<ChatTab>,
    snapshot: Rc<ChatSnapshot>,
    hovered_row: Option<usize>,
    message_input: Entity<TextareaState>,
    nick_list: Entity<ListState<NickDelegate<TextareaMode>>>,
    authorized: bool,
    uploads_in_flight: usize,
    upload_error: Option<String>,
    auth_notice: Option<AuthNotice>,
    /// For retrying the recent messages from the status bar.
    http: Arc<dyn HttpClient>,
    /// Bounds of the message box (measured each frame).
    input_bounds: Rc<std::cell::Cell<Bounds<Pixels>>>,
    /// Whether the autocomplete popup is showing for the message box.
    autocomplete_visible: bool,
}

/// Row-level callbacks handed to the message scroller and the popups.
struct ChatHandlers {
    on_reply: OnReplyFn,
    on_thread: OnThreadFn,
    on_copy_send: OnThreadFn,
    on_row_hover: OnRowHoverFn,
    on_mod_click: ModClickFn,
    on_automod: AutoModActionFn,
    on_name_click: NameClickFn,
}

impl ChatHandlers {
    fn new(tab: Entity<ChatTab>, cx: &mut Context<App>) -> Self {
        let tab_id = tab.entity_id();
        let weak = cx.weak_entity();
        let weak2 = cx.weak_entity();
        let weak3 = cx.weak_entity();
        let weak4 = cx.weak_entity();
        let weak5 = cx.weak_entity();
        let weak6 = cx.weak_entity();
        let weak7 = cx.weak_entity();
        Self {
            on_reply: Rc::new(move |target, window, cx| {
                if let Some(app) = weak.upgrade() {
                    app.update(cx, |this, cx| this.start_reply(target, window, cx));
                }
            }),
            on_thread: Rc::new(move |thread_id, _window, cx| {
                if let Some(app) = weak2.upgrade() {
                    app.update(cx, |this, cx| this.open_thread(thread_id, cx));
                }
            }),
            on_copy_send: Rc::new(move |text, _window, cx| {
                if let Some(app) = weak3.upgrade() {
                    app.update(cx, |this, cx| this.copy_and_send(text, cx));
                }
            }),
            on_row_hover: Rc::new(move |ix, hovered, _window, cx| {
                if let Some(app) = weak4.upgrade() {
                    app.update(cx, |this, cx| this.set_row_hover(tab_id, ix, hovered, cx));
                }
            }),
            on_mod_click: Rc::new(move |target, position, window, cx| {
                if let Some(app) = weak5.upgrade() {
                    app.update(cx, |this, cx| {
                        this.open_mod_popup(target, position, window, cx);
                        if this.mod_popup.is_some() {
                            // Focus the popup so Esc closes it.
                            window.focus(&this.mod_popup_focus, cx);
                        }
                    });
                }
            }),
            on_automod: Rc::new(move |msg_id, action, _window, cx| {
                if let Some(app) = weak6.upgrade() {
                    app.update(cx, |this, cx| this.automod_action(msg_id, action, cx));
                }
            }),
            on_name_click: Rc::new(move |login, reply_target, shift, window, cx| {
                if let Some(app) = weak7.upgrade() {
                    app.update(cx, |this, cx| {
                        if shift {
                            this.start_reply(reply_target, window, cx);
                        } else {
                            this.insert_mention(login, window, cx);
                        }
                    });
                }
            }),
        }
    }
}

/// Colours derived from the theme for the chat rows and panels.
#[derive(Clone, Copy)]
struct ChatRowStyles {
    alt_bg: Hsla,
    border: Hsla,
    link: Hsla,
}

impl ChatRowStyles {
    fn new(colors: gpui_kit::component::theme::ThemeColor) -> Self {
        // Slightly lighter background for every other message row.
        let mut alt_bg = colors.background;
        alt_bg.l = (alt_bg.l + 0.04).min(1.0);
        Self {
            alt_bg,
            border: colors.border,
            link: colors.link,
        }
    }
}

fn render_chat(
    args: ChatRenderArgs,
    window: &mut Window,
    cx: &mut Context<App>,
) -> impl IntoElement {
    let colors = cx.theme().colors;
    let reply_target = args.tab.read(cx).reply_target.clone();
    let handlers = ChatHandlers::new(args.tab.clone(), cx);
    let styles = ChatRowStyles::new(colors);

    let status_rows = chat_status_rows(&args, cx);
    let status_height = STATUS_ROW_HEIGHT * status_rows.len() as f32;
    let status_bar = render_status_bar(status_rows, colors, cx);

    v_flex()
        .size_full()
        .relative()
        .child(
            // The status bar floats over the end of the transcript, so that
            // showing and hiding it does not move the messages.
            v_flex()
                .flex_1()
                .min_h_0()
                .relative()
                .child(render_message_list(
                    &args,
                    &handlers,
                    styles,
                    status_height,
                    window,
                    cx,
                ))
                .children(status_bar.map(|bar| {
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .occlude()
                        .child(bar)
                        // Painted after the transcript, so its emotes are
                        // registered by now.
                        .child(
                            canvas(
                                |_, _, _| {},
                                |bounds, (), _, _| crate::chatline::cover_emotes(bounds),
                            )
                            .absolute()
                            .inset_0(),
                        )
                })),
        )
        .child(render_composer(&args, reply_target, colors, window, cx))
}

/// Esc: closes the topmost overlay, or cancels an active reply.
impl App {
    /// Closes the emote panel and dismisses its hover tooltip (the panel is
    /// gone, so no mouse move would report the pointer leaving the cell).
    fn close_emote_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.emote_panel_open = false;
        self.focus_message_input(window, cx);
        self.changed(cx);
    }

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

/// Height of one row of the status bar.
const STATUS_ROW_HEIGHT: f32 = 26.0;

/// Sign-in progress or trouble.
#[derive(Clone)]
enum AuthNotice {
    /// The browser is open; waiting for the authorization.
    Waiting,
    SessionExpired,
    Failed(String),
}

#[derive(Clone, Copy)]
enum Severity {
    Progress,
    Warning,
    Success,
    Error,
}

/// A button at the end of a status row.
#[derive(Clone)]
enum StatusAction {
    Reconnect(Entity<ChatTab>),
    DismissUnsent(Entity<ChatTab>),
    RetryRecent(Entity<ChatTab>, Arc<dyn HttpClient>),
    DismissRecent(Entity<ChatTab>),
    SignIn,
    ReopenBrowser,
    DismissAuth,
    CancelUploads,
    DismissUploadError,
}

struct StatusRow {
    severity: Severity,
    text: String,
    actions: Vec<StatusAction>,
}

impl StatusRow {
    fn new(severity: Severity, text: impl Into<String>, actions: Vec<StatusAction>) -> Self {
        Self {
            severity,
            text: text.into(),
            actions,
        }
    }
}

fn auth_status_row(notice: &AuthNotice) -> StatusRow {
    use StatusAction::{DismissAuth, ReopenBrowser, SignIn};
    match notice {
        AuthNotice::Waiting => StatusRow::new(
            Severity::Progress,
            "Waiting for browser authorization…",
            vec![ReopenBrowser],
        ),
        AuthNotice::SessionExpired => StatusRow::new(
            Severity::Warning,
            "Session expired — sign in again",
            vec![SignIn, DismissAuth],
        ),
        AuthNotice::Failed(err) => StatusRow::new(
            Severity::Error,
            format!("Auth failed: {err}"),
            vec![SignIn, DismissAuth],
        ),
    }
}

/// Sign-in, connection, sending and upload states, between the transcript and
/// the composer.
fn chat_status_rows(args: &ChatRenderArgs, cx: &gpui_kit::App) -> Vec<StatusRow> {
    let tab = &args.tab;
    let t = tab.read(cx);
    let mut rows = Vec::new();
    rows.extend(args.auth_notice.as_ref().map(auth_status_row));
    match &t.connection {
        ConnectionState::Connected => {}
        ConnectionState::Connecting => {
            rows.push(StatusRow::new(Severity::Progress, "Connecting…", vec![]));
        }
        ConnectionState::Reconnected => {
            rows.push(StatusRow::new(Severity::Success, "Reconnected", vec![]));
        }
        ConnectionState::Disconnected(reason) => rows.push(StatusRow::new(
            Severity::Warning,
            format!("Disconnected: {reason}. Reconnecting…"),
            vec![StatusAction::Reconnect(tab.clone())],
        )),
    }
    if t.unsent {
        rows.push(StatusRow::new(
            Severity::Error,
            "Not connected, message not sent",
            vec![StatusAction::DismissUnsent(tab.clone())],
        ));
    }
    match t.recent {
        RecentFetch::Idle => {}
        RecentFetch::Retrying => rows.push(StatusRow::new(
            Severity::Progress,
            "Loading recent messages…",
            vec![],
        )),
        RecentFetch::Failed => rows.push(StatusRow::new(
            Severity::Warning,
            "Couldn't load recent messages",
            vec![
                StatusAction::RetryRecent(tab.clone(), args.http.clone()),
                StatusAction::DismissRecent(tab.clone()),
            ],
        )),
    }
    if args.uploads_in_flight > 0 {
        let plural = if args.uploads_in_flight > 1 { "s" } else { "" };
        rows.push(StatusRow::new(
            Severity::Progress,
            format!("Uploading image{plural}…"),
            vec![StatusAction::CancelUploads],
        ));
    }
    if let Some(err) = args.upload_error.clone() {
        rows.push(StatusRow::new(
            Severity::Error,
            err,
            vec![StatusAction::DismissUploadError],
        ));
    }
    rows
}

/// Returns `None` when there is nothing to report.
fn render_status_bar(
    rows: Vec<StatusRow>,
    colors: gpui_kit::component::theme::ThemeColor,
    cx: &mut Context<App>,
) -> Option<AnyElement> {
    if rows.is_empty() {
        return None;
    }
    let rows: Vec<AnyElement> = rows
        .into_iter()
        .map(|row| render_status_row(row, colors, cx))
        .collect();
    Some(v_flex().children(rows).into_any_element())
}

fn render_status_row(
    row: StatusRow,
    colors: gpui_kit::component::theme::ThemeColor,
    cx: &mut Context<App>,
) -> AnyElement {
    let accent = match row.severity {
        Severity::Progress => colors.muted_foreground,
        Severity::Warning => colors.warning,
        Severity::Success => colors.success,
        Severity::Error => colors.danger,
    };
    // Opaque, as the bar covers messages.
    let background = colors.background.blend(accent.opacity(0.18));
    let foreground = colors.foreground;
    let buttons: Vec<AnyElement> = row
        .actions
        .into_iter()
        .map(|action| render_status_button(action, foreground, cx))
        .collect();
    h_flex()
        .h(px(STATUS_ROW_HEIGHT))
        .px_3()
        .gap_2()
        .items_center()
        .border_t_1()
        .border_color(accent)
        .bg(background)
        .text_xs()
        .text_color(foreground)
        .child(div().flex_none().size(px(8.0)).rounded_full().bg(accent))
        .child(div().flex_1().min_w_0().truncate().child(row.text))
        .children(buttons)
        .into_any_element()
}

fn render_status_button(
    action: StatusAction,
    foreground: Hsla,
    cx: &mut Context<App>,
) -> AnyElement {
    let (id, label) = match action {
        StatusAction::Reconnect(_) => ("status-reconnect", "Reconnect now"),
        StatusAction::RetryRecent(..) => ("status-retry-recent", "Retry"),
        StatusAction::SignIn => ("status-sign-in", "Sign in"),
        StatusAction::ReopenBrowser => ("status-reopen-browser", "Reopen browser"),
        StatusAction::CancelUploads => ("status-cancel-upload", "Cancel"),
        StatusAction::DismissUnsent(_) => ("status-dismiss-unsent", "×"),
        StatusAction::DismissRecent(_) => ("status-dismiss-recent", "×"),
        StatusAction::DismissAuth => ("status-dismiss-auth", "×"),
        StatusAction::DismissUploadError => ("status-dismiss-upload", "×"),
    };
    div()
        .id(id)
        .flex_none()
        .px_2()
        .rounded_sm()
        .border_1()
        .border_color(foreground.opacity(0.4))
        .cursor_pointer()
        .hover(|s| s.bg(foreground.opacity(0.15)))
        .child(label)
        .on_click(cx.listener(move |this, _, _, cx| {
            match &action {
                StatusAction::Reconnect(tab) => {
                    tab.update(cx, |tab, cx| tab.reconnect_now(cx));
                }
                StatusAction::DismissUnsent(tab) => tab.update(cx, |tab, cx| {
                    tab.unsent = false;
                    cx.notify();
                }),
                StatusAction::RetryRecent(tab, http) => {
                    tab.update(cx, |tab, cx| tab.retry_recent(http.clone(), cx));
                }
                StatusAction::DismissRecent(tab) => tab.update(cx, |tab, cx| {
                    tab.recent = RecentFetch::Idle;
                    cx.notify();
                }),
                StatusAction::SignIn => this.start_auth(cx),
                StatusAction::ReopenBrowser => {
                    if let Some(pending) = &this.pending_auth {
                        cx.open_url(&pending.authorize_url());
                    }
                }
                StatusAction::DismissAuth => this.auth_notice = None,
                StatusAction::CancelUploads => this.uploads.clear(),
                StatusAction::DismissUploadError => this.upload_error = None,
            }
            this.changed(cx);
        }))
        .into_any_element()
}

/// The scrolling transcript of message rows.
fn render_message_list(
    args: &ChatRenderArgs,
    handlers: &ChatHandlers,
    styles: ChatRowStyles,
    status_height: f32,
    _window: &mut Window,
    cx: &mut Context<App>,
) -> impl IntoElement {
    let settings = config::settings();
    let scroller = args.tab.read(cx).scroller.clone();
    // The scrollbar shows itself on any change of scroll position, so it is
    // only present while scrolled up: following new messages would flash it.
    let scrolled_up = scroller.read(cx).is_scrolled_up();
    let rows = args.snapshot.rows.clone();
    let user_colors = args.snapshot.user_colors.clone();
    let hovered_row = args.hovered_row;
    // The font family is inherited from the window root (the theme's UI font,
    // set from the font family setting); only the message text size is the
    // chat-specific setting.
    let list = div().flex_1();
    list.text_size(px(settings.font_size)).child(
        // The list's element id carries the theme revision: when theme
        // colours change, a fresh id makes the list rebuild its rows
        // instead of reusing the cached ones.
        MessageScroller::new(
            ElementId::Name(format!("chat-list-{}", crate::theme::revision_id()).into()),
            scroller,
            {
                let on_reply = handlers.on_reply.clone();
                let on_thread = handlers.on_thread.clone();
                let on_copy_send = handlers.on_copy_send.clone();
                let on_row_hover = handlers.on_row_hover.clone();
                let on_mod_click = handlers.on_mod_click.clone();
                let on_name_click = handlers.on_name_click.clone();
                let on_automod = handlers.on_automod.clone();
                move |ix, _window, cx| {
                    // Read the theme-revision entity so the list's row
                    // cache re-renders this row when theme colours change.
                    let _ = crate::theme::revision(cx).read(cx);
                    rows.get(ix)
                        .map(|row| {
                            // Key the row by its stable stream index, not the
                            // list position: trimming the oldest lines shifts
                            // every position by one, which would move the
                            // hovered-row highlight and row ids to the wrong
                            // message.
                            let row_ix = row.stream_ix;
                            render_line(
                                row_ix,
                                hovered_row == Some(row_ix),
                                row,
                                &user_colors,
                                styles.alt_bg,
                                styles.border,
                                styles.link,
                                &on_reply,
                                &on_thread,
                                &on_copy_send,
                                &on_row_hover,
                                &on_mod_click,
                                &on_name_click,
                                &on_automod,
                                true,
                                cx,
                            )
                        })
                        .unwrap_or_else(|| div().into_any_element())
                }
            },
        )
        .scrollbar(scrolled_up)
        // Keep the jump-to-latest button above the status bar.
        .with_jump_button_style(StyleRefinement::default().mb(px(status_height)))
        // Strip the scroller's row padding so the alternating background
        // can span the full row width (padding is applied per line).
        .with_row_style(
            StyleRefinement::default()
                .pt(px(0.0))
                .pb(px(0.0))
                .px(px(0.0)),
        )
        // No list inset above the first / below the last message (the
        // scroller would otherwise pad them by 8px).
        .with_list_style(StyleRefinement::default().pt(px(0.0)).pb(px(0.0))),
    )
}

/// The composer: reply banner, image drop target and message box.
fn render_composer(
    args: &ChatRenderArgs,
    reply_target: Option<ReplyTarget>,
    colors: gpui_kit::component::theme::ThemeColor,
    window: &mut Window,
    cx: &mut Context<App>,
) -> impl IntoElement {
    v_flex()
        // Dropping image files onto the composer uploads them and
        // pastes the resulting link into the message box.
        .drag_over::<gpui_kit::ExternalPaths>(move |style, _, _, _| {
            style.bg(gpui_kit::hsla(0.6, 0.8, 0.5, 0.15))
        })
        .on_drop::<gpui_kit::ExternalPaths>({
            let weak = cx.weak_entity();
            move |paths, _, cx| {
                if let Some(app) = weak.upgrade() {
                    let files: Vec<std::path::PathBuf> = paths
                        .paths()
                        .iter()
                        .filter(|p| crate::upload::is_image_path(p))
                        .cloned()
                        .collect();
                    if files.is_empty() {
                        return;
                    }
                    app.update(cx, |this, cx| {
                        for path in files {
                            this.upload_image_file(path, cx);
                        }
                    });
                }
            }
        })
        .when_some(reply_target, |el, target| {
            el.child(render_reply_banner(target, colors, cx))
        })
        .child(
            h_flex()
                .p_2()
                .gap_2()
                .child(render_message_box(args, window, cx)),
        )
}

fn render_reply_banner(
    target: ReplyTarget,
    colors: gpui_kit::component::theme::ThemeColor,
    cx: &mut Context<App>,
) -> AnyElement {
    h_flex()
        .px_3()
        .pt_2()
        .gap_2()
        .items_center()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_xs()
                .text_color(colors.muted_foreground)
                .child(format!(
                    "Replying to {}: {}",
                    target.display_name, target.body
                )),
        )
        .child(
            div()
                .id("cancel-reply")
                .px_1()
                .rounded_sm()
                .cursor_pointer()
                .text_color(colors.muted_foreground)
                .hover(|s| s.bg(colors.border))
                .child("×")
                .on_click(cx.listener(|this, _, _, cx| this.cancel_reply(cx))),
        )
        .into_any_element()
}

/// The message box: borderless wrapper measuring the bounds, opaque surface,
/// key bindings for the autocomplete, and the textarea.
fn render_message_box(
    args: &ChatRenderArgs,
    _window: &mut Window,
    cx: &mut Context<App>,
) -> impl IntoElement {
    let message_input = args.message_input.clone();
    let nick_list = args.nick_list.clone();
    let input_bounds = args.input_bounds.clone();
    div()
        .flex_1()
        .min_w_0()
        // Measured on a borderless wrapper: `on_prepaint` reports the
        // children's bounds, which sit inside the box's 1px border.
        .on_prepaint(move |b, _, _| input_bounds.set(b))
        .child(
            render_message_box_inner(args, &nick_list, &message_input, cx)
                // The textarea keeps the full box width; the editor wraps
                // every line 20pt short of the box edge (its 10pt right
                // padding plus a 10pt wrap margin), which leaves the column
                // for the emote button free at any number of lines.
                .child(div().flex_1().min_w_0().child(render_textarea(
                    &message_input,
                    args.authorized,
                    cx,
                )))
                .child(
                    // Vertically centered on the first text line (the line
                    // box starts at the textarea's 8px inner top padding and
                    // is 20pt tall; the 16pt button has 2pt above its icon).
                    // 4pt from the right border: the icon keeps its right
                    // padding.
                    div().absolute().right(px(4.0)).top(px(10.0)).child(
                        Button::new("emote-panel-toggle")
                            .ghost()
                            .xsmall()
                            .size(px(16.0))
                            .icon(gpui_kit::component::Icon::new(
                                gpui_kit::assets::IconName::FaceSlightlySmiling,
                            ))
                            .tooltip("Emotes")
                            .on_click(cx.listener(|this, _, window, cx| {
                                if this.emote_panel_open {
                                    this.close_emote_panel(window, cx);
                                } else {
                                    this.emote_panel_open = true;
                                    if let Some(search) = this.emote_search.clone() {
                                        search.update(cx, |input, cx| input.focus(window, cx));
                                    }
                                    this.changed(cx);
                                }
                            })),
                    ),
                ),
        )
}

/// The bordered message box surface with the autocomplete key bindings
/// attached. The capture actions must sit on this element itself: dispatch
/// walks the focused textarea's ancestors, so a sibling wrapper would never
/// see them.
fn render_message_box_inner(
    args: &ChatRenderArgs,
    nick_list: &Entity<ListState<NickDelegate<TextareaMode>>>,
    message_input: &Entity<TextareaState>,
    cx: &mut Context<App>,
) -> Div {
    // One surface shared with the autocomplete list and a 1px border, both
    // straight from the theme. The height is the textarea's own (auto):
    // `size_full()` would make the box exactly as tall as the textarea's
    // minimum line height, and the border would then eat into the line and
    // clip its top and bottom (emotes and text alike).
    h_flex()
        .relative()
        .w_full()
        .min_w_0()
        .bg(cx.theme().secondary)
        .border_1()
        .rounded(px(8.0))
        .border_color(cx.theme().border)
        .when(args.autocomplete_visible, |el| el.rounded_t(px(0.)))
        .capture_action({
            let list = nick_list.clone();
            let input = message_input.clone();
            move |_: &IndentInline, window, cx| {
                let value = input.read(cx).value().to_string();
                let target = list.read(cx).delegate().target();
                if let Some((kind, name)) = target
                    && list.read(cx).delegate().is_active(&value)
                {
                    if crate::autocomplete::apply_completion(
                        &input, &value, kind, &name, window, cx,
                    ) {
                        list.update(cx, |list, _| list.delegate_mut().clear_bare());
                        cx.stop_propagation();
                    }
                    return;
                }
                // No popup: Tab on a word opens the emote list for it.
                if list.read(cx).delegate().is_active(&value) {
                    return;
                }
                let opened = list.update(cx, |list, cx| {
                    list.delegate_mut().begin_bare_emote(&value, cx)
                });
                if opened {
                    cx.stop_propagation();
                    window.dispatch_action(Box::new(MoveDown), cx);
                }
            }
        })
        // Down moves through the popup's rows (wrapping), or opens the popup
        // for what is typed: selecting the first match after Esc/Enter cleared it.
        .capture_action({
            let list = nick_list.clone();
            let input = message_input.clone();
            move |_: &MoveDown, window, cx| {
                let shown = list.read(cx).delegate().visible_count(cx);
                if shown > 0 {
                    let selected = list.read(cx).selected_index().map(|ix| ix.row);
                    let next = match selected {
                        Some(row) => (row + 1) % shown,
                        None => 0,
                    };
                    list.update(cx, |list, cx| {
                        list.set_selected_index(Some(IndexPath::new(next)), window, cx);
                        list.scroll_to_selected_item(window, cx);
                        cx.notify();
                    });
                    cx.stop_propagation();
                    return;
                }
                // Closed (or dismissed): search for the text and highlight the
                // first match.
                let raw = input.read(cx).value().to_string();
                if !list.read(cx).delegate().is_active(&raw) {
                    return;
                }
                let query = raw.trim().to_string();
                let opened = list.update(cx, |list, cx| {
                    list.set_query(&query, window, cx);
                    let has_items = list.delegate().len() > 0;
                    list.set_selected_index(has_items.then(IndexPath::default), window, cx);
                    cx.notify();
                    has_items
                });
                if opened {
                    cx.stop_propagation();
                }
            }
        })
        // Up moves to the previous row; on the first row it wraps to the last.
        .capture_action({
            let list = nick_list.clone();
            move |_: &MoveUp, window, cx| {
                let shown = list.read(cx).delegate().visible_count(cx);
                if shown == 0 {
                    return;
                }
                let selected = list.read(cx).selected_index();
                let at_first = match selected {
                    None => true,
                    Some(ix) => ix.row == 0 && ix.section == 0,
                };
                let next = if at_first {
                    shown - 1
                } else {
                    selected.map(|ix| ix.row).unwrap_or(0).saturating_sub(1)
                };
                list.update(cx, |list, cx| {
                    list.set_selected_index(Some(IndexPath::new(next)), window, cx);
                    list.scroll_to_selected_item(window, cx);
                    cx.notify();
                });
                cx.stop_propagation();
            }
        })
        // Enter accepts the highlighted row; with nothing highlighted it sends
        // the message as usual.
        .capture_action({
            let list = nick_list.clone();
            move |_: &Enter, window, cx| {
                let showing = list.read(cx).delegate().visible_count(cx) > 0;
                if !showing || list.read(cx).selected_index().is_none() {
                    return;
                }
                list.update(cx, |list, cx| {
                    list.delegate_mut().confirm(false, window, cx);
                    cx.notify();
                });
                cx.stop_propagation();
            }
        })
        // Esc closes the popup (its rows are cleared; the next keystroke or
        // Down opens it again).
        .capture_action({
            let list = nick_list.clone();
            move |_: &Escape, window, cx| {
                if list.read(cx).delegate().visible_count(cx) == 0 {
                    return;
                }
                list.update(cx, |list, cx| {
                    list.delegate_mut().cancel(window, cx);
                    cx.notify();
                });
                cx.stop_propagation();
            }
        })
}

fn render_textarea(
    message_input: &Entity<TextareaState>,
    authorized: bool,
    cx: &mut Context<App>,
) -> impl IntoElement {
    Textarea::new(message_input)
        .disabled(!authorized)
        // The wrapper owns the border and background; the text sits flush
        // inside it, with no inner padding.
        .appearance(false)
        .p_0()
        // Completed emotes are atomic inline tokens, drawn as emote images.
        .token({
            let weak = cx.weak_entity();
            move |ctx, _window, cx| render_input_token(ctx, &weak, cx)
        })
        // Hovering an emote/emoji token shows its tooltip (name and source),
        // like the emotes in a chat line.
        .on_token_hover({
            let weak = cx.weak_entity();
            move |event: &gpui_kit::component::input::InlineTokenHoverEvent, window, cx| {
                input_token_hover(&weak, event, window, cx);
            }
        })
        // Pasting an image uploads it and inserts the link; pasting text that
        // names emotes turns those words into emote tokens.
        .on_paste({
            let weak = cx.weak_entity();
            let input = message_input.clone();
            move |item: &gpui_kit::ClipboardItem, window, cx| {
                handle_message_paste(&weak, &input, item, window, cx)
            }
        })
}

/// Handles a paste into the message box. Returns whether the paste was consumed.
fn handle_message_paste(
    weak: &gpui_kit::WeakEntity<App>,
    input: &Entity<TextareaState>,
    item: &gpui_kit::ClipboardItem,
    window: &mut Window,
    cx: &mut gpui_kit::App,
) -> bool {
    use gpui_kit::ClipboardEntry;
    let Some(app) = weak.upgrade() else {
        return false;
    };
    for entry in &item.entries {
        match entry {
            ClipboardEntry::Image(img) => {
                let bytes = img.bytes.clone();
                let format = img.format;
                app.update(cx, |this, cx| {
                    this.upload_image_bytes(bytes, format, cx);
                });
                return true;
            }
            ClipboardEntry::ExternalPaths(paths) => {
                let files: Vec<_> = paths
                    .paths()
                    .iter()
                    .filter(|p| crate::upload::is_image_path(p))
                    .cloned()
                    .collect();
                if !files.is_empty() {
                    app.update(cx, |this, cx| {
                        for p in files {
                            this.upload_image_file(p, cx);
                        }
                    });
                    return true;
                }
            }
            ClipboardEntry::String(_) => {}
        }
    }
    // Plain text paste: only intercept it when the pasted text names emotes
    // (so those words become emote tokens); otherwise let the input paste.
    let Some(text) = item.text().filter(|t| !t.is_empty()) else {
        return false;
    };
    let has_tokens = !crate::autocomplete::mention_words(&text).is_empty()
        || !crate::emoji::find_shortcodes(&text).is_empty()
        || !crate::emoji::find_raw(&text).is_empty()
        || {
            let this = app.read(cx);
            this.tabs.get(this.active).is_some_and(|tab| {
                let registry = &tab.read(cx).registry;
                !crate::autocomplete::emote_words(&text, &|w| registry.by_name.contains_key(w))
                    .is_empty()
            })
        };
    if !has_tokens {
        return false;
    }
    // The message box is multi-line: keep pasted line breaks as they are.
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    app.update(cx, |this, cx| {
        input.update(cx, |input, cx| {
            input.replace(text, window, cx);
        });
        // Turn emote words in the box into emote tokens (skipping words
        // already in a token).
        this.tokenize_emotes(input, window, cx);
    });
    true
}

/// The autocomplete popup: a plain list attached to the message box.
fn render_autocomplete_popup(
    nick_list: Entity<ListState<NickDelegate<TextareaMode>>>,
    input_bounds: Rc<std::cell::Cell<Bounds<Pixels>>>,
    cx: &mut Context<App>,
) -> AnyElement {
    let bounds = input_bounds.get();
    let list = nick_list.clone();
    let weak = cx.weak_entity();
    let panel = v_flex()
        .occlude()
        .w(bounds.size.width)
        // Same surface as the box, 1px border, but no bottom border and
        // no bottom round corners: the list attaches at its bottom edge.
        .bg(cx.theme().secondary)
        .border_1()
        .border_b_0()
        .border_color(cx.theme().border)
        .rounded(px(8.))
        .rounded_b(px(0.))
        // Keep the input focused while the popup is clicked.
        .capture_any_mouse_down(|_, window, _| window.prevent_default())
        .on_mouse_down_out(move |event: &MouseDownEvent, window, cx| {
            // Clicks in the message box itself leave the popup up.
            if bounds.contains(&event.position) {
                return;
            }
            list.update(cx, |list, cx| {
                list.delegate_mut().cancel(window, cx);
                cx.notify();
            });
            if let Some(app) = weak.upgrade() {
                app.update(cx, |this, cx| this.changed(cx));
            }
        })
        .child(
            List::new(&nick_list)
                .with_size(gpui_kit::component::Size::Medium)
                .max_h(rems(20.))
                // Inset the rows: the selected row's fill is rounded and must
                // stay inside the panel's rounded corners.
                .p_1(),
        );
    deferred(
        gpui_kit::base::Positioner::side(bounds)
            // Opens upward: the list's bottom edge joins the box's top edge.
            .placement(gpui_kit::base::Placement::Top)
            .align(gpui_kit::base::Align::Start)
            // Overlap the box by 1px: the list's bottom edge sits on the box's
            // top border, hiding the seam.
            .offset(px(-1.))
            .child(panel),
    )
    .with_priority(gpui_kit::base::POPUP_PRIORITY)
    .into_any_element()
}

/// The reply thread panel and its click-outside backdrop.
fn render_thread_overlay(
    thread: Option<ThreadView>,
    hovered_row: Option<usize>,
    handlers: &ChatHandlers,
    styles: ChatRowStyles,
    colors: gpui_kit::component::theme::ThemeColor,
    user_colors: Rc<std::collections::HashMap<String, String>>,
    cx: &mut Context<App>,
) -> Option<AnyElement> {
    let thread = thread?;
    let on_close: OnCloseFn = {
        let weak = cx.weak_entity();
        Rc::new(move |_window, cx| {
            if let Some(app) = weak.upgrade() {
                app.update(cx, |this, cx| this.close_thread(cx));
            }
        })
    };
    let panel = render_thread_panel(
        thread,
        hovered_row,
        user_colors,
        styles.alt_bg,
        styles.border,
        styles.link,
        &handlers.on_reply,
        &handlers.on_thread,
        &handlers.on_copy_send,
        &handlers.on_row_hover,
        &handlers.on_mod_click,
        &handlers.on_name_click,
        &on_close,
        &colors,
        cx,
    );
    let on_close_bg = on_close.clone();
    Some(
        div()
            .absolute()
            .inset_0()
            .id("thread-backdrop")
            .on_mouse_down(MouseButton::Left, move |_: &MouseDownEvent, window, cx| {
                on_close_bg(window, cx);
            })
            .child(panel)
            .into_any_element(),
    )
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
                .label(label)
                .on_click(move |_: &ClickEvent, window, cx| {
                    on_action(ModAction::Timeout(secs), window, cx)
                })
                .into_any_element()
        }),
    );
    let on_close_esc = on_close.clone();
    let mut panel = div()
        .id("mod-popup")
        .track_focus(focus)
        .on_key_down(move |event: &KeyDownEvent, window, cx| {
            if event.keystroke.key == "escape" {
                on_close_esc(window, cx);
                cx.stop_propagation();
            }
        })
        .occlude()
        .w(px(232.0))
        .p_2()
        .flex()
        .flex_col()
        .gap_1()
        .bg(colors.background)
        .border_1()
        .border_color(colors.border)
        .rounded_lg()
        .shadow_lg()
        .child(
            div()
                .text_xs()
                .text_color(colors.muted_foreground)
                .child(format!("Moderate {}", popup.display_name)),
        )
        .child(button(
            "mod-delete",
            "Delete message",
            ModAction::DeleteMessage,
        ));
    if popup.can_moderate && !popup.own {
        panel = panel.child(
            h_flex()
                .w_full()
                .gap_2()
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
        );
        panel = panel.child(timeouts).child(div().mt_1().child({
            let on_action = on_action.clone();
            Button::new("mod-ban")
                .danger()
                .xsmall()
                .label("Permanently ban")
                .on_click(move |_: &ClickEvent, window, cx| on_action(ModAction::Ban, window, cx))
                .into_any_element()
        }));
    }
    panel.into_any_element()
}

/// The copypasta search popup opened by `/pasta`: a centered panel listing
/// the results of the search (text and author); clicking a result puts its
/// text into the message box.
fn render_pasta_popup(
    pasta: PastaView,
    on_pick: &OnPickFn,
    on_close: &OnCloseFn,
    colors: &gpui_kit::component::theme::ThemeColor,
    _cx: &mut gpui_kit::App,
) -> AnyElement {
    let on_close_btn = on_close.clone();
    let scroll = pasta.scroll.clone();
    let mut list = v_flex().id("pasta-list").flex_1().min_h_0();
    let body: AnyElement = if pasta.loading {
        div()
            .px_3()
            .py_3()
            .text_sm()
            .text_color(colors.muted_foreground)
            .child("Searching…")
            .into_any_element()
    } else if let Some(err) = &pasta.error {
        div()
            .px_3()
            .py_3()
            .text_sm()
            .text_color(colors.danger)
            .child(err.clone())
            .into_any_element()
    } else if pasta.items.is_empty() {
        div()
            .px_3()
            .py_3()
            .text_sm()
            .text_color(colors.muted_foreground)
            .child("No copypastas found.")
            .into_any_element()
    } else {
        for (ix, item) in pasta.items.iter().enumerate() {
            let on_pick = on_pick.clone();
            let text = item.text.clone();
            list = list.child(
                v_flex()
                    .id(("pasta-item", ix))
                    .cursor_pointer()
                    .hover(|s| s.bg(colors.border))
                    .px_3()
                    .py_2()
                    .gap_1()
                    .border_b_1()
                    .border_color(colors.border)
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .text_sm()
                            .text_color(colors.foreground)
                            .child(item.text.clone()),
                    )
                    .when_some(item.author.clone(), |el, author| {
                        el.child(
                            div()
                                .text_xs()
                                .text_color(colors.muted_foreground)
                                .child(format!("by {author}")),
                        )
                    })
                    .on_click(move |_: &ClickEvent, window, cx| on_pick(&text, window, cx)),
            );
        }
        div()
            .id("pasta-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&scroll)
            .child(list)
            .into_any_element()
    };
    v_flex()
        .id("pasta-panel")
        .occlude()
        .w(px(560.0))
        .max_h(relative(0.7))
        .overflow_hidden()
        .bg(colors.background)
        .border_1()
        .border_color(colors.border)
        .rounded_lg()
        .shadow_lg()
        .child(
            h_flex()
                .px_3()
                .py_2()
                .gap_2()
                .items_center()
                .justify_between()
                .border_b_1()
                .border_color(colors.border)
                .child(
                    div()
                        .min_w_0()
                        .text_sm()
                        .text_color(colors.foreground)
                        .child(format!("Pasta search: \"{}\"", pasta.query)),
                )
                .child(
                    div()
                        .id("pasta-close")
                        .px_1()
                        .rounded_sm()
                        .cursor_pointer()
                        .text_color(colors.muted_foreground)
                        .hover(|s| s.bg(colors.border))
                        .child("×")
                        .on_click(move |_: &ClickEvent, window, cx| on_close_btn(window, cx)),
                ),
        )
        .child(body)
        .into_any_element()
}

/// The mentions archive panel: a scrollable list of recent messages that
/// mentioned the signed-in user, newest first.
#[allow(clippy::too_many_arguments)]
fn render_archive_panel(
    archive: ArchiveView,
    alt_bg: Hsla,
    border_color: Hsla,
    link_color: Hsla,
    on_open: &OnOpenThreadFn,
    on_close: &OnCloseFn,
    colors: &gpui_kit::component::theme::ThemeColor,
    cx: &mut gpui_kit::App,
) -> AnyElement {
    use crate::chatline::ChatLine;
    let on_close_btn = on_close.clone();
    let scroll = archive.scroll.clone();
    let base_bg = colors.background;
    let user_colors = archive.user_colors.clone();
    // Row element ids are offset so they do not collide with the chat list's
    // or the thread panel's.
    const ARCHIVE_ROW_OFFSET: usize = 2_000_000;
    let rows: Vec<AnyElement> = archive
        .rows
        .iter()
        .enumerate()
        .map(|(ix, (channel, row))| {
            let items = line_items(row, base_bg, &user_colors, link_color, cx);
            let target = ReplyTarget {
                id: row.id.clone(),
                display_name: row.display_name.clone(),
                body: row.text.clone(),
            };
            let channel_click = channel.clone();
            let on_open = on_open.clone();
            v_flex()
                .id(("archive-row", ix))
                .cursor_pointer()
                .hover(|s| s.bg(alt_bg))
                .px_3()
                .py_1()
                .border_b_1()
                .border_color(border_color)
                .on_click(move |_: &ClickEvent, window, cx| {
                    on_open(channel_click.clone(), target.clone(), window, cx)
                })
                .child(
                    div()
                        .text_xs()
                        .text_color(colors.muted_foreground)
                        .child(format!("#{channel}")),
                )
                .child(div().w_full().min_w_0().child(ChatLine::new(
                    ("archive-line", ix + ARCHIVE_ROW_OFFSET),
                    items,
                )))
                .into_any_element()
        })
        .collect();
    div()
        .id("archive-panel")
        .absolute()
        .top_4()
        .bottom_4()
        .right_4()
        .w(px(420.0))
        .occlude()
        .flex()
        .flex_col()
        .overflow_hidden()
        .bg(colors.background)
        .border_1()
        .border_color(colors.border)
        .rounded_lg()
        .shadow_lg()
        .child(
            h_flex()
                .px_3()
                .py_2()
                .items_center()
                .justify_between()
                .border_b_1()
                .border_color(colors.border)
                .child(
                    div()
                        .text_sm()
                        .text_color(colors.foreground)
                        .child("Mentions"),
                )
                .child(
                    div()
                        .id("archive-close")
                        .px_1()
                        .rounded_sm()
                        .cursor_pointer()
                        .text_color(colors.muted_foreground)
                        .hover(|s| s.bg(colors.border))
                        .child("×")
                        .on_click(move |_: &ClickEvent, window, cx| on_close_btn(window, cx)),
                ),
        )
        .child(
            div()
                .id("archive-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .track_scroll(&scroll)
                .children(rows),
        )
        .into_any_element()
}

#[derive(Clone)]
struct LineRow {
    id: String,
    /// Sent time in unix milliseconds, 0 when unknown.
    ts: u64,
    display_name: String,
    login: String,
    user_id: String,
    color: Option<String>,
    badges: Vec<String>,
    fragments: Vec<Fragment>,
    mentions_me: bool,
    own: bool,
    /// The replied-to message when this message is a reply.
    reply: Option<chat::ReplyRef>,
    /// Plain text of the message.
    text: String,
    /// The sender's first message in this channel.
    first_msg: bool,
    /// Deleted message, or a message from a banned/timed-out user: shown
    /// dimmed.
    deleted: bool,
    /// A system notice (moderation action) rather than a chat message.
    system: bool,
    /// An `/me` action message: no colon after the name, sender-coloured
    /// text.
    action: bool,
    /// A `/announce` message with its colour name (`PRIMARY` when none).
    announcement: Option<String>,
    /// Set when the line is a message held by AutoMod for review.
    automod: Option<chat::AutoModInfo>,
    /// Position of the line in its list, stable while older lines are trimmed
    /// off the front (the chat transcript numbers from `ChatTab::line_base`):
    /// the alternating row background's stripe, the hovered-row match and the
    /// row's element ids all key off it, so a row keeps its background and its
    /// hovered state as the list shifts under it.
    stream_ix: usize,
}

impl From<crate::chat::Line> for LineRow {
    fn from(l: crate::chat::Line) -> Self {
        Self {
            id: l.id,
            ts: l.ts,
            display_name: l.display_name,
            login: l.login,
            user_id: l.user_id,
            color: l.color,
            badges: l.badges,
            fragments: l.fragments,
            mentions_me: l.mentions_me,
            own: l.own,
            reply: l.reply,
            text: l.text,
            first_msg: l.first_msg,
            deleted: l.deleted,
            system: l.system,
            action: l.action,
            announcement: l.announcement,
            automod: l.automod,
            stream_ix: 0,
        }
    }
}

/// Thread-panel row indices are offset so they do not collide with the chat
/// list's stream indices.
const THREAD_ROW_OFFSET: usize = 1_000_000;

/// The popup panel showing a reply thread's messages.
#[allow(clippy::too_many_arguments)]
fn render_thread_panel(
    thread: ThreadView,
    hovered_row: Option<usize>,
    user_colors: Rc<std::collections::HashMap<String, String>>,
    alt_bg: Hsla,
    border_color: Hsla,
    link_color: Hsla,
    on_reply: &OnReplyFn,
    on_thread: &OnThreadFn,
    on_copy_send: &OnThreadFn,
    on_row_hover: &OnRowHoverFn,
    on_mod_click: &ModClickFn,
    on_name_click: &NameClickFn,
    on_close: &OnCloseFn,
    colors: &gpui_kit::component::theme::ThemeColor,
    cx: &mut gpui_kit::App,
) -> AnyElement {
    let on_close_btn = on_close.clone();
    let scroll = thread.scroll.clone();
    let rows: Vec<AnyElement> = thread
        .rows
        .iter()
        .map(|row| {
            let row_ix = row.stream_ix;
            let no_automod: AutoModActionFn = Rc::new(|_, _, _, _| {});
            render_line(
                row_ix,
                hovered_row == Some(row_ix),
                row,
                &user_colors,
                alt_bg,
                border_color,
                link_color,
                on_reply,
                on_thread,
                on_copy_send,
                on_row_hover,
                on_mod_click,
                on_name_click,
                &no_automod,
                false,
                cx,
            )
        })
        .collect();
    div()
        .id("thread-panel")
        .absolute()
        .top_4()
        .bottom_4()
        .right_4()
        .w(px(420.0))
        .occlude()
        .flex()
        .flex_col()
        .overflow_hidden()
        .bg(colors.background)
        .border_1()
        .border_color(colors.border)
        .rounded_lg()
        .shadow_lg()
        .child(
            h_flex()
                .px_3()
                .py_2()
                .items_center()
                .justify_between()
                .border_b_1()
                .border_color(colors.border)
                .child(
                    div()
                        .text_sm()
                        .text_color(colors.foreground)
                        .child("Thread"),
                )
                .child(
                    div()
                        .id("thread-close")
                        .px_1()
                        .rounded_sm()
                        .cursor_pointer()
                        .text_color(colors.muted_foreground)
                        .hover(|s| s.bg(colors.border))
                        .child("×")
                        .on_click(move |_: &ClickEvent, window, cx| on_close_btn(window, cx)),
                ),
        )
        .child(
            div()
                .id("thread-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .track_scroll(&scroll)
                .children(rows),
        )
        .into_any_element()
}

/// Minimum contrast ratio (WCAG AA for normal text) a nickname is shown with.
const MIN_CONTRAST: f32 = 4.5;

/// WCAG relative luminance of a colour (sRGB, 0..1 range, alpha ignored).
fn luminance(c: Hsla) -> f32 {
    let rgb = c.to_rgb();
    let lin = |v: f32| {
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * lin(rgb.r) + 0.7152 * lin(rgb.g) + 0.0722 * lin(rgb.b)
}

/// WCAG contrast ratio between two colours (1..21).
fn contrast_ratio(a: Hsla, b: Hsla) -> f32 {
    let (la, lb) = (luminance(a), luminance(b));
    let (hi, lo) = if la > lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

/// Returns `color` adjusted so it stays readable on `bg`: if its contrast is
/// below [`MIN_CONTRAST`], its lightness is moved toward white (on dark
/// backgrounds) or black (on light ones) just far enough to pass, keeping
/// hue and saturation.
fn readable_on(color: Hsla, bg: Hsla) -> Hsla {
    // Memoised: this runs for every visible row on every frame.
    fn bits(c: Hsla) -> [u32; 4] {
        [c.h.to_bits(), c.s.to_bits(), c.l.to_bits(), c.a.to_bits()]
    }
    type ReadableCache = std::cell::RefCell<std::collections::HashMap<([u32; 4], [u32; 4]), Hsla>>;
    let key = (bits(color), bits(bg));
    thread_local! {
        static CACHE: ReadableCache = std::cell::RefCell::new(std::collections::HashMap::new());
    }
    if let Some(cached) = CACHE.with(|c| c.borrow().get(&key).copied()) {
        return cached;
    }
    let result = readable_on_uncached(color, bg);
    CACHE.with(|c| {
        let mut cache = c.borrow_mut();
        if cache.len() > 4096 {
            cache.clear();
        }
        cache.insert(key, result);
    });
    result
}

fn readable_on_uncached(color: Hsla, bg: Hsla) -> Hsla {
    if contrast_ratio(color, bg) >= MIN_CONTRAST {
        return color;
    }
    // Luminance at which white and black give the same contrast against `bg`.
    let lighten = luminance(bg) <= 0.1791;
    let (mut lo, mut hi) = (0.0f32, 1.0f32);
    for _ in 0..16 {
        let mid = (lo + hi) / 2.0;
        let passes = contrast_ratio(
            Hsla {
                l: mid,
                a: 1.0,
                ..color
            },
            bg,
        ) >= MIN_CONTRAST;
        if passes == lighten {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    Hsla {
        l: if lighten { hi } else { lo },
        a: 1.0,
        ..color
    }
}

/// Builds the inline items of a message row — badges, the coloured nickname
/// and the message fragments (mentions, links, emotes) — with text colours
/// adjusted to stay readable on `row_bg`. Shared by the chat list and the
/// reply-to-mention autocomplete popup.
fn line_items(
    row: &LineRow,
    row_bg: Hsla,
    user_colors: &std::collections::HashMap<String, String>,
    link_color: Hsla,
    cx: &mut gpui_kit::App,
) -> Vec<crate::chatline::LineItem> {
    use crate::chatline::LineItem;
    // Message text uses the theme's foreground (the "Text" colour in the
    // Theme settings), kept readable on the row background.
    let text_color = readable_on(cx.theme().colors.foreground, row_bg);
    let link_color = readable_on(link_color, row_bg);
    let name_color = readable_on(
        row.color
            .as_deref()
            .and_then(chat::parse_color)
            .unwrap_or(gpui::hsla(0.0, 0.0, 0.7, 1.0)),
        row_bg,
    );

    let mut items: Vec<LineItem> = Vec::new();
    // The message's time of day in the configured format, muted grey,
    // before the badges.
    let timestamp_format =
        crate::chat::TimestampFormat::from_key(&config::settings().timestamp_format);
    if row.ts != 0 && timestamp_format != crate::chat::TimestampFormat::Disabled {
        let time_color = readable_on(cx.theme().colors.muted_foreground, row_bg);
        // Plain proportional text: no fixed column.
        items.push(LineItem::Text {
            text: format!("{} ", chat::format_time_with(row.ts, timestamp_format)).into(),
            color: time_color,
            bold: false,
            tabular: true,
            link: None,
            tag: None,
        });
    }
    if row.system {
        // A moderation notice: muted, no name prefix, no badges.
        let muted = readable_on(gpui::hsla(0.0, 0.0, 0.55, 1.0), row_bg);
        items.push(LineItem::Text {
            text: row.text.clone().into(),
            color: muted,
            bold: false,
            tabular: false,
            link: None,
            tag: None,
        });
        return items;
    }
    for url in &row.badges {
        items.push(LineItem::Atom {
            source: crate::image_cache::image_source(url, cx),
            width: px(18.0),
            height: px(18.0),
            overlay: false,
            text: None,
            tag: None,
            tooltip: None,
        });
    }
    // `/me` actions have no colon after the name and are coloured like the
    // name (the whole message is the sender's emote).
    let message_color = if row.action { name_color } else { text_color };
    // The sender's name is clickable: clicking it inserts a mention of them
    // into the message box at the cursor (the tag `name:<display
    // name>` carries the message id and text for Shift+click, which starts a
    // reply, and is handled by `on_name_click`). The `: ` (or space for `/me`)
    // after it is separate so only the name itself is clickable.
    if row.login.is_empty() {
        items.push(LineItem::Text {
            text: if row.action {
                format!("{} ", row.display_name)
            } else {
                format!("{}: ", row.display_name)
            }
            .into(),
            color: name_color,
            bold: true,
            tabular: false,
            link: None,
            tag: None,
        });
    } else {
        items.push(LineItem::Text {
            text: row.display_name.clone().into(),
            color: name_color,
            bold: true,
            tabular: false,
            link: None,
            // The display name (with its original casing) is what gets
            // mentioned when the name is clicked; the message id and body
            // follow (separated by `\u{1f}`, which cannot occur in chat
            // text) for Shift+click to reply.
            tag: Some(
                format!(
                    "name:{}\u{1f}{}\u{1f}{}",
                    row.display_name, row.id, row.text
                )
                .into(),
            ),
        });
        items.push(LineItem::Text {
            text: if row.action { " " } else { ": " }.into(),
            color: name_color,
            bold: true,
            tabular: false,
            link: None,
            tag: None,
        });
    }
    // Blocked terms of a held AutoMod message are highlighted in red.
    let (blocked, blocked_color) = match &row.automod {
        Some(automod) if !automod.blocked.is_empty() => (
            automod.blocked.clone(),
            Some(readable_on(Hsla::from(gpui::rgb(0xe78284u32)), row_bg)),
        ),
        _ => (Vec::new(), None),
    };
    push_fragments(
        &mut items,
        &row.fragments,
        message_color,
        link_color,
        user_colors,
        row_bg,
        &blocked,
        blocked_color,
        cx,
    );
    items
}

/// Splits `text` into runs of plain text and the occurrences of any of
/// `terms` (case-insensitive), marking the matched runs `true`.
fn split_highlighted(text: &str, terms: &[String]) -> Vec<(String, bool)> {
    let chars: Vec<char> = text.chars().collect();
    let terms: Vec<Vec<char>> = terms
        .iter()
        .filter(|t| !t.is_empty())
        .map(|t| t.chars().collect())
        .collect();
    let mut out: Vec<(String, bool)> = Vec::new();
    let mut plain = String::new();
    let mut i = 0;
    while i < chars.len() {
        let mut matched = None;
        for term in &terms {
            if i + term.len() <= chars.len()
                && (0..term.len()).all(|k| chars[i + k].to_lowercase().eq(term[k].to_lowercase()))
            {
                matched = Some(term.len());
                break;
            }
        }
        match matched {
            Some(len) => {
                if !plain.is_empty() {
                    out.push((std::mem::take(&mut plain), false));
                }
                out.push((chars[i..i + len].iter().collect(), true));
                i += len;
            }
            None => {
                plain.push(chars[i]);
                i += 1;
            }
        }
    }
    if !plain.is_empty() {
        out.push((plain, false));
    }
    if out.is_empty() && !text.is_empty() {
        out.push((text.to_string(), false));
    }
    out
}

/// Adds a message's fragments (text, links, mentions, emotes) as inline
/// items; mentions take the mentioned user's chat colour.
#[allow(clippy::too_many_arguments)]
fn push_fragments(
    items: &mut Vec<crate::chatline::LineItem>,
    fragments: &[Fragment],
    message_color: Hsla,
    link_color: Hsla,
    user_colors: &std::collections::HashMap<String, String>,
    row_bg: Hsla,
    blocked: &[String],
    blocked_color: Option<Hsla>,
    cx: &mut gpui_kit::App,
) {
    use crate::chatline::LineItem;
    for frag in fragments {
        match frag {
            Fragment::Text(t) => {
                // Highlight occurrences of blocked terms (AutoMod holds).
                let Some(hit_color) = blocked_color.filter(|_| !blocked.is_empty()) else {
                    items.push(LineItem::Text {
                        text: t.clone().into(),
                        color: message_color,
                        bold: false,
                        tabular: false,
                        link: None,
                        tag: None,
                    });
                    continue;
                };
                for (piece, hit) in split_highlighted(t, blocked) {
                    items.push(LineItem::Text {
                        text: piece.into(),
                        color: if hit { hit_color } else { message_color },
                        bold: hit,
                        tabular: false,
                        link: None,
                        tag: None,
                    });
                }
            }
            Fragment::Link { url, text } => {
                // A blocked link (AutoMod `blocked_link` hold) is highlighted
                // too.
                let hit_color = blocked_color.filter(|_| !blocked.is_empty());
                let Some(hit_color) = hit_color else {
                    items.push(LineItem::Text {
                        text: text.clone().into(),
                        color: link_color,
                        bold: false,
                        tabular: false,
                        link: Some(url.clone().into()),
                        tag: None,
                    });
                    continue;
                };
                for (piece, hit) in split_highlighted(text, blocked) {
                    items.push(LineItem::Text {
                        text: piece.into(),
                        color: if hit { hit_color } else { link_color },
                        bold: hit,
                        tabular: false,
                        link: Some(url.clone().into()),
                        tag: None,
                    });
                }
            }
            Fragment::Mention { text, login } => {
                // An @mention is shown bold in the mentioned user's chat
                // colour when that user has been seen in chat (unless the
                // setting turns that off); otherwise it keeps the ordinary
                // message text colour.
                let color = if crate::config::settings().mention_username_colors {
                    user_colors
                        .get(login)
                        .and_then(|c| chat::parse_color(c))
                        .map(|c| readable_on(c, row_bg))
                        .unwrap_or(message_color)
                } else {
                    message_color
                };
                items.push(LineItem::Text {
                    text: text.clone().into(),
                    color,
                    bold: true,
                    tabular: false,
                    link: None,
                    tag: None,
                })
            }
            Fragment::Emote {
                name,
                url,
                width,
                height,
                zero_width,
                source: source_kind,
                scope,
            } => {
                // Emotes display at their natural pixel height, capped at
                // 32px (upscaling smaller ones), keeping their aspect ratio.
                let h = if *height > 0 {
                    (*height as f32).min(32.0)
                } else {
                    32.0
                };
                let w = if *height > 0 && *width > 0 {
                    h * (*width as f32) / (*height as f32)
                } else {
                    h
                };
                // Without an image URL, or when its image is not available
                // locally yet / never downloaded (e.g. the emote set could not
                // be fetched because of connection problems), show the emote's
                // plain name as text instead of an empty atom. Overlay spacing
                // is kept as-is so the copy text matches the message.
                let source = crate::image_cache::image_source(url, cx);
                let has_image = match &source {
                    gpui_kit::ImageSource::Resource(resource) => match resource {
                        gpui_kit::Resource::Uri(_) => crate::image_cache::is_cached(url),
                        _ => true,
                    },
                    gpui_kit::ImageSource::Render(_) | gpui_kit::ImageSource::Image(_) => true,
                    gpui_kit::ImageSource::Custom(_) => false,
                };
                if !url.is_empty() && has_image {
                    // A zero-width emote overlays the emote before it; the
                    // whitespace between them was hidden for display but belongs
                    // to the message text, so it is kept when copying.
                    let copy_text = if *zero_width {
                        format!(" {name}")
                    } else {
                        name.clone()
                    };
                    items.push(LineItem::Atom {
                        source,
                        width: px(w),
                        height: px(h),
                        overlay: *zero_width,
                        text: Some(copy_text.into()),
                        tag: None,
                        tooltip: Some(
                            crate::emote_tip::EmoteTip::emote_scoped(
                                name.clone(),
                                *source_kind,
                                scope.clone(),
                                url,
                            )
                            .with_aspect(*width, *height),
                        ),
                    })
                } else {
                    let text = if *zero_width {
                        format!(" {name}")
                    } else {
                        name.clone()
                    };
                    items.push(LineItem::Text {
                        text: text.into(),
                        color: message_color,
                        bold: false,
                        tabular: false,
                        link: None,
                        tag: None,
                    })
                }
            }
            Fragment::Emoji { code, tone } => {
                let Some(emoji) = crate::emoji::by_code(code) else {
                    items.push(LineItem::Text {
                        text: crate::emoji::glyph(code).into(),
                        color: message_color,
                        bold: false,
                        tabular: false,
                        link: None,
                        tag: None,
                    });
                    continue;
                };
                let glyph = crate::emoji::resolve_glyph(emoji, *tone);
                let style = crate::emoji::Style::from_key(&crate::config::settings().emoji_style);
                // Native style (or an emoji without an image): draw the
                // unicode glyph as text, like the emote panel does.
                let Some(url) = crate::emoji::variant_image_url(emoji, *tone, style) else {
                    items.push(LineItem::Text {
                        text: glyph.into(),
                        color: message_color,
                        bold: false,
                        tabular: false,
                        link: None,
                        tag: None,
                    });
                    continue;
                };
                let source = crate::image_cache::image_source(&url, cx);
                let has_image = match &source {
                    gpui_kit::ImageSource::Resource(resource) => match resource {
                        gpui_kit::Resource::Uri(_) => crate::image_cache::is_cached(&url),
                        _ => true,
                    },
                    gpui_kit::ImageSource::Render(_) | gpui_kit::ImageSource::Image(_) => true,
                    gpui_kit::ImageSource::Custom(_) => false,
                };
                if has_image {
                    // Emoji images are square and drawn at 1.5× the chat font
                    // size (the FFZ convention), so they scale with the text.
                    let h = (crate::config::settings().font_size * 1.5).max(8.0);
                    items.push(LineItem::Atom {
                        source,
                        width: px(h),
                        height: px(h),
                        overlay: false,
                        text: Some(glyph.into()),
                        tag: None,
                        tooltip: Some(crate::emote_tip::EmoteTip::emoji(emoji, *tone, style)),
                    })
                } else {
                    // Until the image lands (or if it never does), fall back
                    // to the glyph so the message is readable.
                    items.push(LineItem::Text {
                        text: glyph.into(),
                        color: message_color,
                        bold: false,
                        tabular: false,
                        link: None,
                        tag: None,
                    });
                }
            }
        }
    }
}

/// The theme/settings-derived colours and toggles a chat row is rendered
/// with. Computed once per row, shared by the headers, the message and the
/// row background so they cannot drift apart.
struct RowStyle {
    /// The background painted behind the message text (base background with
    /// any highlight blended in); used to keep text colours readable.
    row_bg: Hsla,
    /// The highlight tint painted over the row, if any (blended by the
    /// element, not part of `row_bg`).
    tint: Option<Hsla>,
    /// The plain alternating background (when `alternating_rows` is on).
    alt_bg: Hsla,
    /// Whether this row is on an odd stripe and gets the alternating
    /// background.
    alternate: bool,
    announcement_color: Option<Hsla>,
    link_color: Hsla,
    border_color: Hsla,
    separators: bool,
}

/// All callbacks and settings a chat row needs to build its buttons and
/// hover behaviour. Groups the arguments so `render_line` and its helpers do
/// not take a dozen parameters each.
struct LineCtx<'a> {
    user_colors: &'a std::collections::HashMap<String, String>,
    on_reply: &'a OnReplyFn,
    on_thread: &'a OnThreadFn,
    on_copy_send: &'a OnThreadFn,
    on_name_click: &'a NameClickFn,
    on_automod: &'a AutoModActionFn,
}

/// The row background: announcement tint wins, then AutoMod, then our own
/// message, first-time chatter, mentions and finally the alternating row.
fn row_style(
    row: &LineRow,
    alt_bg: Hsla,
    border_color: Hsla,
    link_color: Hsla,
    cx: &mut gpui_kit::App,
) -> RowStyle {
    let settings = config::settings();
    let own_tint = config::parse_hex_color(&settings.own_color)
        .unwrap_or(Hsla::from(gpui::rgb(0xa6d189u32)))
        .opacity(0.18);
    let mention_tint = config::parse_hex_color(&settings.mention_color)
        .unwrap_or(Hsla::from(gpui::rgb(0xe78284u32)))
        .opacity(0.20);
    let first_msg_tint = Hsla::from(gpui::rgb(0xca9ee6u32)).opacity(0.18);
    let automod_tint = Hsla::from(gpui::rgb(0x8caaeeu32)).opacity(0.18);
    let highlight_own = settings.highlight_own;
    let highlight_mentions = settings.highlight_mentions;
    let alternating = settings.alternating_rows;
    let announcement_color: Option<Hsla> = row.announcement.as_deref().map(|name| {
        match name {
            "BLUE" => gpui::rgb(0x8caaeeu32),
            "GREEN" => gpui::rgb(0xa6d189u32),
            "ORANGE" => gpui::rgb(0xef9f76u32),
            "PURPLE" => gpui::rgb(0xca9ee6u32),
            _ => gpui::rgb(0x81c8beu32),
        }
        .into()
    });
    let base_bg = cx.theme().colors.background;
    // The tint painted over the row, highest priority first.
    let tint = if let Some(color) = announcement_color {
        Some(color.opacity(0.22))
    } else if row.automod.is_some() {
        Some(automod_tint)
    } else if row.own && highlight_own {
        Some(own_tint)
    } else if !row.own && row.first_msg {
        Some(first_msg_tint)
    } else if !row.own && row.mentions_me && highlight_mentions {
        Some(mention_tint)
    } else {
        None
    };
    let row_bg = tint.map_or(base_bg, |t| base_bg.blend(t));
    RowStyle {
        row_bg,
        tint,
        alt_bg,
        alternate: alternating && row.stream_ix % 2 == 1 && tint.is_none(),
        announcement_color,
        link_color,
        border_color,
        separators: settings.message_separators,
    }
}

/// Header for a reply: clicking the sender name opens the thread; the message
/// text is not a link.
fn reply_header(
    ix: usize,
    reply: &chat::ReplyRef,
    muted_color: Hsla,
    link_color: Hsla,
    on_thread: &OnThreadFn,
) -> AnyElement {
    let thread_id = reply.thread_id.clone();
    let on_thread = on_thread.clone();
    div()
        .w_full()
        .min_w_0()
        .truncate()
        .pb(px(2.0))
        .text_xs()
        .text_color(muted_color)
        .flex()
        .gap_1()
        .items_center()
        .child(
            div()
                .flex_none()
                .child(gpui_kit::component::Icon::new(
                    gpui_kit::assets::IconName::MessageCircleReply,
                ))
                .text_color(muted_color),
        )
        .child(
            div()
                .id(("reply-header-name", ix))
                .flex_none()
                .cursor_pointer()
                .hover(|s| s.text_color(link_color))
                .child(format!("Replying to {}:", reply.display_name))
                .on_click(move |_: &ClickEvent, window, cx| {
                    on_thread(thread_id.clone(), window, cx)
                }),
        )
        .child(div().min_w_0().truncate().child(reply.body.clone()))
        .into_any_element()
}

/// AutoMod header above a held message: the reason and the review buttons
/// (Catppuccin Frappé: green allow, yellow deny, red ban). Once it is decided
/// the buttons are replaced by the resulting status.
fn automod_header(
    ix: usize,
    automod: &chat::AutoModInfo,
    muted_color: Hsla,
    on_automod: &AutoModActionFn,
    cx: &mut gpui_kit::App,
) -> AnyElement {
    use gpui_kit::component::button::ButtonCustomVariant;
    let reason = automod.reason.replace('_', " ");
    let header = h_flex()
        .w_full()
        .min_w_0()
        .gap_2()
        .items_center()
        .pb(px(2.0))
        .text_xs()
        .text_color(muted_color)
        .child(
            h_flex()
                .min_w_0()
                .gap_1()
                .items_center()
                // "Automod" in Catppuccin Frappé mauve (purple).
                .child(
                    div()
                        .flex_none()
                        .text_color(Hsla::from(gpui::rgb(0xca9ee6u32)))
                        .child("Automod"),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .child(format!("held a message for reason: {reason}")),
                ),
        )
        .child(div().flex_1());
    let colored = |label: &'static str, id, color: Hsla, action: AutoModAction| {
        let msg_id = automod.msg_id.clone();
        let on_action = on_automod.clone();
        let variant = ButtonCustomVariant::new(cx)
            .color(color)
            .foreground(color)
            .hover(color.opacity(0.35))
            .active(color.opacity(0.5));
        Button::new(id)
            .xsmall()
            .label(label)
            .custom(variant)
            .on_click(move |_: &ClickEvent, window, cx| on_action(&msg_id, action, window, cx))
    };
    match automod.status {
        chat::AutoModStatus::Pending => header
            .child(colored(
                "Allow",
                ("automod-allow", ix),
                Hsla::from(gpui::rgb(0xa6d189u32)),
                AutoModAction::Allow,
            ))
            .child(colored(
                "Deny",
                ("automod-deny", ix),
                Hsla::from(gpui::rgb(0xe5c890u32)),
                AutoModAction::Deny,
            ))
            .child(colored(
                "Ban",
                ("automod-ban", ix),
                Hsla::from(gpui::rgb(0xe78284u32)),
                AutoModAction::Ban,
            )),
        status => header.child(match status {
            chat::AutoModStatus::Allowed => "Allowed",
            chat::AutoModStatus::Denied => "Denied",
            chat::AutoModStatus::Pending => "",
        }),
    }
    .into_any_element()
}

/// Announcement header: the coloured "Announcement" label above a `/announce`
/// message.
fn announcement_header(color: Hsla, row_bg: Hsla, muted_color: Hsla) -> AnyElement {
    h_flex()
        .w_full()
        .min_w_0()
        .gap_1()
        .items_center()
        .pb(px(2.0))
        .text_xs()
        .text_color(muted_color)
        .child(
            div()
                .flex_none()
                .text_color(readable_on(color, row_bg))
                .child("Announcement"),
        )
        .into_any_element()
}

/// Full-width badge above a first-time chatter's message.
fn first_msg_header(muted_color: Hsla) -> AnyElement {
    div()
        .w_full()
        .min_w_0()
        .truncate()
        .pb(px(2.0))
        .text_xs()
        .text_color(muted_color)
        .child("First time chatter")
        .into_any_element()
}

/// The message itself plus any image / clip preview below it.
fn message_body(
    ix: usize,
    row: &LineRow,
    row_style: &RowStyle,
    ctx: &LineCtx<'_>,
    external_emotes: bool,
    cx: &mut gpui_kit::App,
) -> AnyElement {
    use crate::chatline::ChatLine;
    let settings = config::settings();
    let items = line_items(
        row,
        row_style.row_bg,
        ctx.user_colors,
        row_style.link_color,
        cx,
    );
    let mut clip_preview = None;
    let preview = row
        .fragments
        .iter()
        .find_map(|fragment| match fragment {
            Fragment::Link { url, .. } => {
                if crate::preview::clip_slug(url).is_some() {
                    if !settings.preview_clips {
                        return None;
                    }
                    let clip = crate::preview::resolve_clip(url, cx)?;
                    clip_preview = Some(render_clip_card(ix, &clip, external_emotes, cx));
                    return None;
                }
                if !settings.preview_images {
                    return None;
                }
                crate::preview::resolve_preview_url(url, cx)
            }
            _ => None,
        })
        .and_then(|url| preview_element(ix, url, external_emotes, cx));
    let on_name_click = ctx.on_name_click.clone();
    div()
        .flex_1()
        .min_w_0()
        .child(
            ChatLine::new(("chat-line", ix), items)
                .external_emotes(external_emotes)
                .on_tag_click(
                    // Clicking the sender's name inserts a mention of them into
                    // the message box at the cursor; Shift+click starts a reply
                    // to their message instead.
                    move |tag, _pos, modifiers, window, cx| {
                        if let Some(rest) = tag.strip_prefix("name:") {
                            let mut parts = rest.splitn(3, '\u{1f}');
                            let name = parts.next().unwrap_or_default().to_string();
                            let id = parts.next().unwrap_or_default().to_string();
                            let body = parts.next().unwrap_or_default().to_string();
                            cx.stop_propagation();
                            let target = ReplyTarget {
                                id,
                                display_name: name.clone(),
                                body,
                            };
                            on_name_click(&name, target, modifiers.shift, window, cx);
                        }
                    },
                ),
        )
        .when_some(clip_preview, |el, card| el.child(card))
        .when_some(preview, |el, preview| {
            el.child(div().pt(px(2.0)).child(preview))
        })
        .into_any_element()
}

/// The image preview below a message: a placeholder until the image is
/// downloaded and decoded, nothing when that fails. Clicking the image opens
/// the full-size one in its own window; Esc closes it.
fn preview_element(
    ix: usize,
    url: String,
    external_emotes: bool,
    cx: &mut gpui_kit::App,
) -> Option<AnyElement> {
    use crate::preview::Preview;
    let (path, width, height) = match crate::preview::preview(&url, cx) {
        Preview::Loading => return Some(preview_placeholder(300.0, 170.0, cx)),
        Preview::Ready {
            path,
            width,
            height,
        } => (path, width, height),
        Preview::Failed => return None,
    };
    let resource = gpui_kit::Resource::from(path);
    match crate::image_cache::preview_decoded(&resource, cx) {
        // The size is known by now: keeping it avoids a jump when an image
        // is decoded again after scrolling back to it.
        None => return Some(preview_placeholder(width, height, cx)),
        Some(false) => return None,
        Some(true) => {}
    }
    let atom = crate::chatline::LineItem::Atom {
        source: gpui_kit::ImageSource::Resource(resource),
        width: px(width),
        height: px(height),
        overlay: false,
        text: None,
        tag: Some(url.clone().into()),
        tooltip: None,
    };
    Some(
        crate::chatline::ChatLine::new(("chat-preview", ix), vec![atom])
            .external_emotes(external_emotes)
            .on_tag_click(move |tag, _pos, _modifiers, window, cx| {
                if tag == url {
                    crate::image_viewer::open(tag, Some(window.window_handle()), cx);
                }
            })
            .into_any_element(),
    )
}

/// The dashed outline with an image icon shown while a preview loads.
fn preview_placeholder(width: f32, height: f32, cx: &mut gpui_kit::App) -> AnyElement {
    let colors = cx.theme().colors;
    v_flex()
        .w(px(width))
        .h(px(height))
        .items_center()
        .justify_center()
        .overflow_hidden()
        .border_1()
        .border_dashed()
        .border_color(colors.border)
        .rounded(cx.theme().radius_lg)
        .text_color(readable_on(colors.muted_foreground, colors.background))
        .child(gpui_kit::component::Icon::new(
            gpui_kit::assets::IconName::Image,
        ))
        .into_any_element()
}

/// The hover action buttons (Reply / Copy / Copy & send). They float over the
/// top-right of the message without taking any layout space, so the message
/// never reflows when the buttons appear or disappear.
fn hover_buttons(
    ix: usize,
    hovered: bool,
    row: &LineRow,
    row_bg: Hsla,
    ctx: &LineCtx<'_>,
    cx: &mut gpui_kit::App,
) -> Option<AnyElement> {
    if !hovered || row.system || row.automod.is_some() {
        return None;
    }
    let target = ReplyTarget {
        id: row.id.clone(),
        display_name: row.display_name.clone(),
        body: row.text.clone(),
    };
    let on_reply = ctx.on_reply.clone();
    // The buttons sit on a solid strip painted in the row's own background, so
    // they never let the message text show through. The buttons themselves
    // have no hover/active fill at all (custom variant with the strip colour
    // in every state): a hover-dependent button background re-renders the
    // button subtree inside the floating overlay and made it flicker.
    let button = |id, icon| {
        use gpui_kit::component::button::ButtonCustomVariant;
        Button::new(id)
            .xsmall()
            .icon(gpui_kit::component::Icon::new(icon))
            .custom(
                ButtonCustomVariant::new(cx)
                    .color(row_bg)
                    .foreground(cx.theme().colors.foreground)
                    .hover(row_bg)
                    .active(row_bg)
                    .hover_foreground(cx.theme().colors.foreground),
            )
    };
    Some(
        h_flex()
            .absolute()
            .top_1()
            .right_3()
            // Solid, opaque strip matching the row background so the buttons
            // stay readable over text. No `.occlude()`: the buttons themselves
            // register their own hitboxes, and an occluding strip made the
            // row's hover listener see the pointer leave the row when it
            // entered the buttons (the row then unmounted them -> flicker).
            .bg(row_bg)
            .rounded_md()
            .gap_1()
            .child(
                button(("reply-btn", ix), gpui_kit::assets::IconName::CornerUpLeft)
                    .tooltip("Reply")
                    .on_click(move |_: &ClickEvent, window, cx| {
                        on_reply(target.clone(), window, cx)
                    }),
            )
            .child({
                let text = row.text.clone();
                button(("copy-btn", ix), gpui_kit::assets::IconName::Copy)
                    .tooltip("Copy message")
                    .on_click(move |_: &ClickEvent, _window, cx| {
                        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(text.clone()));
                    })
            })
            .child({
                let text = row.text.clone();
                let on_copy_send = ctx.on_copy_send.clone();
                button(("copy-send-btn", ix), gpui_kit::assets::IconName::Send)
                    .tooltip("Copy message and send it in this channel")
                    .on_click(move |_: &ClickEvent, window, cx| {
                        on_copy_send(text.clone(), window, cx)
                    })
            })
            .into_any_element(),
    )
}

#[allow(clippy::too_many_arguments)]
fn render_line(
    ix: usize,
    hovered: bool,
    row: &LineRow,
    user_colors: &std::collections::HashMap<String, String>,
    alt_bg: Hsla,
    border_color: Hsla,
    link_color: Hsla,
    on_reply: &OnReplyFn,
    on_thread: &OnThreadFn,
    on_copy_send: &OnThreadFn,
    on_row_hover: &OnRowHoverFn,
    on_mod_click: &ModClickFn,
    on_name_click: &NameClickFn,
    on_automod: &AutoModActionFn,
    external_emotes: bool,
    cx: &mut gpui_kit::App,
) -> AnyElement {
    let muted_color = cx.theme().colors.muted_foreground;
    let style = row_style(row, alt_bg, border_color, link_color, cx);
    let ctx = LineCtx {
        user_colors,
        on_reply,
        on_thread,
        on_copy_send,
        on_name_click,
        on_automod,
    };
    let is_system = row.system;
    let on_row_hover = on_row_hover.clone();

    // The background actually painted behind the row: the alternating row
    // background when it applies, otherwise the row tint over the base. The
    // floating button strip is painted in this same colour so it blends in.
    let painted_bg = if style.alternate {
        style.alt_bg
    } else {
        style
            .tint
            .map_or(style.row_bg, |t| cx.theme().colors.background.blend(t))
    };
    let buttons = hover_buttons(ix, hovered, row, painted_bg, &ctx, cx);
    let mod_target = ModTarget {
        login: row.login.clone(),
        display_name: row.display_name.clone(),
        id: row.id.clone(),
        user_id: row.user_id.clone(),
        own: row.own,
    };
    // Ctrl+Option (Control+Alt) + click anywhere on a message opens the
    // moderation popup for its sender. On macOS GPUI reports a Ctrl+click as
    // a right-button click with `control` cleared, so there the gesture is a
    // right click with Option held.
    let on_mod_click = on_mod_click.clone();
    let mod_click = {
        let on_mod_click = on_mod_click.clone();
        let mod_target = mod_target.clone();
        move |position: Point<Pixels>, window: &mut Window, cx: &mut gpui_kit::App| {
            if !is_system {
                on_mod_click(mod_target.clone(), position, window, cx);
            }
        }
    };

    div()
        .id(("chat-row", ix))
        .on_hover(move |hovered: &bool, window, cx| {
            if !is_system {
                on_row_hover(ix, *hovered, window, cx);
            }
        })
        .on_click({
            let mod_click = mod_click.clone();
            move |event: &ClickEvent, window: &mut Window, cx: &mut gpui_kit::App| {
                // Ctrl+Option+click on macOS arrives as a right click
                // (handled below); elsewhere it stays a left click.
                if cfg!(not(target_os = "macos")) {
                    let modifiers = event.modifiers();
                    if modifiers.control && modifiers.alt {
                        cx.stop_propagation();
                        mod_click(event.position(), window, cx);
                    }
                }
            }
        })
        .on_mouse_up(
            MouseButton::Right,
            move |event: &MouseUpEvent, window, cx| {
                if cfg!(target_os = "macos") && event.modifiers.alt {
                    // Don't open the popup when a right click ends a text
                    // selection drag.
                    if gpui_kit::base::TextSelection::has_selection(window, cx) {
                        return;
                    }
                    cx.stop_propagation();
                    mod_click(event.position, window, cx);
                }
            },
        )
        .relative()
        .w_full()
        .min_w_0()
        .pl_1()
        .pr_3()
        .py_1()
        // Alternating row background: only when no highlight tint is set.
        .when(style.alternate, |el| el.bg(style.alt_bg))
        // Highlight tint painted over everything else.
        .when_some(style.tint, |el, tint| el.bg(tint))
        .when(row.deleted, |el| el.opacity(0.45))
        // A thin separator between messages.
        .when(style.separators, |el| {
            el.border_b_1().border_color(style.border_color)
        })
        .flex()
        .flex_col()
        .when_some(row.automod.as_ref(), |el, automod| {
            el.child(automod_header(ix, automod, muted_color, ctx.on_automod, cx))
        })
        .when_some(style.announcement_color, |el, color| {
            el.child(announcement_header(color, style.row_bg, muted_color))
        })
        .when(row.first_msg && !row.own, |el| {
            el.child(first_msg_header(muted_color))
        })
        .when_some(row.reply.as_ref(), |el, reply| {
            el.child(reply_header(
                ix,
                reply,
                muted_color,
                link_color,
                ctx.on_thread,
            ))
        })
        .child(
            h_flex()
                .w_full()
                .min_w_0()
                .items_start()
                .gap_1()
                .child(message_body(ix, row, &style, &ctx, external_emotes, cx)),
        )
        .children(buttons)
        .into_any_element()
}

/// The small live dot badge shown in a live tab's top-right corner. It is
/// absolutely positioned by the tab, so it never takes layout space.
fn live_dot() -> Div {
    div().size(px(7.0)).rounded_full().bg(gpui::rgb(0xff0000))
}

/// Whether a mention should play the notification sound: when the app is not
/// focused, or when the mention is in a tab other than the active one (so the
/// message is not on screen). A mention in the active tab of the focused
/// window is already being read and stays silent.
fn mention_sound_applies(tab_active: bool, window_active: bool) -> bool {
    !(tab_active && window_active)
}

/// Plays the notification sound when someone mentions us, debounced so a
/// burst of mentions does not stack sounds.
fn play_mention_sound(volume: f32) {
    let volume = effective_volume(volume);
    if volume <= 0.0 {
        return;
    }
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    static LAST: std::sync::OnceLock<Mutex<Option<Instant>>> = std::sync::OnceLock::new();
    let last = LAST.get_or_init(|| Mutex::new(None));
    if let Ok(mut last) = last.lock() {
        if last.is_some_and(|t| t.elapsed() < Duration::from_secs(2)) {
            return;
        }
        *last = Some(Instant::now());
    }
    let bytes = crate::config::mention_sound_bytes();

    use std::sync::OnceLock;
    // The output stream must stay alive, so keep one sink for the process and
    // queue a player onto its mixer for each play. Reopened if playback fails
    // (e.g. the output device changed).
    static MIXER: OnceLock<std::sync::Mutex<Option<rodio::MixerDeviceSink>>> = OnceLock::new();
    let mixer = MIXER.get_or_init(|| std::sync::Mutex::new(None));
    let Ok(mut mixer) = mixer.lock() else { return };
    if mixer.is_none() {
        // Not `open_default_sink`: it presets a fixed 2048-sample buffer, which
        // CoreAudio rejects (its max is 1024), so it fails on macOS. Xruns are
        // harmless for a short notification sound, so don't spam stderr.
        *mixer = rodio::DeviceSinkBuilder::from_default_device()
            .map(|b| {
                b.with_error_callback(|err| {
                    if err.kind() != rodio::CpalErrorKind::Xrun {
                        eprintln!("audio stream error: {err}");
                    }
                })
            })
            .and_then(|b| b.open_sink_or_fallback())
            .ok();
    }
    let Some(sink) = mixer.as_ref() else { return };
    let Ok(decoder) = rodio::Decoder::new(std::io::Cursor::new(bytes)) else {
        return;
    };
    use rodio::Source as _;
    sink.mixer().add(decoder.amplify(volume));
}

/// Clamps the mention-sound volume setting to 0..=1 (NaN counts as silent).
pub(crate) fn effective_volume(volume: f32) -> f32 {
    if volume.is_finite() {
        volume.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Checks that `path` decodes as audio, returning an error message otherwise.
pub(crate) fn validate_sound_file(path: &std::path::Path) -> Result<(), String> {
    let bytes = std::fs::read(path).map_err(|e| format!("Could not read file: {e}"))?;
    rodio::Decoder::new(std::io::Cursor::new(bytes))
        .map(|_| ())
        .map_err(|_| "Not a playable audio file (supported: WAV, MP3, FLAC, OGG, M4A)".to_string())
}

/// The mentions archive panel and its click-outside backdrop.
fn render_archive_overlay(
    archive: Option<ArchiveView>,
    styles: ChatRowStyles,
    colors: gpui_kit::component::theme::ThemeColor,
    cx: &mut Context<App>,
) -> Option<AnyElement> {
    let archive = archive?;
    let on_close: OnCloseFn = {
        let weak = cx.weak_entity();
        Rc::new(move |_window, cx| {
            if let Some(app) = weak.upgrade() {
                app.update(cx, |this, cx| this.close_archive(cx));
            }
        })
    };
    let on_open: OnOpenThreadFn = {
        let weak = cx.weak_entity();
        Rc::new(move |channel, target, window, cx| {
            if let Some(app) = weak.upgrade() {
                app.update(cx, |this, cx| {
                    this.reply_from_archive(channel, target, window, cx)
                });
            }
        })
    };
    let panel = render_archive_panel(
        archive,
        styles.alt_bg,
        styles.border,
        styles.link,
        &on_open,
        &on_close,
        &colors,
        cx,
    );
    let on_close_bg = on_close.clone();
    Some(
        div()
            .absolute()
            .inset_0()
            .id("archive-backdrop")
            .on_mouse_down(MouseButton::Left, move |_: &MouseDownEvent, window, cx| {
                on_close_bg(window, cx);
            })
            .child(panel)
            .into_any_element(),
    )
}

/// The pasta popup, centered, and its click-outside backdrop.
fn render_pasta_overlay(
    pasta: Option<PastaView>,
    colors: gpui_kit::component::theme::ThemeColor,
    cx: &mut Context<App>,
) -> Option<AnyElement> {
    let pasta = pasta?;
    let on_close: OnCloseFn = {
        let weak = cx.weak_entity();
        Rc::new(move |_window, cx| {
            if let Some(app) = weak.upgrade() {
                app.update(cx, |this, cx| this.close_pasta(cx));
            }
        })
    };
    let on_pick: OnPickFn = {
        let weak = cx.weak_entity();
        Rc::new(move |text, window, cx| {
            if let Some(app) = weak.upgrade() {
                app.update(cx, |this, cx| this.paste_pasta(text, window, cx));
            }
        })
    };
    let panel = render_pasta_popup(pasta, &on_pick, &on_close, &colors, cx);
    let on_close_bg = on_close.clone();
    Some(
        div()
            .absolute()
            .inset_0()
            .id("pasta-backdrop")
            .on_mouse_down(MouseButton::Left, move |_: &MouseDownEvent, window, cx| {
                on_close_bg(window, cx);
            })
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(panel),
            )
            .into_any_element(),
    )
}

/// The moderation popup anchored at the click point, and its backdrop.
fn render_mod_overlay(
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

/// Shows the "update available" notification in the top-right corner of every
/// open window, with buttons to install, open the release notes, or ignore
/// this version (persisted so it is not shown again; the About page still
/// offers the update).
fn show_update_notification(release: crate::updater::Release, cx: &mut gpui_kit::App) {
    use gpui_kit::component::WindowExt as _;

    for handle in cx.windows() {
        let release = release.clone();
        handle
            .update(cx, |_, window, cx| {
                let note = update_notification(release);
                window.push_notification(note, cx);
            })
            .ok();
    }
}

fn update_notification(
    release: crate::updater::Release,
) -> gpui_kit::component::notification::Notification {
    use gpui_kit::component::notification::Notification;

    let version = release.version.clone();
    let html_url = release.html_url.clone();
    Notification::new()
        .title(format!("Purrly {version} is available"))
        .message("A new version of Purrly is ready to install.")
        .autohide(false)
        .placement(Anchor::TopRight)
        .id1::<UpdateNotification>("update-notification")
        .content(move |_note, _window, cx: &mut Context<Notification>| {
            let install_release = release.clone();
            let ignore_version = version.clone();
            let notes_url = html_url.clone();
            let note_handle = cx.weak_entity();
            let note_handle_ignore = note_handle.clone();
            h_flex()
                .gap_2()
                .mt_1()
                .child(
                    Button::new("update-notify-install")
                        .primary()
                        .small()
                        .label("Download & Install")
                        .on_click({
                            let install_release = install_release.clone();
                            move |_, window, cx: &mut gpui_kit::App| {
                                dismiss_notification(&note_handle, window, cx);
                                install_release_from_app(install_release.clone(), cx);
                            }
                        }),
                )
                .child(
                    Button::new("update-notify-notes")
                        .small()
                        .label("Release Notes")
                        .on_click({
                            let notes_url = notes_url.clone();
                            move |_, _window, cx: &mut gpui_kit::App| {
                                cx.open_url(&notes_url);
                            }
                        }),
                )
                .child(
                    Button::new("update-notify-ignore")
                        .small()
                        .label("Ignore")
                        .on_click({
                            let ignore_version = ignore_version.clone();
                            move |_, window, cx: &mut gpui_kit::App| {
                                dismiss_notification(&note_handle_ignore, window, cx);
                                ignore_update_version(ignore_version.clone());
                            }
                        }),
                )
                .into_any_element()
        })
}

fn dismiss_notification(
    note: &WeakEntity<gpui_kit::component::notification::Notification>,
    window: &mut Window,
    cx: &mut gpui_kit::App,
) {
    if let Some(note) = note.upgrade() {
        note.update(cx, |note, cx| note.dismiss(window, cx));
    }
}

/// Remembers `version` as ignored so the startup notification is not shown
/// for it again.
fn ignore_update_version(version: String) {
    let mut config = config::Config::read_file();
    config.ignored_update = Some(version.trim().trim_start_matches(['v', 'V']).to_string());
    config.save();
}

/// Starts downloading and installing `release` from the startup notification.
/// The app quits once installing (macOS relaunches the new bundle, Windows
/// launches the silent NSIS installer).
fn install_release_from_app(release: crate::updater::Release, cx: &mut gpui_kit::App) {
    let (tx, rx) = async_channel::unbounded::<()>();
    std::thread::spawn(move || {
        let _ = crate::updater::install(&release, |_| {});
        let _ = tx.send_blocking(());
    });
    cx.spawn(async move |cx| {
        let _ = rx.recv().await;
        smol::Timer::after(std::time::Duration::from_millis(800)).await;
        cx.update(|cx| cx.quit());
    })
    .detach();
}

/// Placeholder id type for the update notification so re-showing it replaces
/// the previous one instead of stacking.
struct UpdateNotification;

#[cfg(test)]
mod tests {
    use super::{effective_volume, split_highlighted, validate_sound_file};

    #[test]
    fn splits_blocked_terms_in_text() {
        let terms = vec!["badword".to_string()];
        assert_eq!(
            split_highlighted("hello badword world", &terms),
            vec![
                ("hello ".to_string(), false),
                ("badword".to_string(), true),
                (" world".to_string(), false),
            ]
        );
        // Case-insensitive, and keeps the original spelling.
        assert_eq!(
            split_highlighted("BadWord!", &terms),
            vec![("BadWord".to_string(), true), ("!".to_string(), false)]
        );
        // No terms: the whole text is plain.
        assert_eq!(
            split_highlighted("hello", &[]),
            vec![("hello".to_string(), false)]
        );
        // A term that is also a substring of another: matches at each spot.
        let terms = vec!["ab".to_string(), "cd".to_string()];
        assert_eq!(
            split_highlighted("xab..cdy", &terms),
            vec![
                ("x".to_string(), false),
                ("ab".to_string(), true),
                ("..".to_string(), false),
                ("cd".to_string(), true),
                ("y".to_string(), false),
            ]
        );
    }

    #[test]
    fn mention_volume_is_clamped() {
        assert_eq!(effective_volume(0.5), 0.5);
        assert_eq!(effective_volume(-1.0), 0.0);
        assert_eq!(effective_volume(2.0), 1.0);
        assert_eq!(effective_volume(f32::NAN), 0.0);
    }

    #[test]
    fn sound_file_validation_accepts_bundled_wav_and_rejects_garbage() {
        let bundled = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("assets")
            .join("pop-up-sound.wav");
        assert_eq!(validate_sound_file(&bundled), Ok(()));

        let garbage =
            std::env::temp_dir().join(format!("purrly-bad-sound-{}.wav", std::process::id()));
        std::fs::write(&garbage, b"not audio at all").unwrap();
        assert!(validate_sound_file(&garbage).is_err());
        let _ = std::fs::remove_file(&garbage);

        let missing = std::env::temp_dir().join("purrly-does-not-exist.wav");
        assert!(validate_sound_file(&missing).is_err());
    }

    #[test]
    fn sound_file_validation_accepts_mp3() {
        // One silent MPEG-1 Layer III frame: 44.1 kHz, 128 kbps, stereo
        // (417 bytes: 4-byte header + 413 zero payload bytes).
        let mut mp3 = vec![0xFF, 0xFB, 0x90, 0x00];
        mp3.resize(417, 0);
        let path = std::env::temp_dir().join(format!("purrly-ok-sound-{}.mp3", std::process::id()));
        std::fs::write(&path, &mp3).unwrap();
        assert_eq!(validate_sound_file(&path), Ok(()));
        let _ = std::fs::remove_file(&path);
    }
}
