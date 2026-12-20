//! Open-web HTTP/1.1 and HTTP/2 client with TLS (`rustls`), pinned single-resolution
//! SSRF dialing, cross-origin redirect sanitization, and bounded response reading.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axp_browser_proto::{ShieldMode, TlsCertSummary};
use bytes::{Bytes, BytesMut};
use http::header::{HeaderName, HeaderValue};
use http::{HeaderMap, Method, Request, header};
use http_body_util::{BodyExt, Full};
use hyper::client::conn::{http1, http2};
use hyper_util::rt::{TokioExecutor, TokioIo};
use rustls::RootCertStore;
use rustls_pki_types::ServerName;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use url::{Host, Url};

use crate::broker::sanitize_redirect_headers;
use crate::client_privacy::{
    apply_cors_set_cookie_policy, apply_post_response_privacy, apply_pre_resolve_privacy,
    apply_redirect_method_rewrite, find_header_value, is_hsts_host,
};
use crate::cookies::{ClearSiteDataDirective, Cookie, CookieJar};
use crate::error::NetError;
use crate::filter::FilterEngine;
use crate::hsts::HstsStore;
use crate::loopback::MAX_HTTP_BODY_BYTES;
use crate::singleflight::{SingleFlight, SingleFlightKey};
use crate::ssrf::{IpFilterPolicy, resolve_and_filter_host};
use crate::tls_info::extract_tls_summary;

/// Default generic `User-Agent` header sent by [`NetworkClient`].
pub const DEFAULT_USER_AGENT: &str = "axp-browser/0.1";

const DEFAULT_MAX_REDIRECTS: usize = 10;
const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// Configuration for [`NetworkClient`].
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
        }
    }
}

/// Outbound HTTP request descriptor for [`NetworkClient`].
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
    /// Optional `(profile_id, top_site)` partition context for attaching cookies from [`CookieJar`].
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
}

/// Completed HTTP response returned by [`NetworkClient`].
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

/// Open-web HTTP/1.1 + HTTP/2 + TLS client with pinned single-resolution SSRF dialing.
#[derive(Debug, Clone)]
pub struct NetworkClient {
    config: NetworkClientConfig,
    tls_config: Arc<rustls::ClientConfig>,
    cookie_jar: Option<Arc<Mutex<CookieJar>>>,
    shield_mode: ShieldMode,
    filter_engine: Option<Arc<FilterEngine>>,
    hsts_store: Option<Arc<Mutex<HstsStore>>>,
    singleflight: Arc<SingleFlight<NetworkResponse>>,
}

impl NetworkClient {
    /// Construct a client trusting Mozilla root certificates from `webpki-roots`.
    pub fn new(config: NetworkClientConfig) -> Result<Self, NetError> {
        let mut root_store = RootCertStore::empty();
        root_store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        Self::with_custom_roots(config, root_store)
    }

