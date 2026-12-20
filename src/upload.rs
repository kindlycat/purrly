//! Image uploads to <https://kappalol.com/uploaders>.
//!
//! `POST /api/upload` with a multipart `file` field returns JSON containing
//! the public `link`, which is then pasted into the message box.

use std::path::Path;
use std::sync::OnceLock;

use serde::Deserialize;

const UPLOAD_URL: &str = "https://kappalol.com/api/upload";

/// Shared runtime driving the async reqwest calls, created lazily on first
/// upload (the app's own HTTP client has its own).
fn runtime() -> &'static tokio::runtime::Runtime {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build upload runtime")
    })
}

fn client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .user_agent(concat!("purrly/", env!("CARGO_PKG_VERSION")))
            .build()
            .expect("build upload client")
    })
}

#[derive(Debug, Deserialize)]
struct UploadResponse {
    link: String,
}

/// Uploads raw image bytes and returns the public link. `file_name` gives the
/// uploaded file a name with the right extension.
pub fn upload_bytes(bytes: Vec<u8>, file_name: &str, mime: &str) -> Result<String, String> {
    let part = reqwest::multipart::Part::bytes(bytes)
        .file_name(file_name.to_string())
        .mime_str(mime)
        .map_err(|e| format!("mime: {e}"))?;
    let form = reqwest::multipart::Form::new().part("file", part);
    runtime().block_on(async {
        let resp = client()
            .post(UPLOAD_URL)
            .multipart(form)
            .send()
            .await
            .map_err(|e| format!("upload: {e}"))?;
        let status = resp.status();
        let text = resp.text().await.map_err(|e| format!("read: {e}"))?;
        if !status.is_success() {
            return Err(format!(
                "upload HTTP {status}: {}",
                text.chars().take(200).collect::<String>()
            ));
        }
        let parsed: UploadResponse =
            serde_json::from_str(&text).map_err(|e| format!("bad upload json: {e}"))?;
        Ok(parsed.link)
    })
}

/// Uploads the image file at `path`, guessing its MIME type from the path.
pub fn upload_file(path: &Path) -> Result<String, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("image.png")
        .to_string();
    let mime = mime_for_name(&name);
    upload_bytes(bytes, &name, mime)
}

/// Guesses an image MIME type from the file extension.
pub fn mime_for_name(name: &str) -> &'static str {
    let ext = name
        .rsplit('.')
        .next()
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        _ => "application/octet-stream",
    }
}

/// Whether the path looks like an image (by its extension).
pub fn is_image_path(path: &Path) -> bool {
    matches!(
        mime_for_name(path.file_name().and_then(|n| n.to_str()).unwrap_or("")),
        "image/png" | "image/jpeg" | "image/gif" | "image/webp" | "image/bmp"
    )
}
