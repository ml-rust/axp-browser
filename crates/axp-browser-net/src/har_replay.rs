//! Offline HAR 1.2 replay store for deterministic, zero-network site coverage runs.
//!
//! Only compiled when the default-off `site-replay` Cargo feature is enabled.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::path::Path;
use std::sync::{Mutex, PoisonError};

use serde::Deserialize;

use crate::error::NetError;
use crate::websocket::base64_decode;

/// Hop-by-hop and transfer/encoding headers stripped when serving decoded HAR bodies.
const STRIPPED_HEADERS: &[&str] = &["content-encoding", "transfer-encoding", "content-length"];

/// Decoded HTTP response served strictly from a [`HarReplayStore`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HarReplayResponse {
    /// Numeric HTTP status code recorded in the HAR entry.
    pub status: u16,
    /// Response headers with `content-encoding`, `transfer-encoding`, and `content-length` stripped.
    pub headers: Vec<(String, String)>,
    /// Decoded raw response body bytes.
    pub body: Vec<u8>,
}

#[derive(Debug, Default)]
struct CorsPreflightHint {
    allow_origin: String,
    allow_credentials: bool,
    allow_methods: Vec<String>,
    allow_headers: Vec<String>,
}

impl CorsPreflightHint {
    fn to_response(&self) -> HarReplayResponse {
        let mut headers = vec![(
            "access-control-allow-origin".to_owned(),
            self.allow_origin.clone(),
        )];
        if self.allow_credentials {
            headers.push((
                "access-control-allow-credentials".to_owned(),
                "true".to_owned(),
            ));
        }
        if !self.allow_methods.is_empty() {
            headers.push((
                "access-control-allow-methods".to_owned(),
                self.allow_methods.join(", "),
            ));
        }
        if !self.allow_headers.is_empty() {
            headers.push((
                "access-control-allow-headers".to_owned(),
                self.allow_headers.join(", "),
            ));
        }
        HarReplayResponse {
            status: 204,
            headers,
            body: Vec::new(),
        }
    }
}

/// Offline HAR 1.2 replay store mapping `(METHOD_UPPER, URL)` to decoded responses.
///
/// Lookup order:
/// 1. Exact `(METHOD_UPPER, exact_url)`.
/// 2. Fallback `(METHOD_UPPER, url_without_query)` with `?.*` and `#.*` stripped.
/// 3. For `OPTIONS` preflight requests only: synthesize a 204 CORS preflight response if a
///    recorded entry for the same URL (exact or without query) carried
///    `access-control-allow-origin`.
/// 4. Miss: records `"METHOD_UPPER url"` in [`Self::unrecorded_requests`] and returns an error.
#[derive(Debug)]
pub struct HarReplayStore {
    exact: HashMap<(String, String), HarReplayResponse>,
    without_query: HashMap<(String, String), HarReplayResponse>,
    cors_by_url: HashMap<String, CorsPreflightHint>,
    cors_without_query: HashMap<String, CorsPreflightHint>,
    unrecorded: Mutex<Vec<String>>,
}

#[derive(Debug, Deserialize)]
struct HarFile {
    log: HarLog,
}

#[derive(Debug, Deserialize)]
struct HarLog {
    #[serde(default)]
    entries: Vec<HarEntry>,
}

#[derive(Debug, Deserialize)]
struct HarEntry {
    request: HarRequest,
    response: HarResponse,
}

#[derive(Debug, Deserialize)]
struct HarRequest {
    method: String,
    url: String,
    #[serde(default)]
    headers: Vec<HarHeader>,
}

#[derive(Debug, Deserialize)]
struct HarResponse {
    #[serde(default)]
    status: i32,
    #[serde(default)]
    headers: Vec<HarHeader>,
    #[serde(default)]
    content: HarContent,
}

#[derive(Debug, Deserialize)]
struct HarHeader {
    name: String,
    value: String,
}

#[derive(Debug, Default, Deserialize)]
struct HarContent {
    text: Option<String>,
    encoding: Option<String>,
    #[serde(rename = "mimeType")]
    mime_type: Option<String>,
}

