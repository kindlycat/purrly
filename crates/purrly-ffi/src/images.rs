//! The files of emote and badge images.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use futures::FutureExt as _;
use futures::future::{BoxFuture, Shared};
use http_client::HttpClient;
use purrly_core::images::files::{Downloaded, Located, locate, start_download};

type Running = Shared<BoxFuture<'static, Option<PathBuf>>>;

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
        match locate(&url) {
            Located::File { path, stale } => {
                if stale && let Some(download) = start_download(&url) {
                    // The old one is shown until the next start.
                    smol::spawn(download.run(self.http.clone())).detach();
                }
                Some(path)
            }
            Located::Remote => None,
            Located::Missing => self.download(url).await,
        }
    }

    fn download(&self, url: String) -> Running {
        let mut running = self.running.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(download) = running.get(&url) {
            return download.clone();
        }
        let (http, all, key) = (self.http.clone(), self.running.clone(), url.clone());
        // Goes on when nobody waits for it any more: the views of a list come
        // and go quickly.
        let task = smol::spawn(async move {
            let path = download(&http, &url).await;
            let mut all = all.lock().unwrap_or_else(|e| e.into_inner());
            all.remove(&url);
            path
        });
        let download = task.boxed().shared();
        running.insert(key, download.clone());
        download
    }
}

async fn download(http: &Arc<dyn HttpClient>, url: &str) -> Option<PathBuf> {
    loop {
        match start_download(url)?.run(http.clone()).await {
            // It has waited already.
            Downloaded::TryAgain => {}
            Downloaded::Failed => return None,
            Downloaded::Ready { .. } => {
                return match locate(url) {
                    Located::File { path, .. } => Some(path),
                    _ => None,
                };
            }
        }
    }
}
