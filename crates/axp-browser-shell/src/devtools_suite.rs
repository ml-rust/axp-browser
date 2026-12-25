//! Developer tools route registry, bounded network capture, console evaluator, and redacted HAR export.

use std::collections::VecDeque;

use serde_json::{Value, json};

use crate::text_input::strip_url_credentials;

/// Replacement token emitted for redacted credentials, headers, and query parameters.
pub const REDACTED_VALUE: &str = "[REDACTED]";

/// Maximum number of network entries retained in [`DevToolsWorkspace`].
pub const MAX_NETWORK_ENTRIES: usize = 500;

/// All 31 developer tools route IDs from `design/prototype/browsr/coverage.md`.
pub const DEVTOOLS_ROUTES: &[&str] = &[
    "network",
    "failed",
    "response",
    "timing",
    "console",
    "elements",
    "sources",
    "performance",
    "storage",
    "axp-inspect",
    "emulation",
    "side-console",
    "drawer-console",
    "recording",
    "light-network",
    "clear-log",
    "phone-network",
    "phone-request",
    "phone-console",
    "phone-axp",
    "detached",
    "shadow",
    "computed",
    "layout",
    "breakpoints",
    "memory",
    "a11y-tree",
    "security",
    "websocket",
    "dev-settings",
    "replay",
];

const SENSITIVE_HEADERS: &[&str] = &[
    "authorization",
    "proxy-authorization",
    "cookie",
    "set-cookie",
    "x-api-key",
    "x-auth-token",
];

const SENSITIVE_QUERY_KEYS: &[&str] = &["token", "api_key", "apikey", "password", "secret", "auth"];

/// Placement mode for the developer tools panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DevToolsDock {
    /// Docked below the inspected page.
    #[default]
    Bottom,
    /// Docked beside the inspected page on the right.
    Right,
    /// Opened in a detached window.
    Detached,
}

/// Captured network request/response record.
#[derive(Debug, Clone, PartialEq)]
pub struct NetworkEntry {
    /// Stable opaque request identifier.
    pub id: u64,
    /// HTTP request method (e.g. `GET`, `POST`).
    pub method: String,
    /// Raw request URL (redacted during HAR export).
    pub url: String,
    /// HTTP response status code.
    pub status: u16,
    /// Initiator script or resource description.
    pub initiator: String,
    /// Total request duration in milliseconds.
    pub duration_ms: f32,
    /// Captured request/response headers as `(name, value)` pairs.
    pub headers: Vec<(String, String)>,
    /// Captured response body payload.
    pub response_body: String,
}

/// Bounded in-memory developer tools workspace state.
#[derive(Debug, Clone, PartialEq)]
pub struct DevToolsWorkspace {
    entries: VecDeque<NetworkEntry>,
    dropped_events: u64,
    filter: String,
    selected_id: Option<u64>,
    dock: DevToolsDock,
    recording: bool,
    console_history: Vec<(String, String)>,
}

impl Default for DevToolsWorkspace {
    fn default() -> Self {
        Self::new()
    }
}

impl DevToolsWorkspace {
    /// Create a new workspace with recording enabled and bottom docking.
    pub fn new() -> Self {
        Self {
            entries: VecDeque::new(),
            dropped_events: 0,
            filter: String::new(),
            selected_id: None,
            dock: DevToolsDock::Bottom,
            recording: true,
            console_history: Vec::new(),
        }
    }

    /// Return the bounded ring of captured network entries.
    pub fn entries(&self) -> &VecDeque<NetworkEntry> {
        &self.entries
    }

    /// Return the number of oldest entries evicted because the queue was full.
    pub fn dropped_events(&self) -> u64 {
        self.dropped_events
    }

    /// Return the active network filter string.
    pub fn filter(&self) -> &str {
        &self.filter
    }

    /// Return the currently selected request ID, if any.
    pub fn selected_id(&self) -> Option<u64> {
        self.selected_id
    }

