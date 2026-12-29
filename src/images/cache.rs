//! Disk-cached CDN images (emotes, badges, and anything else rendered from
//! a remote URL) as image sources for the UI. The files are handled by the core.

pub use purrly_core::images::files::*;

use super::decoded::{drop_changed, is_in_panel, load_first_frame, note_visible};

/// Returns an image source for `url`: the cached file when present. Otherwise
/// a download into the cache is started, and the source draws nothing until the
/// repaint that follows it. An image that is not kept on disk is loaded by GPUI
/// from its URL.
/// Every returned source is recorded as visible so the asset eviction pass
/// keeps images that are on screen and drops the rest.
pub fn image_source(url: &str, cx: &mut gpui_kit::App) -> gpui_kit::ImageSource {
    let source: gpui_kit::ImageSource = match locate(url) {
        Located::File { path, stale } => {
            if stale {
                spawn_download(url, true, cx);
            }
            path.into()
        }
        Located::Missing => {
            spawn_download(url, false, cx);
            (|_: &mut gpui_kit::Window, _: &mut gpui_kit::App| None).into()
        }
        Located::Remote => url.to_string().into(),
    };
    if let gpui_kit::ImageSource::Resource(resource) = &source {
        note_visible(resource);
    }
    source
}

/// Starts one background download for `url` (at most one at a time per
/// session), and repaints when it lands. The repaint asks for the image again
/// when the download failed for a passing reason. An image that is there but
/// `stale` goes last.
fn spawn_download(url: &str, stale: bool, cx: &mut gpui_kit::App) {
    let download = if is_in_panel() {
        start_panel_download(url)
    } else {
        start_download(url)
    };
    let Some(mut download) = download else {
        return;
    };
    if stale {
        download = download.as_refresh();
    }
    let http = cx.http_client();
    let url = url.to_string();
    cx.spawn(async move |cx| {
        let downloaded = download.run(http).await;
        if matches!(downloaded, Downloaded::Dropped) {
            // Asked for again once it is in view.
            return;
        }
        let only_panel = end_download(&url);
        let (ready, replaced) = match downloaded {
            Downloaded::Ready { replaced } => (true, replaced),
            Downloaded::TryAgain => (false, None),
            // The panel has the name to show then.
            Downloaded::Failed if only_panel => {
                return cx.update(crate::app::emote_picker::notify_grid_view);
            }
            Downloaded::Failed | Downloaded::Dropped => return,
        };
        cx.update(|cx| {
            if let Some(path) = replaced {
                drop_changed(gpui_kit::Resource::Path(path.into()), cx);
            }
            if ready {
                load_first_frame(&url, cx);
            }
            if only_panel {
                crate::app::emote_picker::notify_grid_view(cx);
            } else {
                refresh_after_download(cx);
            }
        });
    })
    .detach();
}

/// Repaints after an image finishes downloading: the tooltip overlay and the
/// chat body need to see the new file. A whole-window refresh (`cx.refresh_
/// windows()`) would invalidate every view, rebuilding the cached chat body
/// and re-installing its hover listeners on top of the reused ones — while a
/// tooltip is open (e.g. hovering an emote whose big image was just
/// downloaded) that made it close and reopen. Notify the overlay (which draws
/// the tooltip) and, when a chat image lands, the body view.
pub(super) fn refresh_after_download(cx: &mut gpui_kit::App) {
    crate::ui::emote_tip::notify_overlay_view(cx);
    crate::app::body::notify_body_view(cx);
    crate::app::emote_picker::notify_grid_view(cx);
}

/// The image at `url` when it can be drawn now; `None` while it is not
/// available locally (the download is started) or when there is none.
pub fn ready_source(url: &str, cx: &mut gpui_kit::App) -> Option<gpui_kit::ImageSource> {
    if url.is_empty() {
        return None;
    }
    let source = image_source(url, cx);
    let ready = match &source {
        gpui_kit::ImageSource::Resource(gpui_kit::Resource::Uri(_)) => is_cached(url),
        gpui_kit::ImageSource::Custom(_) => false,
        _ => true,
    };
    ready.then_some(source)
}

/// Repaints whenever the sizes of images became known that [`image_dims`] did
/// not know. They are read away from the UI thread.
pub fn init_dims_reader(cx: &mut gpui_kit::App) {
    cx.spawn(async move |cx| {
        loop {
            if read_missing_dims().await {
                cx.update(refresh_after_download);
            }
        }
    })
    .detach();
}