    /// Construct a client with a custom TLS root store while keeping strict verification enabled.
    pub fn with_custom_roots(
        config: NetworkClientConfig,
        root_store: RootCertStore,
    ) -> Result<Self, NetError> {
        // `ring` is retained to avoid a CMake build dependency until `aws-lc-rs` is enabled.
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let mut tls_config = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|err| NetError::Http(format!("TLS protocol setup failed: {err}")))?
            .with_root_certificates(root_store)
            .with_no_client_auth();
        tls_config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
        Ok(Self {
            config,
            tls_config: Arc::new(tls_config),
            cookie_jar: None,
            shield_mode: ShieldMode::Standard,
            filter_engine: None,
            hsts_store: None,
            singleflight: Arc::new(SingleFlight::new()),
        })
    }

    /// Attach an origin-partitioned [`CookieJar`] used when requests supply `cookie_context`.
    #[must_use]
    pub fn with_cookie_jar(mut self, jar: Arc<Mutex<CookieJar>>) -> Self {
        self.cookie_jar = Some(jar);
        self
    }

    /// Configure the [`ShieldMode`] used for tracking-parameter stripping and filter checks.
    #[must_use]
    pub const fn with_shield_mode(mut self, mode: ShieldMode) -> Self {
        self.shield_mode = mode;
        self
    }

    /// Attach a pre-resolve [`FilterEngine`] checked before DNS resolution on every hop.
    #[must_use]
    pub fn with_filter_engine(mut self, engine: Arc<FilterEngine>) -> Self {
        self.filter_engine = Some(engine);
        self
    }

    /// Attach an [`HstsStore`] for HTTP-to-HTTPS upgrades and `Strict-Transport-Security` learning.
    #[must_use]
    pub fn with_hsts_store(mut self, store: Arc<Mutex<HstsStore>>) -> Self {
        self.hsts_store = Some(store);
        self
    }

    /// Return the persistent profile ID attached to the configured [`CookieJar`], if any.
    #[must_use]
    pub fn attached_cookie_profile(&self) -> Option<String> {
        let jar = self.cookie_jar.as_ref()?;
        jar.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .attached_profile()
            .map(str::to_owned)
    }

    /// Return the active client configuration.
    #[must_use]
    pub const fn config(&self) -> &NetworkClientConfig {
        &self.config
    }

    /// Issue a `GET` request to `url` using default headers and configured limits.
    pub async fn get(&self, url: &str) -> Result<NetworkResponse, NetError> {
        self.send(NetworkRequest::get(url)).await
    }

    /// Execute a deduplicated `GET` request routed through this client's [`SingleFlight`] table.
    pub async fn send_deduped_get(
        &self,
        key: SingleFlightKey,
        req: NetworkRequest,
    ) -> Result<Arc<NetworkResponse>, NetError> {
        self.singleflight
            .do_fetch(&key.profile_id, &key.origin_scope, &key.url, || async {
                self.send(req).await
            })
            .await
    }

    /// Execute `request`, enforcing timeouts, pinned SSRF resolution, redirects, and body caps.
    pub async fn send(&self, request: NetworkRequest) -> Result<NetworkResponse, NetError> {
        let max_body_bytes = request.max_body_bytes.unwrap_or(self.config.max_body_bytes);
        let timeout = self.config.request_timeout;
        tokio::time::timeout(timeout, self.send_with_redirects(request, max_body_bytes))
            .await
            .map_err(|_| NetError::Http("request timed out".to_owned()))?
    }

    async fn send_with_redirects(
        &self,
        request: NetworkRequest,
        max_body_bytes: usize,
    ) -> Result<NetworkResponse, NetError> {
        let cookie_context = request.cookie_context;
        let top_site = cookie_context.as_ref().map(|(_, s)| s.as_str());
        let initial_url = apply_pre_resolve_privacy(
            &request.url,
            top_site,
            self.shield_mode,
            self.filter_engine.as_deref(),
            self.hsts_store.as_ref(),
        )?;
        let mut target = parse_target_url(&initial_url)?;
        let mut method = request.method;
        let mut headers = request.headers;
        let mut body = request.body;
        let cors_request_origin = request.cors_request_origin;
        let mut redirects_followed = 0usize;

        loop {
            let is_top_level_safe_navigation =
                (method == Method::GET || method == Method::HEAD) && cors_request_origin.is_none();
            let hop_headers = self.headers_with_jar_cookies(
                &target,
                cookie_context.as_ref(),
                &headers,
                is_top_level_safe_navigation,
            );
            let (status, mut resp_headers, resp_body, tls_summary) = self
                .execute_hop(
                    &target,
                    &method,
                    &hop_headers,
                    body.as_deref(),
                    max_body_bytes,
                )
                .await?;

            let clear_site_data = apply_post_response_privacy(
                target.is_tls,
                &target.host,
                &target.origin,
                &resp_headers,
                cookie_context.as_ref(),
                self.cookie_jar.as_ref(),
                self.hsts_store.as_ref(),
            );

            let cors_strip_set_cookie = apply_cors_set_cookie_policy(
                cors_request_origin.as_deref(),
                target.url.scheme(),
                &target.host_header,
                &method,
                &hop_headers,
                cookie_context.is_some(),
                &mut resp_headers,
            );
            if !cors_strip_set_cookie {
                self.store_response_cookies(&target, cookie_context.as_ref(), &resp_headers);
            }

            let next_location = if is_redirect_status(status) {
                find_header_value(&resp_headers, "location").map(ToOwned::to_owned)
            } else {
                None
            };
            let Some(location) = next_location else {
                return Ok(NetworkResponse {
                    final_url: target.url.to_string(),
                    status,
                    headers: resp_headers,
                    body: resp_body,
                    redirects_followed,
                    tls_summary,
                    clear_site_data,
                });
            };

            if redirects_followed >= self.config.max_redirects {
                return Err(NetError::Http(format!(
                    "redirect limit exceeded ({})",
                    self.config.max_redirects
                )));
            }

            target = self.prepare_next_hop(
                &target,
                &location,
                status,
                top_site,
                &mut method,
                &mut body,
                &mut headers,
            )?;
            redirects_followed = redirects_followed.saturating_add(1);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn prepare_next_hop(
        &self,
        current: &TargetUrl,
        location: &str,
        status: u16,
        top_site: Option<&str>,
        method: &mut Method,
        body: &mut Option<Vec<u8>>,
        headers: &mut Vec<(String, String)>,
    ) -> Result<TargetUrl, NetError> {
        let joined_url = current
            .url
            .join(location)
            .map_err(|err| NetError::InvalidUrl {
                url: location.to_owned(),
                reason: err.to_string(),
            })?;
        let checked_next_url = apply_pre_resolve_privacy(
            joined_url.as_str(),
            top_site,
            self.shield_mode,
            self.filter_engine.as_deref(),
            self.hsts_store.as_ref(),
        )?;
        let next_target = parse_target_url(&checked_next_url)?;
        sanitize_redirect_headers(&current.origin, &next_target.origin, headers);
        apply_redirect_method_rewrite(status, method, body, headers);
        Ok(next_target)
    }

    async fn execute_hop(
        &self,
        target: &TargetUrl,
        method: &Method,
        headers: &[(String, String)],
        body: Option<&[u8]>,
        max_body_bytes: usize,
    ) -> Result<(u16, Vec<(String, String)>, Vec<u8>, Option<TlsCertSummary>), NetError> {
        let checked_addrs =
            resolve_and_filter_host(&target.host, target.port, self.config.ip_policy).await?;
        let tcp = connect_checked_tcp(&checked_addrs, self.config.connect_timeout).await?;

        if target.is_tls {
            let server_name =
                ServerName::try_from(target.host.clone()).map_err(|err| NetError::InvalidUrl {
                    url: target.url.to_string(),
                    reason: format!("invalid TLS server name: {err}"),
                })?;
            let connector = TlsConnector::from(Arc::clone(&self.tls_config));
            let tls_stream = tokio::time::timeout(
                self.config.connect_timeout,
                connector.connect(server_name, tcp),
            )
            .await
            .map_err(|_| NetError::Http("TLS handshake timed out".to_owned()))?
            .map_err(|err| {
                let message = format!("TLS handshake failed: {err}");
                if is_hsts_host(self.hsts_store.as_ref(), &target.host) {
                    NetError::HstsTlsError {
                        host: target.host.clone(),
                        message,
                    }
                } else {
                    NetError::Http(message)
                }
            })?;

            let tls_summary = extract_tls_summary(tls_stream.get_ref().1);
            let (status, resp_headers, resp_body) = if tls_stream.get_ref().1.alpn_protocol()
                == Some(b"h2")
            {
                let req =
                    build_request(target, method, headers, body, &self.config.user_agent, true)?;
                send_http2(tls_stream, req, max_body_bytes).await?
            } else {
                let req = build_request(
                    target,
                    method,
                    headers,
                    body,
                    &self.config.user_agent,
                    false,
                )?;
                send_http1(tls_stream, req, max_body_bytes).await?
            };
            return Ok((status, resp_headers, resp_body, tls_summary));
        }

        let req = build_request(
            target,
            method,
            headers,
            body,
            &self.config.user_agent,
            false,
        )?;
        let (status, resp_headers, resp_body) = send_http1(tcp, req, max_body_bytes).await?;
        Ok((status, resp_headers, resp_body, None))
    }

    fn headers_with_jar_cookies(
        &self,
        target: &TargetUrl,
        cookie_context: Option<&(String, String)>,
        base_headers: &[(String, String)],
        is_top_level_safe_navigation: bool,
    ) -> Vec<(String, String)> {
        let mut hop_headers = base_headers.to_vec();
        let (Some(jar), Some((profile_id, top_site))) = (self.cookie_jar.as_ref(), cookie_context)
        else {
            return hop_headers;
        };
        let guard = jar.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(cookie_val) = guard.cookie_header_for_request(
            profile_id,
            top_site,
            &target.origin,
            target.url.path(),
            target.is_tls,
            is_top_level_safe_navigation,
        ) else {
            return hop_headers;
        };
        if let Some((_, existing)) = hop_headers
            .iter_mut()
            .find(|(name, _)| name.eq_ignore_ascii_case("cookie"))
        {
            existing.push_str("; ");
            existing.push_str(&cookie_val);
        } else {
            hop_headers.push(("cookie".to_owned(), cookie_val));
        }
        hop_headers
    }

    fn store_response_cookies(
        &self,
        target: &TargetUrl,
        cookie_context: Option<&(String, String)>,
        resp_headers: &[(String, String)],
    ) {
        let (Some(jar), Some((profile_id, top_site))) = (self.cookie_jar.as_ref(), cookie_context)
        else {
            return;
        };
        if !resp_headers
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case("set-cookie"))
        {
            return;
        }
        let mut guard = jar.lock().unwrap_or_else(PoisonError::into_inner);
        for (name, value) in resp_headers {
            if !name.eq_ignore_ascii_case("set-cookie") {
                continue;
            }
            if let Some(cookie) = Cookie::parse_set_cookie(value) {
                let _ = guard.set_cookie(profile_id, top_site, &target.origin, cookie);
            }
        }
    }
}