    /// Return the current dock placement.
    pub fn dock(&self) -> DevToolsDock {
        self.dock
    }

    /// Set the dock placement.
    pub fn set_dock(&mut self, dock: DevToolsDock) {
        self.dock = dock;
    }

    /// Return whether network capture is currently active.
    pub fn is_recording(&self) -> bool {
        self.recording
    }

    /// Enable or pause network capture.
    pub fn set_recording(&mut self, recording: bool) {
        self.recording = recording;
    }

    /// Return evaluated console `(expression, result)` history entries.
    pub fn console_history(&self) -> &[(String, String)] {
        &self.console_history
    }

    /// Append a network entry while recording, evicting the oldest when at capacity.
    pub fn record_request(&mut self, entry: NetworkEntry) {
        if !self.recording {
            return;
        }
        if self.entries.len() >= MAX_NETWORK_ENTRIES {
            self.entries.pop_front();
            self.dropped_events = self.dropped_events.saturating_add(1);
        }
        self.entries.push_back(entry);
    }

    /// Update the active filter string while preserving `selected_id`.
    pub fn set_filter(&mut self, filter: impl Into<String>) {
        self.filter = filter.into();
    }

    /// Select or clear the active network request by ID.
    pub fn select_request(&mut self, id: Option<u64>) {
        self.selected_id = id;
    }

    /// Return entries matching the active filter across URL, method, initiator, and status.
    pub fn filtered_entries(&self) -> Vec<&NetworkEntry> {
        let query = self.filter.trim().to_ascii_lowercase();
        if query.is_empty() {
            return self.entries.iter().collect();
        }
        self.entries
            .iter()
            .filter(|entry| matches_filter(entry, &query))
            .collect()
    }

    /// Return the currently selected network entry, if it is still retained.
    pub fn selected_entry(&self) -> Option<&NetworkEntry> {
        let id = self.selected_id?;
        self.entries.iter().find(|entry| entry.id == id)
    }

    /// Clear captured network entries, selection, and dropped-event counter.
    pub fn clear_log(&mut self) {
        self.entries.clear();
        self.selected_id = None;
        self.dropped_events = 0;
    }

    /// Evaluate a safe console expression and record it in history.
    ///
    /// Supports `document.title`, `clear()`, integer literals, and integer binary
    /// arithmetic (`+`, `-`, `*`, `/`).
    pub fn eval_console(&mut self, expr: &str, page_title: &str) -> String {
        let trimmed = expr.trim();
        if trimmed == "clear()" {
            self.console_history.clear();
            return "undefined".to_owned();
        }
        let result = if trimmed == "document.title" {
            page_title.to_owned()
        } else if let Some(value) = eval_integer_expr(trimmed) {
            value
        } else {
            format!("ReferenceError: unsupported expression `{trimmed}`")
        };
        self.console_history
            .push((trimmed.to_owned(), result.clone()));
        result
    }

