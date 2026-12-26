//! Configuration, request, and response types for [`crate::NetworkClient`].

use std::time::Duration;

use axp_browser_proto::TlsCertSummary;
use http::Method;

use crate::cookies::ClearSiteDataDirective;
use crate::loopback::MAX_HTTP_BODY_BYTES;
use crate::ssrf::IpFilterPolicy;

/// Default generic `User-Agent` header sent by [`crate::NetworkClient`].
pub const DEFAULT_USER_AGENT: &str = "axp-browser/0.1";

const DEFAULT_MAX_REDIRECTS: usize = 10;
const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// Configuration for [`crate::NetworkClient`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkClientConfig {
    /// SSRF IP filter policy enforced on the initial hop and every redirect hop.
    pub ip_policy: IpFilterPolicy,
    /// Maximum number of HTTP redirects followed before failing.
    pub max_redirects: usize,
    /// Default maximum response body size in bytes.
    pub max_body_bytes: usize,
    /// Timeout applied to TCP connect and TLS handshake.
    pub connect_timeout: Duration,
    /// Total timeout applied across all redirect hops and body reads.
    pub request_timeout: Duration,
    /// `User-Agent` header value sent when callers omit one.
    pub user_agent: String,
    /// When `true`, emit standard browser `User-Agent`, `Accept`, `Accept-Language`, and `sec-ch-ua*` headers if absent.
    pub browser_headers: bool,
    /// Optional outbound HTTP proxy URL (`http://[user:pass@]host:port`).
    pub proxy_url: Option<String>,
}

impl Default for NetworkClientConfig {
    fn default() -> Self {
        Self {
            ip_policy: IpFilterPolicy::PublicOnly,
            max_redirects: DEFAULT_MAX_REDIRECTS,
            max_body_bytes: MAX_HTTP_BODY_BYTES,
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
            request_timeout: DEFAULT_REQUEST_TIMEOUT,
            user_agent: DEFAULT_USER_AGENT.to_owned(),
            browser_headers: false,
            proxy_url: None,
        }
    }
}

/// Outbound HTTP request descriptor for [`crate::NetworkClient`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkRequest {
    /// HTTP request method.
    pub method: Method,
    /// Absolute `http://` or `https://` target URL.
    pub url: String,
    /// Request headers supplied by the caller.
    pub headers: Vec<(String, String)>,
    /// Optional request body bytes.
    pub body: Option<Vec<u8>>,
    /// Optional per-request response body cap overriding [`NetworkClientConfig::max_body_bytes`].
    pub max_body_bytes: Option<usize>,
    /// Optional `(profile_id, top_site)` partition context for attaching cookies from [`crate::CookieJar`].
    pub cookie_context: Option<(String, String)>,
    /// Optional initiating origin for evaluating CORS response headers and stripping `Set-Cookie`.
    pub cors_request_origin: Option<String>,
}

impl NetworkRequest {
    /// Build a `GET` request targeting `url` with empty headers and no body.
    #[must_use]
    pub fn get(url: impl Into<String>) -> Self {
        Self {
            method: Method::GET,
            url: url.into(),
            headers: Vec::new(),
            body: None,
            max_body_bytes: None,
            cookie_context: None,
            cors_request_origin: None,
        }
    }

    /// Build a `HEAD` request targeting `url` with empty headers and no body.
    #[must_use]
    pub fn head(url: impl Into<String>) -> Self {
        Self {
            method: Method::HEAD,
            url: url.into(),
            headers: Vec::new(),
            body: None,
            max_body_bytes: None,
            cookie_context: None,
            cors_request_origin: None,
        }
    }
}

/// Completed HTTP response returned by [`crate::NetworkClient`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkResponse {
    /// Final resolved URL after following any redirects.
    pub final_url: String,
    /// Numeric HTTP status code.
    pub status: u16,
    /// Response headers as name-value pairs.
    pub headers: Vec<(String, String)>,
    /// Raw response body bytes.
    pub body: Vec<u8>,
    /// Number of redirect hops followed to reach `final_url`.
    pub redirects_followed: usize,
    /// Extracted leaf TLS certificate and session summary for HTTPS responses.
    pub tls_summary: Option<TlsCertSummary>,
    /// Parsed `Clear-Site-Data` directive returned on an HTTPS response.
    pub clear_site_data: Option<ClearSiteDataDirective>,
}
