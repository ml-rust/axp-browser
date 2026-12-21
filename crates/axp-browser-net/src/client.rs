//! Open-web HTTP/1.1 and HTTP/2 client with TLS (`rustls`), pinned single-resolution
//! SSRF dialing, cross-origin redirect sanitization, and bounded response reading.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axp_browser_proto::{ShieldMode, TlsCertSummary};
use bytes::{Bytes, BytesMut};
use http::{HeaderMap, Method, Request};
use http_body_util::{BodyExt, Full};
use hyper::client::conn::{http1, http2};
use hyper_util::rt::{TokioExecutor, TokioIo};
use rustls::RootCertStore;
use rustls_pki_types::ServerName;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

use crate::broker::sanitize_redirect_headers;
use crate::client_cache::{
    cache_key_for_request, finalize_cache_response, pre_check_cache, unix_now_secs,
};
use crate::client_http::{TargetUrl, build_request, parse_target_url};
use crate::client_privacy::{
    apply_cors_set_cookie_policy, apply_post_response_privacy, apply_pre_resolve_privacy,
    apply_redirect_method_rewrite, find_header_value, is_hsts_host,
};
use crate::content_encoding::decode_response_headers_and_body;
use crate::cookies::{ClearSiteDataDirective, Cookie, CookieJar};
use crate::error::NetError;
use crate::filter::FilterEngine;
use crate::hsts::HstsStore;
use crate::http_cache::HttpCache;
use crate::http3::{
    AltSvcStore, DEFAULT_H3_FALLBACK_DELAY, H3Client, lookup_alt_svc_port, race_h3_and_tcp,
    update_alt_svc_from_response,
};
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
    root_store: Arc<RootCertStore>,
    tls_config: Arc<rustls::ClientConfig>,
    cookie_jar: Option<Arc<Mutex<CookieJar>>>,
    shield_mode: ShieldMode,
    filter_engine: Option<Arc<FilterEngine>>,
    hsts_store: Option<Arc<Mutex<HstsStore>>>,
    http_cache: Option<Arc<Mutex<HttpCache>>>,
    http3_enabled: bool,
    alt_svc: Arc<Mutex<AltSvcStore>>,
    h3_client: Option<Arc<H3Client>>,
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
        let root_store = Arc::new(root_store);
        // `ring` is retained to avoid a CMake build dependency until `aws-lc-rs` is enabled.
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let mut tls_config = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|err| NetError::Http(format!("TLS protocol setup failed: {err}")))?
            .with_root_certificates(Arc::clone(&root_store))
            .with_no_client_auth();
        tls_config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
        Ok(Self {
            config,
            root_store,
            tls_config: Arc::new(tls_config),
            cookie_jar: None,
            shield_mode: ShieldMode::Standard,
            filter_engine: None,
            hsts_store: None,
            http_cache: None,
            http3_enabled: false,
            alt_svc: Arc::new(Mutex::new(AltSvcStore::new())),
            h3_client: None,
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

    /// Attach a double-keyed [`HttpCache`] for RFC 9111 caching and conditional revalidation.
    #[must_use]
    pub fn with_http_cache(mut self, cache: Arc<Mutex<HttpCache>>) -> Self {
        self.http_cache = Some(cache);
        self
    }

    /// Enable or disable HTTP/3 (`QUIC`) racing using the client's [`AltSvcStore`].
    #[must_use]
    pub fn with_http3(mut self, enabled: bool) -> Self {
        self.http3_enabled = enabled;
        self.h3_client = if enabled {
            H3Client::new(Arc::clone(&self.root_store))
                .ok()
                .map(Arc::new)
        } else {
            None
        };
        self
    }

    /// Return the shared [`AltSvcStore`] tracking advertised HTTP/3 ports.
    #[must_use]
    pub const fn alt_svc_store(&self) -> &Arc<Mutex<AltSvcStore>> {
        &self.alt_svc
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
            let cache_key =
                cache_key_for_request(&method, cookie_context.as_ref(), target.url.as_str());
            let mut hop_headers = self.headers_with_jar_cookies(
                &target,
                cookie_context.as_ref(),
                &headers,
                is_top_level_safe_navigation,
            );
            if let Some(cached) = pre_check_cache(
                self.http_cache.as_ref(),
                cache_key.as_ref(),
                &mut hop_headers,
                unix_now_secs(),
            ) {
                return Ok(cached_network_response(
                    target.url.to_string(),
                    cached,
                    redirects_followed,
                ));
            }
            let (mut status, mut resp_headers, mut resp_body, tls_summary) = self
                .execute_hop(
                    &target,
                    &method,
                    &hop_headers,
                    body.as_deref(),
                    max_body_bytes,
                    cookie_context.as_ref().map(|(p, _)| p.as_str()),
                )
                .await?;
            if should_decode_body(&method, status) {
                let _ = decode_response_headers_and_body(
                    &mut resp_headers,
                    &mut resp_body,
                    max_body_bytes,
                )?;
            }

            let clear_site_data = self.finalize_hop_response(
                &target,
                &method,
                &hop_headers,
                cookie_context.as_ref(),
                cors_request_origin.as_deref(),
                cache_key.as_ref(),
                &mut status,
                &mut resp_headers,
                &mut resp_body,
            )?;

            let Some(location) = redirect_location(status, &resp_headers) else {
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
    fn finalize_hop_response(
        &self,
        target: &TargetUrl,
        method: &Method,
        hop_headers: &[(String, String)],
        cookie_context: Option<&(String, String)>,
        cors_request_origin: Option<&str>,
        cache_key: Option<&crate::http_cache::HttpCacheKey>,
        status: &mut u16,
        resp_headers: &mut Vec<(String, String)>,
        resp_body: &mut Vec<u8>,
    ) -> Result<Option<ClearSiteDataDirective>, NetError> {
        let clear_site_data = apply_post_response_privacy(
            target.is_tls,
            &target.host,
            &target.origin,
            resp_headers,
            cookie_context,
            self.cookie_jar.as_ref(),
            self.hsts_store.as_ref(),
        );
        update_alt_svc_from_response(
            &self.alt_svc,
            target.is_tls,
            cookie_context.map(|(p, _)| p.as_str()),
            &target.origin,
            resp_headers,
            clear_site_data.as_ref(),
        );
        let cors_strip_set_cookie = apply_cors_set_cookie_policy(
            cors_request_origin,
            target.url.scheme(),
            &target.host_header,
            method,
            hop_headers,
            cookie_context.is_some(),
            resp_headers,
        );
        if !cors_strip_set_cookie {
            self.store_response_cookies(target, cookie_context, resp_headers);
        }
        finalize_cache_response(
            self.http_cache.as_ref(),
            cookie_context,
            clear_site_data.as_ref().is_some_and(|d| d.cache),
            cache_key,
            &target.origin,
            hop_headers,
            status,
            resp_headers,
            resp_body,
            unix_now_secs(),
        )?;
        Ok(clear_site_data)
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
        profile_id: Option<&str>,
    ) -> Result<(u16, Vec<(String, String)>, Vec<u8>, Option<TlsCertSummary>), NetError> {
        let checked_addrs =
            resolve_and_filter_host(&target.host, target.port, self.config.ip_policy).await?;
        let tcp_hop = || {
            self.execute_tcp_hop(
                &checked_addrs,
                target,
                method,
                headers,
                body,
                max_body_bytes,
            )
        };
        let Some(h3_client) = self
            .h3_client
            .as_ref()
            .filter(|_| self.http3_enabled && target.is_tls)
        else {
            return tcp_hop().await;
        };
        let Some(port) = lookup_alt_svc_port(&self.alt_svc, profile_id, &target.origin) else {
            return tcp_hop().await;
        };
        let (parts, _) =
            build_request(target, method, headers, None, &self.config.user_agent, true)?
                .into_parts();
        let h3_req =
            Request::from_parts(parts, body.map(Bytes::copy_from_slice).unwrap_or_default());
        let h3_fut = async {
            let r = h3_client
                .send(
                    &checked_addrs,
                    port,
                    &target.host,
                    is_hsts_host(self.hsts_store.as_ref(), &target.host),
                    h3_req,
                    self.config.connect_timeout,
                    max_body_bytes,
                )
                .await?;
            Ok((r.status, r.headers, r.body, r.tls_summary))
        };
        race_h3_and_tcp(h3_fut, tcp_hop, DEFAULT_H3_FALLBACK_DELAY).await
    }

    async fn execute_tcp_hop(
        &self,
        checked_addrs: &[SocketAddr],
        target: &TargetUrl,
        method: &Method,
        headers: &[(String, String)],
        body: Option<&[u8]>,
        max_body_bytes: usize,
    ) -> Result<(u16, Vec<(String, String)>, Vec<u8>, Option<TlsCertSummary>), NetError> {
        let tcp = connect_checked_tcp(checked_addrs, self.config.connect_timeout).await?;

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

fn cached_network_response(
    final_url: String,
    cached: crate::http_cache::CachedResponse,
    redirects_followed: usize,
) -> NetworkResponse {
    NetworkResponse {
        final_url,
        status: cached.status,
        headers: cached.headers,
        body: cached.body,
        redirects_followed,
        tls_summary: None,
        clear_site_data: None,
    }
}

fn redirect_location(status: u16, resp_headers: &[(String, String)]) -> Option<String> {
    if is_redirect_status(status) {
        find_header_value(resp_headers, "location").map(ToOwned::to_owned)
    } else {
        None
    }
}

fn should_decode_body(method: &Method, status: u16) -> bool {
    method != Method::HEAD && !(100..200).contains(&status) && !matches!(status, 204 | 206 | 304)
}

const fn is_redirect_status(status: u16) -> bool {
    matches!(status, 301 | 302 | 303 | 307 | 308)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skips_content_decoding_for_head_1xx_204_206_and_304() {
        assert!(should_decode_body(&Method::GET, 200));
        assert!(should_decode_body(&Method::GET, 404));
        assert!(!should_decode_body(&Method::HEAD, 200));
        assert!(!should_decode_body(&Method::GET, 100));
        assert!(!should_decode_body(&Method::GET, 103));
        assert!(!should_decode_body(&Method::GET, 204));
        assert!(!should_decode_body(&Method::GET, 206));
        assert!(!should_decode_body(&Method::GET, 304));
    }
}