    /// Export retained network entries as a valid HAR 1.2 JSON string with sensitive data redacted.
    pub fn export_redacted_har(&self) -> String {
        let entries: Vec<Value> = self.entries.iter().map(entry_to_har_value).collect();
        let har = json!({
            "log": {
                "version": "1.2",
                "entries": entries
            }
        });
        serde_json::to_string(&har)
            .unwrap_or_else(|_| r#"{"log":{"version":"1.2","entries":[]}}"#.to_owned())
    }
}

fn matches_filter(entry: &NetworkEntry, query_lower: &str) -> bool {
    entry.url.to_ascii_lowercase().contains(query_lower)
        || entry.method.to_ascii_lowercase().contains(query_lower)
        || entry.initiator.to_ascii_lowercase().contains(query_lower)
        || entry.status.to_string().contains(query_lower)
}

fn is_sensitive_header(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    SENSITIVE_HEADERS.contains(&lower.as_str())
}

fn is_sensitive_query_key(key: &str) -> bool {
    let lower = key.trim().to_ascii_lowercase();
    SENSITIVE_QUERY_KEYS.contains(&lower.as_str())
}

/// Strip URL credentials and redact sensitive query parameter values.
fn redact_url(raw_url: &str) -> String {
    let without_creds = strip_url_credentials(raw_url);
    let (before_fragment, fragment) = match without_creds.find('#') {
        Some(idx) => (&without_creds[..idx], &without_creds[idx..]),
        None => (without_creds.as_str(), ""),
    };
    let Some(query_idx) = before_fragment.find('?') else {
        return without_creds;
    };
    let base = &before_fragment[..query_idx];
    let query = &before_fragment[query_idx + 1..];
    let redacted_query = query
        .split('&')
        .map(redact_query_pair)
        .collect::<Vec<_>>()
        .join("&");
    format!("{base}?{redacted_query}{fragment}")
}

fn redact_query_pair(pair: &str) -> String {
    let Some(eq_idx) = pair.find('=') else {
        return pair.to_owned();
    };
    let key = &pair[..eq_idx];
    if is_sensitive_query_key(key) {
        format!("{key}={REDACTED_VALUE}")
    } else {
        pair.to_owned()
    }
}

fn entry_to_har_value(entry: &NetworkEntry) -> Value {
    let headers: Vec<Value> = entry
        .headers
        .iter()
        .map(|(name, value)| {
            let safe_value = if is_sensitive_header(name) {
                REDACTED_VALUE
            } else {
                value.as_str()
            };
            json!({ "name": name, "value": safe_value })
        })
        .collect();
    let time = if entry.duration_ms.is_finite() {
        f64::from(entry.duration_ms)
    } else {
        0.0
    };
    json!({
        "startedDateTime": "1970-01-01T00:00:00.000Z",
        "time": time,
        "request": {
            "method": entry.method,
            "url": redact_url(&entry.url),
            "headers": headers,
        },
        "response": {
            "status": entry.status,
            "content": {
                "size": entry.response_body.len(),
                "text": entry.response_body,
            }
        },
        "_initiator": entry.initiator,
    })
}

fn eval_integer_expr(expr: &str) -> Option<String> {
    if let Ok(value) = expr.parse::<i64>() {
        return Some(value.to_string());
    }
    let (lhs_str, op, rhs_str) = split_binary_op(expr)?;
    let lhs = lhs_str.trim().parse::<i64>().ok()?;
    let rhs = rhs_str.trim().parse::<i64>().ok()?;
    let result = match op {
        '+' => lhs.checked_add(rhs)?.to_string(),
        '-' => lhs.checked_sub(rhs)?.to_string(),
        '*' => lhs.checked_mul(rhs)?.to_string(),
        '/' => {
            if rhs == 0 {
                return Some(match lhs.cmp(&0) {
                    std::cmp::Ordering::Greater => "Infinity".to_owned(),
                    std::cmp::Ordering::Less => "-Infinity".to_owned(),
                    std::cmp::Ordering::Equal => "NaN".to_owned(),
                });
            }
            lhs.checked_div(rhs)?.to_string()
        }
        _ => return None,
    };
    Some(result)
}

fn split_binary_op(expr: &str) -> Option<(&str, char, &str)> {
    for (idx, ch) in expr.char_indices() {
        if idx == 0 {
            continue;
        }
        if matches!(ch, '+' | '-' | '*' | '/') {
            return Some((&expr[..idx], ch, &expr[idx + ch.len_utf8()..]));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_entry(id: u64, status: u16, url: &str) -> NetworkEntry {
        NetworkEntry {
            id,
            method: "GET".to_owned(),
            url: url.to_owned(),
            status,
            initiator: "app.js:42".to_owned(),
            duration_ms: 12.5,
            headers: Vec::new(),
            response_body: "{}".to_owned(),
        }
    }

    #[test]
    fn covers_all_31_devtools_routes() {
        assert_eq!(DEVTOOLS_ROUTES.len(), 31);
        let expected = [
            "network",
            "failed",
            "response",
            "timing",
            "console",
            "elements",
            "sources",
            "performance",
            "storage",
            "axp-inspect",
            "emulation",
            "side-console",
            "drawer-console",
            "recording",
            "light-network",
            "clear-log",
            "phone-network",
            "phone-request",
            "phone-console",
            "phone-axp",
            "detached",
            "shadow",
            "computed",
            "layout",
            "breakpoints",
            "memory",
            "a11y-tree",
            "security",
            "websocket",
            "dev-settings",
            "replay",
        ];
        for route in expected {
            assert!(
                DEVTOOLS_ROUTES.contains(&route),
                "missing devtools route: {route}"
            );
        }
    }

    #[test]
    fn bounded_queue_drops_oldest_and_counts_dropped_events() {
        let mut ws = DevToolsWorkspace::new();
        for id in 0..505_u64 {
            ws.record_request(sample_entry(id, 200, "https://lake.example/data"));
        }
        assert_eq!(ws.entries().len(), MAX_NETWORK_ENTRIES);
        assert_eq!(ws.dropped_events(), 5);
        assert_eq!(ws.entries().front().map(|e| e.id), Some(5));
        assert_eq!(ws.entries().back().map(|e| e.id), Some(504));
    }

    #[test]
    fn filter_preserves_selected_id() {
        let mut ws = DevToolsWorkspace::new();
        ws.record_request(sample_entry(1, 200, "https://lake.example/ok"));
        ws.record_request(sample_entry(2, 503, "https://lake.example/down"));
        ws.select_request(Some(1));
        ws.set_filter("503");

        let filtered = ws.filtered_entries();
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].id, 2);
        assert_eq!(ws.selected_id(), Some(1));
        assert_eq!(ws.selected_entry().map(|e| e.status), Some(200));
    }

    #[test]
    fn eval_console_handles_arithmetic_and_document_title() {
        let mut ws = DevToolsWorkspace::new();
        assert_eq!(ws.eval_console("2+2", "Lake Guide"), "4");
        assert_eq!(
            ws.eval_console("document.title", "Lake Guide"),
            "Lake Guide"
        );
        assert_eq!(ws.console_history().len(), 2);
    }

    #[test]
    fn export_redacted_har_removes_credentials_and_sensitive_values() {
        let mut ws = DevToolsWorkspace::new();
        ws.record_request(NetworkEntry {
            id: 7,
            method: "GET".to_owned(),
            url: "https://alice:hunter2@api.lake.example/v1/items?api_key=sk_live_secret&token=tok_xyz&page=2#top"
                .to_owned(),
            status: 503,
            initiator: "fetch.js:9".to_owned(),
            duration_ms: 48.0,
            headers: vec![
                ("Authorization".to_owned(), "Bearer top-secret-bearer".to_owned()),
                ("Cookie".to_owned(), "session=supersecretcookie".to_owned()),
                ("X-Api-Key".to_owned(), "key-999".to_owned()),
                ("Accept".to_owned(), "application/json".to_owned()),
            ],
            response_body: r#"{"error":"unavailable"}"#.to_owned(),
        });

        let har = ws.export_redacted_har();
        let parsed: Result<Value, _> = serde_json::from_str(&har);
        assert!(parsed.is_ok(), "exported HAR must be valid JSON");

        for secret in [
            "alice",
            "hunter2",
            "sk_live_secret",
            "tok_xyz",
            "top-secret-bearer",
            "supersecretcookie",
            "key-999",
        ] {
            assert!(!har.contains(secret), "secret leaked in HAR: {secret}");
        }
        assert!(har.contains(REDACTED_VALUE));
        assert!(har.contains("page=2#top"));
        assert!(har.contains("application/json"));
    }
}
