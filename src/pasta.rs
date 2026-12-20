//! Copypasta search for the `/pasta` command, using the ReYohoho pasta API
//! (the same one the ReYohoho FFZ add-on's `/pasta` command queries).

use std::sync::Arc;

use gpui_kit::http_client::{AsyncBody, HttpClient, Request, http};

const PASTA_API: &str = "https://ext.rte.net.ru:8443/api/pastas/search";

/// One copypasta search result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pasta {
    pub text: String,
    pub author: Option<String>,
}

/// Searches copypastas matching `query` (up to ten results).
pub async fn search(http: Arc<dyn HttpClient>, query: &str) -> Result<Vec<Pasta>, String> {
    let body = serde_json::json!({ "query": query, "limit": 10 }).to_string();
    let req = Request::builder()
        .method(http::Method::POST)
        .uri(PASTA_API)
        .header("Content-Type", "application/json")
        .header("User-Agent", concat!("purrly/", env!("CARGO_PKG_VERSION")))
        .body(AsyncBody::from(body))
        .map_err(|e| format!("pasta search: {e}"))?;
    let resp = http
        .send(req)
        .await
        .map_err(|e| format!("pasta search: {e}"))?;
    let status = resp.status();
    let mut body = resp.into_body();
    use futures_lite::io::AsyncReadExt as _;
    let mut bytes = Vec::new();
    body.read_to_end(&mut bytes)
        .await
        .map_err(|e| format!("pasta search: {e}"))?;
    if !status.is_success() {
        return Err(format!("pasta search HTTP {status}"));
    }
    let data: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|e| format!("pasta search: {e}"))?;
    Ok(normalize(&data))
}

/// Extracts the results from the API's response shape: an array, or an
/// object holding them under `pastas`, `results` or `data` (the add-on
/// accepts any of these).
fn normalize(data: &serde_json::Value) -> Vec<Pasta> {
    let list = if let Some(arr) = data.as_array() {
        arr
    } else {
        match ["pastas", "results", "data"]
            .iter()
            .find_map(|key| data.get(*key).and_then(|v| v.as_array()))
        {
            Some(arr) => arr,
            None => return Vec::new(),
        }
    };
    list.iter()
        .filter_map(|item| {
            let (text, author) = if let Some(obj) = item.as_object() {
                let text = obj
                    .get("text")
                    .or_else(|| obj.get("content"))
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string();
                let author = obj
                    .get("author")
                    .and_then(|v| v.as_str())
                    .filter(|a| !a.is_empty())
                    .map(str::to_string);
                (text, author)
            } else {
                (item.as_str().unwrap_or_default().to_string(), None)
            };
            (!text.is_empty()).then_some(Pasta { text, author })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn normalizes_pastas_response() {
        let data = json!({
            "pastas": [
                {"id": 1, "text": "hello there", "author": "bob"},
                {"id": 2, "content": "no author"},
                {"id": 3, "text": ""},
                { "id": 4 }
            ]
        });
        assert_eq!(
            normalize(&data),
            vec![
                Pasta {
                    text: "hello there".into(),
                    author: Some("bob".into())
                },
                Pasta {
                    text: "no author".into(),
                    author: None
                },
            ]
        );
        assert_eq!(
            normalize(&json!(["plain pasta"])),
            vec![Pasta {
                text: "plain pasta".into(),
                author: None,
            }]
        );
        assert!(normalize(&json!({})).is_empty());
    }
}
