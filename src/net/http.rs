//! A `reqwest`-backed HTTP client implementing GPUI's `HttpClient` trait, so
//! both our API calls and GPUI's `img()` element can load remote content.

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow};
use futures_lite::io::AsyncReadExt as _;
use gpui_kit::http_client::{
    AsyncBody, HttpClient, RedirectPolicy, Request, RequestTimeout, Response, Url, http,
};

/// Request extension: fail with [`BodyTooLarge`] as soon as the response body
/// (after decompression) exceeds this many bytes.
#[derive(Clone, Copy)]
pub struct MaxBodyBytes(pub usize);

/// Request extension: return the status and headers without reading the body.
#[derive(Clone, Copy)]
pub struct HeadersOnly;

/// The error of a response over its [`MaxBodyBytes`] limit.
#[derive(Debug)]
pub struct BodyTooLarge {
    /// The `Content-Length`, when the server sent one.
    pub content_length: Option<u64>,
}

impl std::fmt::Display for BodyTooLarge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("response body is too large")
    }
}

impl std::error::Error for BodyTooLarge {}

/// Reads the body, giving up once it is known to exceed `max` bytes.
async fn read_body(mut resp: reqwest::Response, max: Option<usize>) -> Result<Vec<u8>> {
    let max = max.unwrap_or(usize::MAX);
    let content_length = resp.content_length();
    if content_length.is_some_and(|len| len > max as u64) {
        return Err(BodyTooLarge { content_length }.into());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| anyhow!("reading body failed: {e}"))?
    {
        if chunk.len() > max - bytes.len() {
            return Err(BodyTooLarge { content_length }.into());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

/// Shared tokio runtime that drives reqwest's async client. GPUI runs on its
/// own executor, so the runtime is created lazily and reused.
pub fn runtime() -> &'static tokio::runtime::Runtime {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("purrly-http")
            .enable_all()
            .build()
            .expect("build tokio runtime")
    })
}

/// The shared client: follows redirects and has no default timeout.
pub fn client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| build_client(reqwest::redirect::Policy::limited(10)))
}

fn client_no_redirect() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| build_client(reqwest::redirect::Policy::none()))
}

fn build_client(redirect: reqwest::redirect::Policy) -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent(concat!("purrly/", env!("CARGO_PKG_VERSION")))
        .redirect(redirect)
        .build()
        .expect("build reqwest client")
}

#[derive(Default)]
pub struct ReqwestClient;

pub fn new() -> Arc<ReqwestClient> {
    Arc::new(ReqwestClient)
}

impl HttpClient for ReqwestClient {
    fn user_agent(&self) -> Option<&http::HeaderValue> {
        None
    }

    fn proxy(&self) -> Option<&Url> {
        None
    }

