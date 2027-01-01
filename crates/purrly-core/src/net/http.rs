//! A `reqwest`-backed HTTP client implementing GPUI's `HttpClient` trait, so
//! both our API calls and GPUI's `img()` element can load remote content.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow};
use futures_lite::io::AsyncReadExt as _;
use http_client::{
    AsyncBody, HttpClient, RedirectPolicy, Request, RequestTimeout, Response, Url, http,
};

/// Request extension: fail with [`BodyTooLarge`] as soon as the response body
/// (after decompression) exceeds this many bytes.
#[derive(Clone, Copy)]
pub struct MaxBodyBytes(pub usize);

/// Request extension: return the status and headers without reading the body.
#[derive(Clone, Copy)]
pub struct HeadersOnly;

/// Request extension for addresses that come from chat: anything but a public
/// server fails with [`NotPublic`], so that a message cannot make the app send
/// requests to devices in the user's network.
#[derive(Clone, Copy)]
pub struct PublicOnly;

/// The error of a [`PublicOnly`] request to another address.
#[derive(Debug)]
pub struct NotPublic;

impl std::fmt::Display for NotPublic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("not a public address")
    }
}

impl std::error::Error for NotPublic {}

/// Whether `ip` is outside of private networks and this computer.
fn is_public_ip(ip: IpAddr) -> bool {
    fn v4(ip: Ipv4Addr) -> bool {
        let [a, b, ..] = ip.octets();
        // 198.18.0.0/15 is not listed: VPN clients answer every DNS lookup with
        // an address from it, for public servers too.
        !(ip.is_private()
            || ip.is_loopback()
            || ip.is_link_local()
            || ip.is_multicast()
            || ip.is_broadcast()
            || a == 0
            // Shared by providers, and used by VPNs between a user's devices.
            || (a == 100 && (64..128).contains(&b)))
    }
    fn v6(ip: Ipv6Addr) -> bool {
        let segments = ip.segments();
        // An IPv4 address in an IPv6 one: mapped, compatible or NAT64.
        let embedded = segments[..5] == [0; 5] && matches!(segments[5], 0 | 0xffff)
            || segments[..6] == [0x64, 0xff9b, 0, 0, 0, 0];
        if embedded {
            let [.., a, b, c, d] = ip.octets();
            // Includes `::` and `::1`.
            return v4(Ipv4Addr::new(a, b, c, d));
        }
        !(ip.is_unique_local() || ip.is_unicast_link_local() || ip.is_multicast())
    }
    match ip {
        IpAddr::V4(ip) => v4(ip),
        IpAddr::V6(ip) => v6(ip),
    }
}

/// The hosts of the proxies set in the environment, which reqwest uses. They
/// may well be in the user's network.
fn proxy_hosts() -> &'static [String] {
    static HOSTS: OnceLock<Vec<String>> = OnceLock::new();
    HOSTS.get_or_init(|| {
        ["http_proxy", "https_proxy", "all_proxy"]
            .into_iter()
            .flat_map(|name| [name.to_string(), name.to_uppercase()])
            .filter_map(|name| proxy_host(&std::env::var(name).ok()?))
            .collect()
    })
}

/// The host in the address of a proxy, which may lack the scheme.
fn proxy_host(address: &str) -> Option<String> {
    let address = match address.contains("://") {
        true => address.to_string(),
        false => format!("http://{address}"),
    };
    let host = Url::parse(&address).ok()?.host_str()?.to_lowercase();
    Some(host)
}

/// Whether the host written in `url` may be public: a name is only known to be
/// after [`PublicResolver`] looked it up.
fn may_be_public(url: &Url) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    // An IPv6 address is in brackets.
    match host.trim_matches(['[', ']']).parse() {
        Ok(ip) => is_public_ip(ip),
        Err(_) => {
            let host = host.trim_end_matches('.');
            host != "localhost"
                && !host.ends_with(".localhost")
                && !proxy_hosts().iter().any(|proxy| proxy == host)
        }
    }
}

/// Looks names up, leaving out addresses that are not public.
struct PublicResolver;

impl reqwest::dns::Resolve for PublicResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        Box::pin(async move {
            let found = tokio::net::lookup_host((name.as_str(), 0)).await?;
            // On the way to another server: requests to the proxy itself are
            // refused by `may_be_public`.
            let is_proxy = proxy_hosts().iter().any(|proxy| proxy == name.as_str());
            let public: Vec<SocketAddr> =
                found.filter(|a| is_proxy || is_public_ip(a.ip())).collect();
            if public.is_empty() {
                return Err(NotPublic.into());
            }
            Ok(Box::new(public.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

/// The error of a request that got no response.
fn request_error(error: reqwest::Error) -> anyhow::Error {
    let mut source = std::error::Error::source(&error);
    while let Some(cause) = source {
        if cause.is::<NotPublic>() {
            return NotPublic.into();
        }
        source = cause.source();
    }
    anyhow!("request failed: {error}")
}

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

/// Request extension: how long nothing may arrive. For what may take long as a
/// whole; see also `RequestTimeout`.
#[derive(Clone, Copy)]
pub struct StallTimeout(pub Duration);

/// Runs `future`, giving up after `stall`, if there is one.
async fn unless_stalled<T>(stall: Option<Duration>, future: impl Future<Output = T>) -> Result<T> {
    match stall {
        Some(stall) => tokio::time::timeout(stall, future)
            .await
            .map_err(|_| anyhow!("nothing arrived for {stall:?}")),
        None => Ok(future.await),
    }
}

/// Reads the body, giving up once it is known to exceed `max` bytes, or when
/// nothing arrives for as long as `stall`.
async fn read_body(
    mut resp: reqwest::Response,
    max: Option<usize>,
    stall: Option<Duration>,
) -> Result<Vec<u8>> {
    let max = max.unwrap_or(usize::MAX);
    let content_length = resp.content_length();
    if content_length.is_some_and(|len| len > max as u64) {
        return Err(BodyTooLarge { content_length }.into());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = unless_stalled(stall, resp.chunk())
        .await?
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

/// The client for [`PublicOnly`] requests; follows redirects.
fn client_public_only() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        let redirect = reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() > 10 {
                attempt.error("too many redirects")
            } else if !may_be_public(attempt.url()) {
                attempt.error(NotPublic)
            } else {
                attempt.follow()
            }
        });
        client_builder(redirect)
            .dns_resolver(Arc::new(PublicResolver))
            .build()
            .expect("build reqwest client")
    })
}

fn client_builder(redirect: reqwest::redirect::Policy) -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .user_agent(concat!("purrly/", env!("CARGO_PKG_VERSION")))
        .redirect(redirect)
}

