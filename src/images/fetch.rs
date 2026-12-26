//! Downloading images from any public server.

use std::sync::Arc;
use std::time::Duration;

use gpui_kit::http_client::{
    AsyncBody, HttpClient, HttpRequestExt as _, RedirectPolicy, Request, RequestTimeout, http,
};

/// Why an image download failed.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum FetchError {
    /// Worth another attempt later: a network error, 429 or a server error.
    Transient,
    /// The same request would fail again.
    Permanent,
    /// Over the size limit; holds the size when the server told it.
    TooLarge(Option<u64>),
}

/// Why a request for an address from chat got no response.
pub fn no_response(error: anyhow::Error) -> FetchError {
    use crate::net::http::{BodyTooLarge, NotPublic};
    if let Some(too_large) = error.downcast_ref::<BodyTooLarge>() {
        FetchError::TooLarge(too_large.content_length)
    } else if error.is::<NotPublic>() {
        FetchError::Permanent
    } else {
        FetchError::Transient
    }
}

/// What an HTTP status means for retrying.
pub fn status_error(status: http::StatusCode) -> FetchError {
    if status.is_server_error() || status == http::StatusCode::TOO_MANY_REQUESTS {
        FetchError::Transient
    } else {
        FetchError::Permanent
    }
}

/// How long the download of a small image, such as a preview, may take.
pub const SMALL_IMAGE_TIMEOUT: Duration = Duration::from_secs(30);

/// Downloads an image of at most `max_bytes` from a public server within
/// `timeout`, following redirects.
pub async fn download_image(
    http: &Arc<dyn HttpClient>,
    url: &str,
    max_bytes: usize,
    timeout: Duration,
) -> std::result::Result<Vec<u8>, FetchError> {
    let req = Request::builder()
        .method(http::Method::GET)
        .uri(url)
        .follow_redirects(RedirectPolicy::FollowAll)
        .extension(crate::net::http::MaxBodyBytes(max_bytes))
        .extension(crate::net::http::PublicOnly)
        .extension(RequestTimeout(timeout))
        .body(AsyncBody::empty())
        .map_err(|_| FetchError::Permanent)?;
    let resp = http.send(req).await.map_err(no_response)?;
    if !resp.status().is_success() {
        return Err(status_error(resp.status()));
    }
    let mut body = resp.into_body();
    use futures_lite::io::AsyncReadExt as _;
    let mut bytes = Vec::new();
    body.read_to_end(&mut bytes)
        .await
        .map_err(|_| FetchError::Transient)?;
    Ok(bytes)
}

/// The image's pixel size as drawn, that is with its EXIF orientation applied.
pub fn image_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    use image::ImageDecoder as _;
    use image::metadata::Orientation as O;

    let mut decoder = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?
        .into_decoder()
        .ok()?;
    let (w, h) = decoder.dimensions();
    Some(match decoder.orientation() {
        Ok(O::Rotate90 | O::Rotate270 | O::Rotate90FlipH | O::Rotate270FlipH) => (h, w),
        _ => (w, h),
    })
}

#[cfg(test)]
mod tests {
    use super::{FetchError, image_dimensions};
    use gpui_kit::http_client::http::StatusCode;

    #[test]
    fn retries_only_rate_limits_and_server_errors() {
        use super::status_error;
        assert_eq!(status_error(StatusCode::NOT_FOUND), FetchError::Permanent);
        assert_eq!(status_error(StatusCode::FORBIDDEN), FetchError::Permanent);
        assert_eq!(
            status_error(StatusCode::TOO_MANY_REQUESTS),
            FetchError::Transient
        );
        assert_eq!(status_error(StatusCode::BAD_GATEWAY), FetchError::Transient);
    }

    #[test]
    fn dimensions_follow_exif_orientation() {
        let mut jpeg = Vec::new();
        image::RgbImage::new(4, 2)
            .write_to(
                &mut std::io::Cursor::new(&mut jpeg),
                image::ImageFormat::Jpeg,
            )
            .unwrap();
        assert_eq!(image_dimensions(&jpeg), Some((4, 2)));
        // An APP1 segment with one Exif entry: Orientation = 6 (rotate 90).
        let exif = [
            &b"\xff\xe1\x00\x22Exif\0\0"[..],
            b"II*\0\x08\0\0\0\x01\0",
            b"\x12\x01\x03\0\x01\0\0\0\x06\0\0\0",
            b"\0\0\0\0",
        ]
        .concat();
        jpeg.splice(2..2, exif);
        assert_eq!(image_dimensions(&jpeg), Some((2, 4)));
    }
}