    fn send(
        &self,
        req: Request<AsyncBody>,
    ) -> futures::future::BoxFuture<'static, Result<Response<AsyncBody>>> {
        Box::pin(async move {
            // Convert GPUI's http request into a reqwest request. Read the
            // body eagerly: bodies here are small (or empty for GETs).
            let method = reqwest::Method::from_bytes(req.method().as_str().as_bytes())
                .with_context(|| format!("invalid method {}", req.method()))?;
            let url = crate::net::proxy::rewrite(&req.uri().to_string())
                .unwrap_or_else(|| req.uri().to_string());
            let timeout = req
                .extensions()
                .get::<RequestTimeout>()
                .map(|t| t.0)
                .unwrap_or(Duration::from_secs(30));
            let follow = req
                .extensions()
                .get::<RedirectPolicy>()
                .cloned()
                .unwrap_or(RedirectPolicy::NoFollow);
            let max_body = req.extensions().get::<MaxBodyBytes>().map(|m| m.0);
            let headers_only = req.extensions().get::<HeadersOnly>().is_some();
            let headers: Vec<(reqwest::header::HeaderName, reqwest::header::HeaderValue)> = req
                .headers()
                .iter()
                .map(|(k, v)| {
                    (
                        reqwest::header::HeaderName::from_bytes(k.as_str().as_bytes())
                            .unwrap_or(reqwest::header::HeaderName::from_static("x-invalid")),
                        reqwest::header::HeaderValue::from_bytes(v.as_bytes())
                            .unwrap_or(reqwest::header::HeaderValue::from_static("")),
                    )
                })
                .collect();
            let mut body = req.into_body();
            let mut body_bytes = Vec::new();
            body.read_to_end(&mut body_bytes).await?;

            let http_client = match follow {
                RedirectPolicy::FollowAll | RedirectPolicy::FollowLimit(_) => client(),
                RedirectPolicy::NoFollow => client_no_redirect(),
            };
            let mut builder = http_client
                .request(method, &url)
                .headers(reqwest::header::HeaderMap::from_iter(headers))
                .timeout(timeout);
            if !body_bytes.is_empty() {
                builder = builder.body(body_bytes);
            }

            let resp = runtime()
                .spawn(async move { builder.send().await })
                .await
                .map_err(|e| anyhow!("http task failed: {e}"))?
                .map_err(|e| anyhow!("request failed: {e}"))?;

            let status = http::StatusCode::from_u16(resp.status().as_u16())?;
            let mut head = http::HeaderMap::new();
            for (k, v) in resp.headers() {
                if let (Ok(name), Ok(value)) = (
                    http::HeaderName::from_bytes(k.as_str().as_bytes()),
                    http::HeaderValue::from_bytes(v.as_bytes()),
                ) {
                    head.append(name, value);
                }
            }
            let bytes = if headers_only {
                Vec::new()
            } else {
                runtime()
                    .spawn(read_body(resp, max_body))
                    .await
                    .map_err(|e| anyhow!("http body task failed: {e}"))??
            };

            let mut response = Response::builder()
                .status(status)
                .body(AsyncBody::from_bytes(bytes.into()))?;
            *response.headers_mut() = head;
            Ok(response)
        })
    }
}

/// POST an `application/x-www-form-urlencoded` body and return the response
/// status and body text. Used for Twitch's OAuth token endpoint. Blocks: call
/// it on a background thread.
pub fn post_form(url: &str, form: String) -> Result<(u16, String), String> {
    runtime().block_on(async {
        let resp = client()
            .post(url)
            .header(
                reqwest::header::CONTENT_TYPE,
                "application/x-www-form-urlencoded",
            )
            .timeout(Duration::from_secs(30))
            .body(form)
            .send()
            .await
            .map_err(|e| format!("request: {e}"))?;
        let status = resp.status().as_u16();
        let text = resp.text().await.map_err(|e| format!("read body: {e}"))?;
        Ok((status, text))
    })
}

#[cfg(test)]
mod tests {
    use std::io::{Read as _, Write as _};

    use super::*;

    /// Serves `body` once, without a `Content-Length`, and returns the URL.
    fn serve(body: &'static [u8]) -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = stream.read(&mut [0; 4096]);
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n");
            let _ = stream.write_all(body);
        });
        url
    }

    fn get<T: Clone + Send + Sync + 'static>(url: String, extension: T) -> Result<Vec<u8>> {
        let req = Request::builder()
            .uri(url)
            .extension(extension)
            .body(AsyncBody::empty())?;
        futures_lite::future::block_on(async {
            let mut body = ReqwestClient.send(req).await?.into_body();
            let mut bytes = Vec::new();
            body.read_to_end(&mut bytes).await?;
            Ok(bytes)
        })
    }

    #[test]
    fn stops_at_the_body_limit() {
        let ok = get(serve(b"0123456789"), MaxBodyBytes(10)).unwrap();
        assert_eq!(ok, b"0123456789");
        let error = get(serve(b"0123456789x"), MaxBodyBytes(10)).unwrap_err();
        assert!(error.is::<BodyTooLarge>(), "{error}");
    }

    #[test]
    fn can_skip_the_body() {
        assert_eq!(get(serve(b"0123456789"), HeadersOnly).unwrap(), b"");
    }
}