fn build_client(redirect: reqwest::redirect::Policy) -> reqwest::Client {
    client_builder(redirect)
        .build()
        .expect("build reqwest client")
}

/// Runs `future` on the [`runtime`], and stops it when the returned future is
/// dropped.
pub async fn run<T: Send + 'static>(
    future: impl Future<Output = T> + Send + 'static,
) -> Result<T, tokio::task::JoinError> {
    struct AbortOnDrop<T>(tokio::task::JoinHandle<T>);
    impl<T> Drop for AbortOnDrop<T> {
        fn drop(&mut self) {
            self.0.abort();
        }
    }
    let mut task = AbortOnDrop(runtime().spawn(future));
    (&mut task.0).await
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
            let proxied = crate::net::proxy::rewrite(&req.uri().to_string());
            // The user's own proxy may well be in their network.
            let public_only = proxied.is_none() && req.extensions().get::<PublicOnly>().is_some();
            let url = proxied.unwrap_or_else(|| req.uri().to_string());
            if public_only && !Url::parse(&url).is_ok_and(|url| may_be_public(&url)) {
                return Err(NotPublic.into());
            }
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
            let stall = req.extensions().get::<StallTimeout>().map(|s| s.0);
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
                _ if public_only => client_public_only(),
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
                .spawn(async move { unless_stalled(stall, builder.send()).await })
                .await
                .map_err(|e| anyhow!("http task failed: {e}"))??
                .map_err(request_error)?;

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
                    .spawn(read_body(resp, max_body, stall))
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
    fn gives_up_when_nothing_arrives() {
        // Accepts the connection by itself, and never answers.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        assert!(get(url, StallTimeout(Duration::from_millis(50))).is_err());
        let ok = get(serve(b"0123456789"), StallTimeout(Duration::from_secs(5))).unwrap();
        assert_eq!(ok, b"0123456789");
    }

    #[test]
    fn tells_public_addresses_from_local_ones() {
        for ip in [
            "1.1.1.1",
            "151.101.1.1",
            "172.15.0.1",
            "100.63.0.1",
            "198.18.0.7",
            "2606:4700::1111",
            "::ffff:1.1.1.1",
        ] {
            assert!(is_public_ip(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "0.0.0.0",
            "10.0.0.1",
            "100.64.0.1",
            "127.0.0.1",
            "169.254.169.254",
            "172.16.0.1",
            "192.168.1.1",
            "255.255.255.255",
            "::",
            "::1",
            "::ffff:192.168.1.1",
            "64:ff9b::a00:1",
            "fd00::1",
            "fe80::1",
        ] {
            assert!(!is_public_ip(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn requests_from_chat_reach_only_public_servers() {
        let url = serve(b"secret");
        let port = Url::parse(&url).unwrap().port().unwrap();
        // The last ones are 127.0.0.1 written differently.
        for host in ["127.0.0.1", "localhost", "[::1]", "2130706433", "0x7f.1"] {
            let error = get(format!("http://{host}:{port}/"), PublicOnly).unwrap_err();
            assert!(error.is::<NotPublic>(), "{host}: {error}");
        }
        // Without the extension the same server answers.
        assert_eq!(get(url, HeadersOnly).unwrap(), b"");
    }

    #[test]
    fn names_of_local_addresses_are_not_resolved() {
        use reqwest::dns::Resolve as _;
        // Resolves to the address itself, without asking a server.
        let resolve = |name: &str| {
            let name: reqwest::dns::Name = name.parse().unwrap();
            runtime().block_on(PublicResolver.resolve(name))
        };
        assert!(resolve("127.0.0.1").is_err_and(|e| e.is::<NotPublic>()));
        assert!(resolve("1.1.1.1").is_ok());
    }

    #[test]
    fn finds_the_host_of_a_proxy() {
        for (address, host) in [
            ("http://Proxy.corp:3128", Some("proxy.corp")),
            ("proxy.corp:3128", Some("proxy.corp")),
            ("socks5://user:pass@proxy.corp:1080", Some("proxy.corp")),
            ("", None),
        ] {
            assert_eq!(proxy_host(address).as_deref(), host, "{address}");
        }
    }

    #[test]
    fn dropping_a_run_stops_it() {
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let endless = run(async move {
            let _tx = tx;
            futures::future::pending::<()>().await;
        });
        assert!(futures_lite::future::block_on(futures_lite::future::poll_once(endless)).is_none());
        // Disconnected: the task and its sender are gone.
        let gone = rx.recv_timeout(Duration::from_secs(5));
        assert_eq!(gone, Err(std::sync::mpsc::RecvTimeoutError::Disconnected));
    }

    #[test]
    fn can_skip_the_body() {
        assert_eq!(get(serve(b"0123456789"), HeadersOnly).unwrap(), b"");
    }
}
