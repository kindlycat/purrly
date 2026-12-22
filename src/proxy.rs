//! Optional proxy for 7TV, BetterTTV and FrankerFaceZ traffic.
//!
//! The proxy is a URL-rewrite gateway (as used by the ReYohoho FFZ add-on):
//! requesting `{base}/https://7tv.io/v3/...` makes the mirror fetch that
//! absolute URL and return the response verbatim. The 7TV event WebSocket is
//! tunnelled separately at `wss://{base host}/7tv-proxy`.
//!
//! Only requests whose host belongs to one of the emote providers are
//! rewritten ([`rewrite`]); everything else (Twitch, clips, previews on other
//! hosts, uploads) goes direct. Canonical URLs (on `Emote.url` and in the
//! cached sets) are never rewritten — the rewrite happens when the request is
//! sent.

use std::sync::{OnceLock, RwLock};

use crate::config::Settings;

/// Default proxy base (the same mirror the `/pasta` command uses).
pub const DEFAULT_URL: &str = "https://ext.rte.net.ru:8443";

/// Hosts whose traffic is proxied (and their subdomains), matching the
/// add-on's service map.
const SERVICE_HOSTS: [&str; 9] = [
    "7tv.io",
    "7tv.app",
    "cdn.7tv.app",
    "api.betterttv.net",
    "cdn.betterttv.net",
    "cdn.frankerfacez.com",
    "cdn2.frankerfacez.com",
    "api.frankerfacez.com",
    "api2.frankerfacez.com",
];

/// The 7TV event API host, tunnelled at `{base}/7tv-proxy`.
const EVENTS_HOST: &str = "events.7tv.io";

fn base_cell() -> &'static RwLock<Option<String>> {
    static BASE: OnceLock<RwLock<Option<String>>> = OnceLock::new();
    BASE.get_or_init(|| RwLock::new(None))
}

/// The active proxy base (no trailing slash), when the proxy is enabled and
/// the configured address is valid.
pub fn base() -> Option<String> {
    base_cell().read().ok().and_then(|b| b.clone())
}

/// Applies the proxy settings: enabled + a valid address turns proxying on.
pub fn apply(settings: &Settings) {
    let base = if settings.proxy_enabled && is_valid_base(&settings.proxy_url) {
        Some(normalize_base(&settings.proxy_url))
    } else {
        None
    };
    if let Ok(mut cell) = base_cell().write() {
        *cell = base;
    }
}

/// Whether `address` is a usable proxy base: an `http://` or `https://` URL
/// with a non-empty host and no path or query.
pub fn is_valid_base(address: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(address.trim()) else {
        return false;
    };
    matches!(url.scheme(), "http" | "https")
        && url.host_str().is_some_and(|h| !h.is_empty())
        && (url.path() == "/" || url.path().is_empty())
        && url.query().is_none()
        && url.fragment().is_none()
}

/// Strips whitespace and any trailing slash from a valid base.
fn normalize_base(address: &str) -> String {
    address.trim().trim_end_matches('/').to_string()
}

/// The host part of an absolute URL (lowercased), without port.
fn host_of(url: &str) -> Option<String> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .or_else(|| url.strip_prefix("wss://"))
        .or_else(|| url.strip_prefix("ws://"))
        .or_else(|| url.strip_prefix("//"))?;
    let host = rest.split(['/', '?', '#']).next()?;
    let host = host.rsplit('@').next()?;
    let host = host.split(':').next()?.to_ascii_lowercase();
    (!host.is_empty()).then_some(host)
}

fn host_matches(host: &str, domain: &str) -> bool {
    host == domain || host.ends_with(&format!(".{domain}"))
}

fn is_service_host(host: &str) -> bool {
    SERVICE_HOSTS.iter().any(|d| host_matches(host, d))
}

/// Rewrites `url` to go through the proxy when proxying is active and the URL
/// targets a 7TV/BTTV/FFZ host. Protocol-relative URLs (`//cdn.7tv.app/...`)
/// are completed with `https:`. Returns `None` when the URL should be
/// requested directly.
pub fn rewrite(url: &str) -> Option<String> {
    let base = base()?;
    let host = host_of(url)?;
    if !is_service_host(&host) {
        return None;
    }
    let absolute = if url.starts_with("//") {
        format!("https:{url}")
    } else {
        url.to_string()
    };
    // Do not proxy a request that already goes to the proxy itself.
    if host_of(&base).as_deref() == Some(host.as_str()) {
        return None;
    }
    Some(format!("{base}/{absolute}"))
}

