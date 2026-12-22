//! Crash and broken-site diagnostic report schemas and URL sanitization.

use serde::{Deserialize, Serialize};

/// Classification of a browser crash, hang, or IPC failure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CrashKind {
    /// Host process panic caught at a boundary.
    HostPanic,
    /// Sandboxed renderer process exited unexpectedly.
    RendererExit {
        /// Process exit code when terminated normally.
        exit_code: Option<i32>,
        /// Unix signal number when terminated by a signal.
        signal: Option<i32>,
    },
    /// Panic inside a renderer task.
    RendererTaskPanic,
    /// Renderer stopped responding to heartbeats.
    RendererHang {
        /// Elapsed unresponsive duration in milliseconds.
        unresponsive_ms: u64,
    },
    /// Malformed or unexpected IPC protocol frame.
    IpcProtocolError,
}

/// Structured crash report suitable for local inspection or opt-in upload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrashReport {
    /// Unique report identifier.
    pub report_id: String,
    /// Unix timestamp in milliseconds when the crash was recorded.
    pub timestamp_ms: u64,
    /// Failure classification.
    pub kind: CrashKind,
    /// Application version string.
    pub app_version: String,
    /// Human-readable crash summary message.
    pub message: String,
    /// Optional renderer slot identifier.
    pub renderer_slot: Option<u64>,
    /// Optional sanitized `http`/`https` URL active at crash time.
    pub sanitized_url: Option<String>,
}

/// User-selected category describing a broken website report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BrokenSiteCategory {
    /// Visual layout, clipping, or styling failure.
    Layout,
    /// Tab or renderer crash on the page.
    Crash,
    /// Audio, video, or media playback failure.
    Media,
    /// Authentication or login flow failure.
    Login,
    /// Excessive latency or unresponsiveness.
    Slow,
    /// Any other compatibility issue.
    Other,
}

/// User-submitted broken-site compatibility report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrokenSiteReport {
    /// Unique report identifier.
    pub report_id: String,
    /// Unix timestamp in milliseconds when the report was created.
    pub timestamp_ms: u64,
    /// Sanitized `http`/`https` URL of the affected page.
    pub sanitized_url: String,
    /// Issue category selected by the user.
    pub category: BrokenSiteCategory,
    /// Optional free-text description provided by the user.
    pub description: String,
    /// Application version string.
    pub app_version: String,
}

/// Sanitize a URL for inclusion in diagnostic reports.
///
/// Accepts only `http` and `https` URLs, strips userinfo (`user:pass@`),
/// query strings (`?...`), and fragments (`#...`), and rejects `file://`,
/// `data:`, `blob:`, `browsr://`, and any other non-HTTP(S) scheme.
#[must_use]
pub fn sanitize_report_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.bytes().any(|b| b.is_ascii_control()) {
        return None;
    }
    let (scheme, rest) = if let Some(r) = strip_scheme_ignore_case(trimmed, "https://") {
        ("https", r)
    } else {
        let r = strip_scheme_ignore_case(trimmed, "http://")?;
        ("http", r)
    };

    let without_fragment = rest.split('#').next()?;
    let without_query = without_fragment.split('?').next()?;
    let (authority, path) = match without_query.find('/') {
        Some(idx) => (&without_query[..idx], &without_query[idx..]),
        None => (without_query, ""),
    };
    if authority.contains('\\') {
        return None;
    }
    let host_port = authority.rsplit('@').next()?;
    if host_port.is_empty() || host_port.starts_with(':') || host_port.starts_with("[]") {
        return None;
    }

    Some(format!("{scheme}://{host_port}{path}"))
}

fn strip_scheme_ignore_case<'a>(input: &'a str, scheme_prefix: &str) -> Option<&'a str> {
    let len = scheme_prefix.len();
    if input.len() < len || !input.is_char_boundary(len) {
        return None;
    }
    if input[..len].eq_ignore_ascii_case(scheme_prefix) {
        Some(&input[len..])
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_report_url_strips_userinfo_query_and_fragment() {
        assert_eq!(
            sanitize_report_url("https://user:secret@example.com:8443/path/to/page?token=123#frag"),
            Some("https://example.com:8443/path/to/page".to_owned())
        );
        assert_eq!(
            sanitize_report_url("HTTP://alice@Example.ORG?a=1#b"),
            Some("http://Example.ORG".to_owned())
        );
        assert_eq!(
            sanitize_report_url("  https://example.com/ok  "),
            Some("https://example.com/ok".to_owned())
        );
    }

    #[test]
    fn sanitize_report_url_rejects_disallowed_schemes_and_empty_host() {
        for raw in [
            "file:///etc/passwd",
            "data:text/html,<script>alert(1)</script>",
            "blob:https://example.com/uuid",
            "browsr://settings",
            "javascript:alert(1)",
            "about:blank",
            "https://",
            "https://user:pass@",
            "https://example.com\r\n/path",
            "https://example.com\\@evil.com/path",
            "https://:8080/x",
            "https://[]/x",
            "",
        ] {
            assert_eq!(sanitize_report_url(raw), None, "expected None for {raw}");
        }
    }

    #[test]
    fn crash_and_broken_site_reports_round_trip_serde() {
        let crash = CrashReport {
            report_id: "c-1".to_owned(),
            timestamp_ms: 1_700_000_000_000,
            kind: CrashKind::RendererExit {
                exit_code: None,
                signal: Some(11),
            },
            app_version: "0.1.0".to_owned(),
            message: "sigsegv".to_owned(),
            renderer_slot: Some(3),
            sanitized_url: sanitize_report_url("https://example.com/a?b=c"),
        };
        let json = serde_json::to_string(&crash).expect("serialize crash");
        let decoded: CrashReport = serde_json::from_str(&json).expect("deserialize crash");
        assert_eq!(decoded, crash);

        let site = BrokenSiteReport {
            report_id: "b-1".to_owned(),
            timestamp_ms: 1_700_000_000_001,
            sanitized_url: "https://example.com/".to_owned(),
            category: BrokenSiteCategory::Media,
            description: "video stalls".to_owned(),
            app_version: "0.1.0".to_owned(),
        };
        let sjson = serde_json::to_string(&site).expect("serialize site");
        let sdecoded: BrokenSiteReport = serde_json::from_str(&sjson).expect("deserialize site");
        assert_eq!(sdecoded, site);
    }
}