impl HarReplayStore {
    /// Parse a standard HAR 1.2 JSON document into an offline replay store.
    pub fn from_json(json: &str) -> Result<Self, NetError> {
        let parsed: HarFile =
            serde_json::from_str(json).map_err(|err| NetError::Json(err.to_string()))?;
        let mut exact = HashMap::with_capacity(parsed.log.entries.len());
        let mut without_query = HashMap::with_capacity(parsed.log.entries.len());
        let mut cors_by_url: HashMap<String, CorsPreflightHint> = HashMap::new();
        let mut cors_without_query: HashMap<String, CorsPreflightHint> = HashMap::new();

        for entry in parsed.log.entries {
            if !(100..=599).contains(&entry.response.status) {
                continue;
            }
            let method = entry.request.method.to_ascii_uppercase();
            let raw_url = entry.request.url;
            let stripped_url = strip_query_and_fragment(&raw_url).to_owned();
            let req_headers = entry.request.headers;
            let response = decode_har_response(entry.response)?;

            record_cors_hint(
                &mut cors_by_url,
                raw_url.clone(),
                &method,
                &req_headers,
                &response.headers,
            );
            record_cors_hint(
                &mut cors_without_query,
                stripped_url.clone(),
                &method,
                &req_headers,
                &response.headers,
            );

            insert_har_entry(&mut exact, (method.clone(), raw_url), response.clone());
            insert_har_entry(&mut without_query, (method, stripped_url), response);
        }

        Ok(Self {
            exact,
            without_query,
            cors_by_url,
            cors_without_query,
            unrecorded: Mutex::new(Vec::new()),
        })
    }

    /// Read and parse a HAR 1.2 file from disk.
    pub fn from_path(path: impl AsRef<Path>) -> Result<Self, NetError> {
        let text = std::fs::read_to_string(path.as_ref()).map_err(|err| NetError::Io {
            message: format!(
                "failed to read HAR file `{}`: {err}",
                path.as_ref().display()
            ),
        })?;
        Self::from_json(&text)
    }

    /// Look up a recorded response for `(method, url)` without touching the network.
    ///
    /// Falls back from exact URL match to URL with query and fragment stripped.
    /// Records misses in [`Self::unrecorded_requests`] and returns [`NetError::Http`].
    pub fn lookup(&self, method: &str, url: &str) -> Result<HarReplayResponse, NetError> {
        let method_upper = method.to_ascii_uppercase();
        if let Some(resp) = self.exact.get(&(method_upper.clone(), url.to_owned())) {
            return Ok(resp.clone());
        }
        let base_url = strip_query_and_fragment(url);
        if let Some(resp) = self
            .without_query
            .get(&(method_upper.clone(), base_url.to_owned()))
        {
            return Ok(resp.clone());
        }
        if method_upper == "OPTIONS"
            && let Some(hint) = self
                .cors_by_url
                .get(url)
                .or_else(|| self.cors_without_query.get(base_url))
        {
            return Ok(hint.to_response());
        }
        let miss = format!("{method_upper} {url}");
        let mut guard = self
            .unrecorded
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        guard.push(miss.clone());
        Err(NetError::Http(format!("offline HAR replay miss: {miss}")))
    }