struct TargetUrl {
    url: Url,
    h2_uri: String,
    is_tls: bool,
    host: String,
    host_header: String,
    port: u16,
    path_and_query: String,
    origin: String,
}

fn parse_target_url(raw_url: &str) -> Result<TargetUrl, NetError> {
    let url = Url::parse(raw_url).map_err(|err| NetError::InvalidUrl {
        url: raw_url.to_owned(),
        reason: err.to_string(),
    })?;
    let is_tls = match url.scheme() {
        "http" => false,
        "https" => true,
        other => {
            return Err(NetError::InvalidUrl {
                url: raw_url.to_owned(),
                reason: format!("unsupported scheme `{other}`"),
            });
        }
    };
    let port = url
        .port_or_known_default()
        .ok_or_else(|| NetError::InvalidUrl {
            url: raw_url.to_owned(),
            reason: "missing port".to_owned(),
        })?;
    let (host, origin_host) = match url.host() {
        Some(Host::Domain(domain)) => {
            let lower = domain.to_ascii_lowercase();
            (lower.clone(), lower)
        }
        Some(Host::Ipv4(v4)) => {
            let s = v4.to_string();
            (s.clone(), s)
        }
        Some(Host::Ipv6(v6)) => (v6.to_string(), format!("[{v6}]")),
        None => {
            return Err(NetError::InvalidUrl {
                url: raw_url.to_owned(),
                reason: "missing host".to_owned(),
            });
        }
    };
    let default_port = if is_tls { 443 } else { 80 };
    let host_header = if port == default_port {
        origin_host.clone()
    } else {
        format!("{origin_host}:{port}")
    };
    let origin = format!("{}://{origin_host}:{port}", url.scheme());

    let mut path_and_query = url.path().to_owned();
    if path_and_query.is_empty() {
        path_and_query.push('/');
    }
    if let Some(query) = url.query() {
        path_and_query.push('?');
        path_and_query.push_str(query);
    }

    let mut h2_url = url.clone();
    h2_url.set_fragment(None);
    let h2_uri: String = h2_url.into();

    Ok(TargetUrl {
        url,
        h2_uri,
        is_tls,
        host,
        host_header,
        port,
        path_and_query,
        origin,
    })
}

