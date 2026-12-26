//! The avatars of streamers, kept on disk in a folder of their own.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::http_client::HttpClient;

use super::cache::{expired_files, fnv1a, write_whole};
use super::fetch::{SMALL_IMAGE_TIMEOUT, download_image};
use crate::twitch::Helix;

/// How long an avatar is kept after its download.
const MAX_AGE: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// The largest avatar to download.
const MAX_BYTES: usize = 5 * 1024 * 1024;

fn dir() -> PathBuf {
    crate::config::data_dir().join("Purrly").join("avatars")
}

/// The file with the avatar of `login`, downloaded unless it is there already.
pub async fn fetch(helix: Helix, http: Arc<dyn HttpClient>, login: String) -> Option<PathBuf> {
    fetch_into(&dir(), helix, http, login).await
}

async fn fetch_into(
    dir: &Path,
    helix: Helix,
    http: Arc<dyn HttpClient>,
    login: String,
) -> Option<PathBuf> {
    let url = helix.user_by_login(&login).await.ok()??.profile_image_url;
    if url.is_empty() {
        return None;
    }
    // A new avatar has a new address, so a file never gets out of date.
    let path = dir.join(format!("{:016x}.img", fnv1a(&url)));
    if path.exists() {
        return Some(path);
    }
    let bytes = download_image(&http, &url, MAX_BYTES, SMALL_IMAGE_TIMEOUT)
        .await
        .ok()?;
    image::guess_format(&bytes).ok()?;
    write_whole(&path, &bytes).ok()?;
    Some(path)
}

/// Deletes the avatars older than [`MAX_AGE`].
pub fn prune() {
    super::cache::prune_partial(&dir());
    for path in expired_files(&dir(), MAX_AGE) {
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use gpui_kit::http_client::{AsyncBody, HttpClient, Request, Response, Url, http};

    /// Answers like Twitch, and remembers what it was asked for.
    #[derive(Default)]
    struct FakeTwitch(Mutex<Vec<String>>);

    impl HttpClient for FakeTwitch {
        fn user_agent(&self) -> Option<&http::HeaderValue> {
            None
        }

        fn proxy(&self) -> Option<&Url> {
            None
        }

        fn send(
            &self,
            request: Request<AsyncBody>,
        ) -> futures::future::BoxFuture<'static, anyhow::Result<Response<AsyncBody>>> {
            let url = request.uri().to_string();
            self.0.lock().unwrap().push(url.clone());
            let body = if url.ends_with("/users?login=amy") {
                br#"{"data":[{"id":"1","login":"amy","display_name":"Amy",
                    "profile_image_url":"https://cdn.example/amy.png"}]}"#
                    .to_vec()
            } else if url == "https://cdn.example/amy.png" {
                let mut png = std::io::Cursor::new(Vec::new());
                image::RgbImage::new(2, 2)
                    .write_to(&mut png, image::ImageFormat::Png)
                    .unwrap();
                png.into_inner()
            } else {
                br#"{"data":[]}"#.to_vec()
            };
            Box::pin(async move { Ok(Response::new(AsyncBody::from(body))) })
        }
    }

    #[test]
    fn an_avatar_is_downloaded_once_and_kept() {
        let dir = std::env::temp_dir().join(format!("purrly-avatars-{}", std::process::id()));
        let twitch = Arc::new(FakeTwitch::default());
        let fetch = |login: &str| {
            let helix = crate::twitch::Helix::new("id", "token", twitch.clone());
            smol::block_on(super::fetch_into(&dir, helix, twitch.clone(), login.into()))
        };
        let file = fetch("amy").unwrap();
        assert_eq!(file.parent(), Some(dir.as_path()));
        assert!(image::guess_format(&std::fs::read(&file).unwrap()).is_ok());
        assert_eq!(fetch("amy"), Some(file));
        assert_eq!(fetch("nobody"), None);
        let asked = twitch.0.lock().unwrap();
        let downloads = asked.iter().filter(|url| url.ends_with(".png"));
        assert_eq!(downloads.count(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