    /// Return all `"METHOD URL"` requests that had no matching entry in this HAR store.
    #[must_use]
    pub fn unrecorded_requests(&self) -> Vec<String> {
        self.unrecorded
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

fn push_unique_str(list: &mut Vec<String>, value: String) {
    if !value.is_empty() && !list.iter().any(|existing| existing == &value) {
        list.push(value);
    }
}

fn record_cors_hint(
    map: &mut HashMap<String, CorsPreflightHint>,
    url: String,
    method: &str,
    req_headers: &[HarHeader],
    resp_headers: &[(String, String)],
) {
    let Some((_, allow_origin)) = resp_headers
        .iter()
        .find(|(k, v)| k == "access-control-allow-origin" && !v.trim().is_empty())
    else {
        return;
    };
    let allow_credentials = resp_headers.iter().any(|(k, v)| {
        k == "access-control-allow-credentials" && v.trim().eq_ignore_ascii_case("true")
    });
    let hint = map.entry(url).or_insert_with(|| CorsPreflightHint {
        allow_origin: allow_origin.trim().to_owned(),
        allow_credentials,
        allow_methods: Vec::new(),
        allow_headers: Vec::new(),
    });
    if allow_credentials {
        hint.allow_credentials = true;
    }
    push_unique_str(&mut hint.allow_methods, method.to_owned());
    for (k, v) in resp_headers {
        if k == "access-control-allow-headers" {
            for token in v.split(',').map(|t| t.trim().to_ascii_lowercase()) {
                push_unique_str(&mut hint.allow_headers, token);
            }
        }
    }
    for hdr in req_headers {
        let lower = hdr.name.trim().to_ascii_lowercase();
        if lower.is_empty()
            || lower.starts_with(':')
            || matches!(
                lower.as_str(),
                "accept" | "accept-language" | "content-language" | "origin"
            )
        {
            continue;
        }
        push_unique_str(&mut hint.allow_headers, lower);
    }
}

fn insert_har_entry(
    map: &mut HashMap<(String, String), HarReplayResponse>,
    key: (String, String),
    response: HarReplayResponse,
) {
    match map.entry(key) {
        Entry::Vacant(slot) => {
            slot.insert(response);
        }
        Entry::Occupied(mut slot) => {
            let existing_empty = slot.get().body.is_empty();
            let new_non_empty_2xx =
                !response.body.is_empty() && (200..300).contains(&response.status);
            if existing_empty && new_non_empty_2xx {
                slot.insert(response);
            }
        }
    }
}

fn strip_query_and_fragment(url: &str) -> &str {
    let end = url.find(['?', '#']).unwrap_or(url.len());
    &url[..end]
}

fn decode_har_response(response: HarResponse) -> Result<HarReplayResponse, NetError> {
    let mut headers: Vec<(String, String)> = response
        .headers
        .into_iter()
        .filter(|h| {
            let name_lower = h.name.to_ascii_lowercase();
            !STRIPPED_HEADERS.contains(&name_lower.as_str())
        })
        .map(|h| (h.name.to_ascii_lowercase(), h.value))
        .collect();

    if !headers.iter().any(|(name, _)| name == "content-type")
        && let Some(mime) = response.content.mime_type
        && !mime.trim().is_empty()
    {
        headers.push(("content-type".to_owned(), mime));
    }

    let body = match response.content.text {
        None => Vec::new(),
        Some(text) => {
            let is_base64 = response
                .content
                .encoding
                .as_deref()
                .is_some_and(|enc| enc.eq_ignore_ascii_case("base64"));
            if is_base64 {
                let compact: String = text.chars().filter(|c| !c.is_ascii_whitespace()).collect();
                base64_decode(&compact)?
            } else {
                text.into_bytes()
            }
        }
    };

    Ok(HarReplayResponse {
        status: response.status as u16,
        headers,
        body,
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use crate::{NetworkClient, NetworkClientConfig, NetworkRequest};

    use super::*;

    fn sample_har_json() -> &'static str {
        r#"{
            "log": {
                "entries": [
                    {
                        "request": {
                            "method": "GET",
                            "url": "https://example.test/data?v=1"
                        },
                        "response": {
                            "status": 200,
                            "headers": [
                                { "name": "Content-Type", "value": "application/octet-stream" },
                                { "name": "Content-Encoding", "value": "gzip" },
                                { "name": "Transfer-Encoding", "value": "chunked" },
                                { "name": "Content-Length", "value": "999" }
                            ],
                            "content": {
                                "text": "aGVsbG8g\nd29ybGQ=",
                                "encoding": "base64",
                                "mimeType": "application/octet-stream"
                            }
                        }
                    },
                    {
                        "request": {
                            "method": "GET",
                            "url": "https://example.test/start"
                        },
                        "response": {
                            "status": 302,
                            "headers": [
                                { "name": "Location", "value": "/final" }
                            ],
                            "content": {
                                "text": "",
                                "mimeType": "text/plain"
                            }
                        }
                    },
                    {
                        "request": {
                            "method": "GET",
                            "url": "https://example.test/final"
                        },
                        "response": {
                            "status": 200,
                            "headers": [
                                { "name": "Content-Type", "value": "text/html" }
                            ],
                            "content": {
                                "text": "<h1>Done</h1>",
                                "mimeType": "text/html"
                            }
                        }
                    }
                ]
            }
        }"#
    }

    #[test]
    fn har_replay_exact_match_base64_and_header_stripping() {
        let store = HarReplayStore::from_json(sample_har_json()).expect("parse HAR");
        let resp = store
            .lookup("get", "https://example.test/data?v=1")
            .expect("lookup exact");
        assert_eq!(resp.status, 200);
        assert_eq!(resp.body, b"hello world");
        assert!(
            resp.headers
                .iter()
                .any(|(k, v)| k == "content-type" && v == "application/octet-stream")
        );
        for forbidden in ["content-encoding", "transfer-encoding", "content-length"] {
            assert!(
                !resp.headers.iter().any(|(k, _)| k == forbidden),
                "header `{forbidden}` must be stripped"
            );
        }
        assert!(store.unrecorded_requests().is_empty());
    }

    #[test]
    fn har_replay_fallback_without_query() {
        let store = HarReplayStore::from_json(sample_har_json()).expect("parse HAR");
        let resp = store
            .lookup("GET", "https://example.test/data?v=2#frag")
            .expect("lookup fallback");
        assert_eq!(resp.status, 200);
        assert_eq!(resp.body, b"hello world");
        assert!(store.unrecorded_requests().is_empty());
    }

    #[tokio::test]
    async fn har_replay_logs_unrecorded_and_never_dials_network() {
        let store = Arc::new(HarReplayStore::from_json(sample_har_json()).expect("parse HAR"));
        let client = NetworkClient::new(NetworkClientConfig::default())
            .expect("client")
            .with_har_replay(Arc::clone(&store));
        let err = client
            .send(NetworkRequest::get("https://nonexistent.invalid/missing"))
            .await
            .expect_err("miss must error offline");
        assert!(err.to_string().contains("offline HAR replay miss"));
        assert_eq!(
            store.unrecorded_requests(),
            vec!["GET https://nonexistent.invalid/missing".to_owned()]
        );
    }

    #[tokio::test]
    async fn har_replay_follows_redirect_chain_offline() {
        let store = Arc::new(HarReplayStore::from_json(sample_har_json()).expect("parse HAR"));
        let client = NetworkClient::new(NetworkClientConfig::default())
            .expect("client")
            .with_har_replay(Arc::clone(&store));
        let resp = client
            .send(NetworkRequest::get("https://example.test/start"))
            .await
            .expect("redirect chain");
        assert_eq!(resp.final_url, "https://example.test/final");
        assert_eq!(resp.status, 200);
        assert_eq!(resp.redirects_followed, 1);
        assert_eq!(resp.body, b"<h1>Done</h1>");
        assert!(store.unrecorded_requests().is_empty());
    }

    #[test]
    fn har_replay_replaces_empty_200_entry_with_later_non_empty_200() {
        let json = r#"{
            "log": {
                "entries": [
                    {
                        "request": {
                            "method": "GET",
                            "url": "https://example.test/editor.main.js"
                        },
                        "response": {
                            "status": 200,
                            "headers": [],
                            "content": { "text": "", "mimeType": "application/javascript" }
                        }
                    },
                    {
                        "request": {
                            "method": "GET",
                            "url": "https://example.test/editor.main.js"
                        },
                        "response": {
                            "status": 200,
                            "headers": [],
                            "content": { "text": "console.log('ready');", "mimeType": "application/javascript" }
                        }
                    }
                ]
            }
        }"#;
        let store = HarReplayStore::from_json(json).expect("parse HAR");
        let resp = store
            .lookup("GET", "https://example.test/editor.main.js")
            .expect("lookup editor.main.js");
        assert_eq!(resp.status, 200);
        assert_eq!(resp.body, b"console.log('ready');");
    }

    #[test]
    fn har_replay_synthesizes_options_preflight_only_for_cors_entries() {
        let json = r#"{
            "log": {
                "entries": [
                    {
                        "request": {
                            "method": "QUERY",
                            "url": "https://api.example.test/products",
                            "headers": [
                                { "name": ":method", "value": "QUERY" },
                                { "name": "content-type", "value": "application/json" },
                                { "name": "origin", "value": "https://app.example.test" }
                            ]
                        },
                        "response": {
                            "status": 200,
                            "headers": [
                                { "name": "Access-Control-Allow-Origin", "value": "*" }
                            ],
                            "content": { "text": "[]", "mimeType": "application/json" }
                        }
                    },
                    {
                        "request": {
                            "method": "GET",
                            "url": "https://same.example.test/private",
                            "headers": [
                                { "name": "x-custom", "value": "1" }
                            ]
                        },
                        "response": {
                            "status": 200,
                            "headers": [],
                            "content": { "text": "secret", "mimeType": "text/plain" }
                        }
                    }
                ]
            }
        }"#;
        let store = HarReplayStore::from_json(json).expect("parse HAR");
        let preflight = store
            .lookup("OPTIONS", "https://api.example.test/products")
            .expect("synthesize CORS preflight");
        assert_eq!(preflight.status, 204);
        assert!(
            preflight
                .headers
                .contains(&("access-control-allow-origin".to_owned(), "*".to_owned()))
        );
        assert!(preflight.headers.contains(&(
            "access-control-allow-methods".to_owned(),
            "QUERY".to_owned()
        )));
        assert!(
            preflight
                .headers
                .iter()
                .any(|(k, v)| k == "access-control-allow-headers" && v.contains("content-type"))
        );
        assert!(store.unrecorded_requests().is_empty());

        let err = store
            .lookup("OPTIONS", "https://same.example.test/private")
            .expect_err("non-CORS entry must not synthesize preflight");
        assert!(err.to_string().contains("offline HAR replay miss"));
    }
}
