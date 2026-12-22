//! A `reqwest`-backed HTTP client implementing GPUI's `HttpClient` trait, so
//! both our API calls and GPUI's `img()` element can load remote content.

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow};
use futures_lite::io::AsyncReadExt as _;
use gpui_kit::http_client::{
    AsyncBody, HttpClient, RedirectPolicy, Request, RequestTimeout, Response, Url, http,
};

/// Shared tokio runtime that drives reqwest's async client. GPUI runs on its
/// own executor, so the runtime is created lazily and reused.
fn runtime() -> &'static tokio::runtime::Runtime {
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

fn client() -> &'static reqwest::Client {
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
            let url = crate::proxy::rewrite(&req.uri().to_string())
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
            let bytes = runtime()
                .spawn(async move { resp.bytes().await })
                .await
                .map_err(|e| anyhow!("http body task failed: {e}"))?
                .map_err(|e| anyhow!("reading body failed: {e}"))?;

            let mut response = Response::builder()
                .status(status)
                .body(AsyncBody::from_bytes(bytes))?;
            *response.headers_mut() = head;
            Ok(response)
        })
    }
}

/// POST an `application/x-www-form-urlencoded` body and return the response
/// body as text. Used for Twitch's OAuth token endpoint.
pub fn post_form(url: &str, form: String) -> Result<String, String> {
    let resp = runtime()
        .block_on(async {
            client()
                .post(url)
                .header(
                    reqwest::header::CONTENT_TYPE,
                    "application/x-www-form-urlencoded",
                )
                .body(form)
                .send()
                .await
        })
        .map_err(|e| format!("request: {e}"))?;
    let text = runtime()
        .block_on(async { resp.text().await })
        .map_err(|e| format!("read body: {e}"))?;
    Ok(text)
}
