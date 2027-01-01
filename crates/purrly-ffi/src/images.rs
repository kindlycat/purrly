//! The files of emote and badge images.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use futures::FutureExt as _;
use futures::future::{BoxFuture, Shared};
use http_client::HttpClient;
use purrly_core::images::files::{
    Download, Downloaded, Located, end_download, hurry_download, is_still_cached, keep_download,
    locate, start_download, start_panel_download, still_url, take_panel_download,
};

/// What the emote panel gets for an emote.
#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum PanelImage {
    File {
        path: String,
    },
    /// There is none to be had.
    Missing,
    /// The panel did not show the emote any more before it was downloaded. It may
    /// be asked for again.
    Dropped,
}

/// How a download went.
#[derive(Clone)]
enum Fetched {
    File(PathBuf),
    Failed,
    /// It may be asked for again.
    Dropped,
}

/// What is downloaded for.
#[derive(Clone, Copy, PartialEq)]
enum Use {
    Chat,
    /// Given up when the emote is scrolled out of view.
    Panel,
    /// The panel shows it until the whole image is there.
    Still,
}

type Running = Shared<BoxFuture<'static, Fetched>>;

pub struct Images {
    http: Arc<dyn HttpClient>,
    /// Several views may ask for the same image while it is on its way.
    running: Arc<Mutex<HashMap<String, Running>>>,
}

impl Images {
    pub fn new(http: Arc<dyn HttpClient>) -> Self {
        Self {
            http,
            running: Arc::default(),
        }
    }

    pub async fn file(&self, url: String) -> Option<PathBuf> {
        self.fetch_kept(&url, Use::Chat).await
    }

    pub async fn panel_file(&self, url: &str) -> PanelImage {
        match self.fetch(url, Use::Panel).await {
            Fetched::File(path) => match path.to_str() {
                Some(path) => PanelImage::File {
                    path: path.to_string(),
                },
                None => PanelImage::Missing,
            },
            Fetched::Failed => PanelImage::Missing,
            Fetched::Dropped => PanelImage::Dropped,
        }
    }

    /// An image with the first frame of the emote at `url`, unless the whole of
    /// it is there.
    pub async fn still(&self, url: &str) -> Option<PathBuf> {
        if is_still_cached(url) {
            return None;
        }
        if let Some(still) = still_url(url)
            && let Fetched::File(path) = self.fetch(&still, Use::Still).await
        {
            return Some(path);
        }
        // One that does not move has no other image. It must not wait for others
        // that do.
        take_panel_download(url);
        self.fetch_kept(url, Use::Still).await
    }

    /// Fetches what is not to be given up, unlike for [`Use::Panel`].
    async fn fetch_kept(&self, url: &str, usage: Use) -> Option<PathBuf> {
        loop {
            match self.fetch(url, usage).await {
                Fetched::File(path) => return Some(path),
                Fetched::Failed => return None,
                // By the panel, just before this asked for it.
                Fetched::Dropped => {}
            }
        }
    }

    async fn fetch(&self, url: &str, usage: Use) -> Fetched {
        // Forgets a file that is gone.
        is_still_cached(url);
        match locate(url) {
            Located::File { path, stale } => {
                if stale && let Some(download) = start(url, usage) {
                    // The old one is shown until the next start.
                    let (http, url) = (self.http.clone(), url.to_string());
                    smol::spawn(async move {
                        let refreshed = download.as_refresh().run(http).await;
                        if !matches!(refreshed, Downloaded::Dropped) {
                            end_download(&url);
                        }
                    })
                    .detach();
                }
                Fetched::File(path)
            }
            Located::Remote => Fetched::Failed,
            Located::Missing => self.download(url, usage).await,
        }
    }

    fn download(&self, url: &str, usage: Use) -> Running {
        let mut running = self.running.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(download) = running.get(url) {
            if usage != Use::Panel {
                keep_download(url);
            }
            hurry_download(url);
            return download.clone();
        }
        let (http, all, url) = (self.http.clone(), self.running.clone(), url.to_string());
        let key = url.clone();
        // Goes on when nobody waits for it any more: the views of a list come
        // and go quickly.
        let task = smol::spawn(async move {
            let fetched = download(&http, &url, usage).await;
            let mut all = all.lock().unwrap_or_else(|e| e.into_inner());
            all.remove(&url);
            fetched
        });
        let download = task.boxed().shared();
        running.insert(key, download.clone());
        download
    }
}

fn start(url: &str, usage: Use) -> Option<Download> {
    match usage {
        Use::Chat => start_download(url),
        Use::Panel => start_panel_download(url),
        Use::Still => start_download(url).map(Download::as_still),
    }
}

async fn download(http: &Arc<dyn HttpClient>, url: &str, usage: Use) -> Fetched {
    loop {
        let Some(download) = start(url, usage) else {
            return Fetched::Failed;
        };
        let downloaded = download.run(http.clone()).await;
        if matches!(downloaded, Downloaded::Dropped) {
            return Fetched::Dropped;
        }
        let only_panel = end_download(url);
        match downloaded {
            // The panel may show other emotes by now.
            Downloaded::TryAgain if only_panel => return Fetched::Dropped,
            // It has waited already.
            Downloaded::TryAgain => {}
            Downloaded::Failed => return Fetched::Failed,
            Downloaded::Dropped => return Fetched::Dropped,
            Downloaded::Ready { .. } => {
                return match locate(url) {
                    Located::File { path, .. } => Fetched::File(path),
                    _ => Fetched::Failed,
                };
            }
        }
    }
}