async fn connect_checked_tcp(
    addrs: &[SocketAddr],
    timeout: Duration,
) -> Result<TcpStream, NetError> {
    let mut last_err = None;
    for &addr in addrs {
        match tokio::time::timeout(timeout, TcpStream::connect(addr)).await {
            Ok(Ok(stream)) => return Ok(stream),
            Ok(Err(err)) => last_err = Some(err.to_string()),
            Err(_) => last_err = Some("TCP connect timed out".to_owned()),
        }
    }
    Err(NetError::Http(last_err.unwrap_or_else(|| {
        "no reachable checked addresses".to_owned()
    })))
}

fn build_request(
    target: &TargetUrl,
    method: &Method,
    headers: &[(String, String)],
    body: Option<&[u8]>,
    default_user_agent: &str,
    is_http2: bool,
) -> Result<Request<Full<Bytes>>, NetError> {
    let uri = if is_http2 {
        target.h2_uri.as_str()
    } else {
        target.path_and_query.as_str()
    };
    let mut builder = Request::builder().method(method.clone()).uri(uri);
    if !is_http2 {
        builder = builder
            .header(header::HOST, &target.host_header)
            .header(header::CONNECTION, "close");
    }

    let mut has_user_agent = false;
    for (name, value) in headers {
        let lower = name.to_ascii_lowercase();
        if lower == "host" || lower == "connection" {
            continue;
        }
        if lower == "user-agent" {
            has_user_agent = true;
        }
        let header_name = HeaderName::from_bytes(name.as_bytes())
            .map_err(|err| NetError::Http(format!("invalid header name `{name}`: {err}")))?;
        let header_value = HeaderValue::from_str(value)
            .map_err(|err| NetError::Http(format!("invalid header value for `{name}`: {err}")))?;
        builder = builder.header(header_name, header_value);
    }
    if !has_user_agent {
        builder = builder.header(header::USER_AGENT, default_user_agent);
    }

    let payload = body.map(Bytes::copy_from_slice).unwrap_or_default();
    builder
        .body(Full::new(payload))
        .map_err(|err| NetError::Http(format!("failed to build request: {err}")))
}

