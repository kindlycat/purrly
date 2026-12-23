//! The status bar over the end of the chat: connection, sign-in and upload
//! state.

use std::sync::Arc;

use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::http_client::HttpClient;
use gpui_kit::*;

use super::App;
use super::chat_view::ChatRenderArgs;
use crate::chat::{ChatTab, ConnectionState, RecentFetch};

/// Height of one row of the status bar.
pub(super) const STATUS_ROW_HEIGHT: f32 = 26.0;

/// Sign-in progress or trouble.
#[derive(Clone)]
pub(super) enum AuthNotice {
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

pub(super) struct StatusRow {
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

pub(super) fn auth_status_row(notice: &AuthNotice) -> StatusRow {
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
pub(super) fn chat_status_rows(args: &ChatRenderArgs, cx: &gpui_kit::App) -> Vec<StatusRow> {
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
pub(super) fn render_status_bar(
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
                    if let Some(pending) = &this.auth.pending {
                        cx.open_url(&pending.authorize_url());
                    }
                }
                StatusAction::DismissAuth => this.auth.notice = None,
                StatusAction::CancelUploads => this.uploads.in_flight.clear(),
                StatusAction::DismissUploadError => this.uploads.error = None,
            }
            this.changed(cx);
        }))
        .into_any_element()
}