/// Rewrites the 7TV event API WebSocket URL to the proxy's tunnel
/// (`wss://{base host}/7tv-proxy`), when proxying is active.
pub fn ws_rewrite(url: &str) -> Option<String> {
    let base = base()?;
    let host = host_of(url)?;
    if !host_matches(&host, EVENTS_HOST) {
        return None;
    }
    let base_url = reqwest::Url::parse(&base).ok()?;
    let scheme = match base_url.scheme() {
        "https" => "wss",
        "http" => "ws",
        other => other,
    };
    let authority = base_url.authority();
    Some(format!("{scheme}://{authority}/7tv-proxy"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Serializes tests that touch the global proxy base, so one test's
    /// temporary base cannot leak into another running in parallel.
    fn base_lock() -> &'static std::sync::Mutex<()> {
        static LOCK: OnceLock<std::sync::Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| std::sync::Mutex::new(()))
    }

    fn with_base<T>(base: Option<&str>, f: impl FnOnce() -> T) -> T {
        let _guard = base_lock().lock().unwrap_or_else(|e| e.into_inner());
        let prev = base_cell().write().unwrap().clone();
        *base_cell().write().unwrap() = base.map(str::to_string);
        let out = f();
        *base_cell().write().unwrap() = prev;
        out
    }

    #[test]
    fn validates_base_addresses() {
        assert!(is_valid_base("https://ext.rte.net.ru:8443"));
        assert!(is_valid_base("https://ext.rte.net.ru:8443/"));
        assert!(is_valid_base("http://proxy.example"));
        assert!(!is_valid_base(""));
        assert!(!is_valid_base("ext.rte.net.ru:8443"));
        assert!(!is_valid_base("ftp://ext.rte.net.ru"));
        assert!(!is_valid_base("https://ext.rte.net.ru:8443/path"));
        assert!(!is_valid_base("https://ext.rte.net.ru:8443?x=1"));
    }

    #[test]
    fn rewrites_service_urls_only_when_enabled() {
        let base = "https://ext.rte.net.ru:8443";
        for url in [
            "https://7tv.io/v3/emote-sets/global",
            "https://cdn.7tv.app/emote/abc/2x.webp",
            "https://api.betterttv.net/3/cached/emotes/global",
            "https://cdn.betterttv.net/emote/abc/2x.webp",
            "https://api.frankerfacez.com/v1/set/global",
            "https://cdn2.frankerfacez.com/emote/1/2",
        ] {
            assert_eq!(
                with_base(Some(base), || rewrite(url)),
                Some(format!("{base}/{url}")),
                "{url}"
            );
            assert_eq!(with_base(None, || rewrite(url)), None, "{url} off");
        }
    }

    #[test]
    fn leaves_other_hosts_alone() {
        let base = "https://ext.rte.net.ru:8443";
        with_base(Some(base), || {
            for url in [
                "https://api.twitch.tv/helix/users",
                "https://static-cdn.jtvnw.net/emoticons/v2/1/default/dark/2.0",
                "https://i.imgur.com/abc.jpg",
                "https://recent-messages.robotty.de/api/v2/recent-messages/x",
                "https://kappalol.com/api/upload",
                "https://ext.rte.net.ru:8443/api/pastas/search",
            ] {
                assert_eq!(rewrite(url), None, "{url}");
            }
        });
    }

    #[test]
    fn rewrites_protocol_relative_urls() {
        let base = "https://ext.rte.net.ru:8443";
        assert_eq!(
            with_base(Some(base), || rewrite("//cdn.7tv.app/emote/abc/2x.webp")),
            Some(format!("{base}/https://cdn.7tv.app/emote/abc/2x.webp"))
        );
    }

    #[test]
    fn rewrites_events_websocket() {
        let base = "https://ext.rte.net.ru:8443";
        assert_eq!(
            with_base(Some(base), || ws_rewrite("wss://events.7tv.io/v3")),
            Some("wss://ext.rte.net.ru:8443/7tv-proxy".to_string())
        );
        assert_eq!(
            with_base(None, || ws_rewrite("wss://events.7tv.io/v3")),
            None
        );
        assert_eq!(
            with_base(Some(base), || ws_rewrite("wss://example.com/v3")),
            None
        );
    }

    #[test]
    fn apply_respects_enabled_and_validity() {
        let _guard = base_lock().lock().unwrap_or_else(|e| e.into_inner());
        let mut s = Settings {
            proxy_enabled: true,
            proxy_url: "https://ext.rte.net.ru:8443/".into(),
            ..Default::default()
        };
        apply(&s);
        assert_eq!(base().as_deref(), Some("https://ext.rte.net.ru:8443"));
        s.proxy_enabled = false;
        apply(&s);
        assert_eq!(base(), None);
        s.proxy_enabled = true;
        s.proxy_url = "not a url".into();
        apply(&s);
        assert_eq!(base(), None);
    }
}