async fn send_http1<S>(
    stream: S,
    request: Request<Full<Bytes>>,
    max_body_bytes: usize,
) -> Result<(u16, Vec<(String, String)>, Vec<u8>), NetError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (mut sender, conn) = http1::handshake(TokioIo::new(stream))
        .await
        .map_err(|err| NetError::Http(format!("HTTP/1.1 handshake failed: {err}")))?;
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let response = sender
        .send_request(request)
        .await
        .map_err(|err| NetError::Http(format!("HTTP/1.1 request failed: {err}")))?;
    let status = response.status().as_u16();
    let headers = collect_response_headers(response.headers());
    let body = read_bounded_body(response.into_body(), max_body_bytes).await?;
    Ok((status, headers, body))
}

async fn send_http2<S>(
    stream: S,
    request: Request<Full<Bytes>>,
    max_body_bytes: usize,
) -> Result<(u16, Vec<(String, String)>, Vec<u8>), NetError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (mut sender, conn) = http2::handshake(TokioExecutor::new(), TokioIo::new(stream))
        .await
        .map_err(|err| NetError::Http(format!("HTTP/2 handshake failed: {err}")))?;
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let response = sender
        .send_request(request)
        .await
        .map_err(|err| NetError::Http(format!("HTTP/2 request failed: {err}")))?;
    let status = response.status().as_u16();
    let headers = collect_response_headers(response.headers());
    let body = read_bounded_body(response.into_body(), max_body_bytes).await?;
    Ok((status, headers, body))
}

fn collect_response_headers(map: &HeaderMap) -> Vec<(String, String)> {
    map.iter()
        .filter_map(|(name, value)| {
            value
                .to_str()
                .ok()
                .map(|val| (name.as_str().to_owned(), val.to_owned()))
        })
        .collect()
}

async fn read_bounded_body(
    mut body: hyper::body::Incoming,
    max_bytes: usize,
) -> Result<Vec<u8>, NetError> {
    let mut out = BytesMut::new();
    while let Some(frame_res) = body.frame().await {
        let frame = frame_res.map_err(|err| NetError::Http(err.to_string()))?;
        if let Ok(chunk) = frame.into_data() {
            if out.len().saturating_add(chunk.len()) > max_bytes {
                return Err(NetError::ResponseTooLarge { limit: max_bytes });
            }
            out.extend_from_slice(&chunk);
        }
    }
    Ok(out.to_vec())
}

const fn is_redirect_status(status: u16) -> bool {
    matches!(status, 301 | 302 | 303 | 307 | 308)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn h2_request_uri_strips_fragment() -> Result<(), NetError> {
        let target = parse_target_url("https://example.test/docs/page?q=1#section-2")?;
        let req = build_request(&target, &Method::GET, &[], None, DEFAULT_USER_AGENT, true)?;
        assert_eq!(req.uri().to_string(), "https://example.test/docs/page?q=1");
        assert!(!req.uri().to_string().contains('#'));

        let h1_req = build_request(&target, &Method::GET, &[], None, DEFAULT_USER_AGENT, false)?;
        assert_eq!(h1_req.uri().to_string(), "/docs/page?q=1");
        Ok(())
    }
}
