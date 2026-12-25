//! Open-web HTTP/1.1 and HTTP/2 client with TLS (`rustls`), pinned single-resolution
//! SSRF dialing, cross-origin redirect sanitization, and bounded response reading.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axp_browser_proto::{ShieldMode, TlsCertSummary};
use bytes::Bytes;
use http::{Method, Request};
use rustls::RootCertStore;

use crate::broker::sanitize_redirect_headers;
use crate::client_cache::{
    cache_key_for_request, finalize_cache_response, pre_check_cache, unix_now_secs,
};
use crate::client_http::{RequestOptions, TargetUrl, build_request, parse_target_url, send_http1};
use crate::client_pool::H2Pool;
use crate::client_privacy::{
    apply_cors_set_cookie_policy, apply_post_response_privacy, apply_pre_resolve_privacy,
    apply_redirect_method_rewrite, find_header_value, is_hsts_host,
};
use crate::client_proxy::{
    ProxyConfig, connect_checked_tcp, dial_proxy_stream, parse_proxy_url, with_proxy_auth,
};
use crate::client_tls::{
    TlsRequestCtx, build_tls_configs, default_root_store, default_tls_configs,
    execute_direct_tls_hop, execute_proxy_tls_hop,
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
    pub(crate) config: NetworkClientConfig,
    pub(crate) proxy: Option<ProxyConfig>,
    root_store: Arc<RootCertStore>,
    pub(crate) tls_config: Arc<rustls::ClientConfig>,
    pub(crate) http1_only_tls_config: Arc<rustls::ClientConfig>,
    pub(crate) cookie_jar: Option<Arc<Mutex<CookieJar>>>,
    pub(crate) shield_mode: ShieldMode,
    pub(crate) filter_engine: Option<Arc<FilterEngine>>,
    pub(crate) hsts_store: Option<Arc<Mutex<HstsStore>>>,
    http_cache: Option<Arc<Mutex<HttpCache>>>,
    http3_enabled: bool,
    alt_svc: Arc<Mutex<AltSvcStore>>,
    h3_client: Option<Arc<H3Client>>,
    pub(crate) h2_pool: Arc<H2Pool>,
    singleflight: Arc<SingleFlight<NetworkResponse>>,
    #[cfg(feature = "site-replay")]
    replay_store: Option<Arc<crate::har_replay::HarReplayStore>>,
}

impl NetworkClient {
    /// Construct a client trusting Mozilla root certificates from `webpki-roots`.
    pub fn new(config: NetworkClientConfig) -> Result<Self, NetError> {
        let proxy = match config.proxy_url.as_deref() {
            Some(proxy_url) => Some(parse_proxy_url(proxy_url)?),
            None => None,
        };
        let root_store = default_root_store();
        let (tls_config, http1_only_tls_config) = default_tls_configs()?;
        Ok(Self::from_parts(
            config,
            proxy,
            root_store,
            tls_config,
            http1_only_tls_config,
        ))
    }

    /// Construct a client with a custom TLS root store while keeping strict verification enabled.
    pub fn with_custom_roots(
        config: NetworkClientConfig,
        root_store: RootCertStore,
    ) -> Result<Self, NetError> {
        let proxy = match config.proxy_url.as_deref() {
            Some(proxy_url) => Some(parse_proxy_url(proxy_url)?),
            None => None,
        };
        let root_store = Arc::new(root_store);
        let (tls_config, http1_only_tls_config) = build_tls_configs(&root_store)?;
        Ok(Self::from_parts(
            config,
            proxy,
            root_store,
            tls_config,
            http1_only_tls_config,
        ))
    }

    fn from_parts(
        config: NetworkClientConfig,
        proxy: Option<ProxyConfig>,
        root_store: Arc<RootCertStore>,
        tls_config: Arc<rustls::ClientConfig>,
        http1_only_tls_config: Arc<rustls::ClientConfig>,
    ) -> Self {
        Self {
            config,
            proxy,
            root_store,
            tls_config,
            http1_only_tls_config,
            cookie_jar: None,
            shield_mode: ShieldMode::Standard,
            filter_engine: None,
            hsts_store: None,
            http_cache: None,
            http3_enabled: false,
            alt_svc: Arc::new(Mutex::new(AltSvcStore::new())),
            h3_client: None,
            h2_pool: Arc::new(H2Pool::new()),
            singleflight: Arc::new(SingleFlight::new()),
            #[cfg(feature = "site-replay")]
            replay_store: None,
        }
    }

    /// Attach an offline [`crate::HarReplayStore`] that bypasses all network dials.
    #[cfg(feature = "site-replay")]
    #[must_use]
    pub fn with_har_replay(mut self, store: Arc<crate::har_replay::HarReplayStore>) -> Self {
        self.replay_store = Some(store);
        self
    }

    /// Override the default `User-Agent` header sent by this client.
    #[cfg(feature = "site-replay")]
    #[must_use]
    pub fn with_user_agent(mut self, user_agent: impl Into<String>) -> Self {
        self.config.user_agent = user_agent.into();
        self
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

    fn is_replay_active(&self) -> bool {
        #[cfg(feature = "site-replay")]
        {
            self.replay_store.is_some()
        }
        #[cfg(not(feature = "site-replay"))]
        {
            false
        }
    }

    fn resolve_initial_url(&self, url: &str, top_site: Option<&str>) -> Result<String, NetError> {
        if self.is_replay_active() {
            return Ok(url.to_owned());
        }
        apply_pre_resolve_privacy(
            url,
            top_site,
            self.shield_mode,
            self.filter_engine.as_deref(),
            self.hsts_store.as_ref(),
        )
    }

    async fn send_with_redirects(
        &self,
        request: NetworkRequest,
        max_body_bytes: usize,
    ) -> Result<NetworkResponse, NetError> {
        let cookie_context = request.cookie_context;
        let top_site = cookie_context.as_ref().map(|(_, s)| s.as_str());
        let replay_active = self.is_replay_active();
        let initial_url = self.resolve_initial_url(&request.url, top_site)?;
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
            if !replay_active && should_decode_body(&method, status) {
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
    pub(crate) fn prepare_next_hop(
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
        #[cfg(feature = "site-replay")]
        let replay_active = self.replay_store.is_some();
        #[cfg(not(feature = "site-replay"))]
        let replay_active = false;
        let checked_next_url = if replay_active {
            joined_url.to_string()
        } else {
            apply_pre_resolve_privacy(
                joined_url.as_str(),
                top_site,
                self.shield_mode,
                self.filter_engine.as_deref(),
                self.hsts_store.as_ref(),
            )?
        };
        let next_target = parse_target_url(&checked_next_url)?;
        sanitize_redirect_headers(&current.origin, &next_target.origin, headers);
        apply_redirect_method_rewrite(status, method, body, headers);
        Ok(next_target)
    }

    pub(crate) fn request_options(
        &self,
        is_http2: bool,
        use_absolute_uri: bool,
    ) -> RequestOptions<'_> {
        RequestOptions {
            default_user_agent: &self.config.user_agent,
            is_http2,
            browser_headers: self.config.browser_headers,
            use_absolute_uri,
        }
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
        #[cfg(feature = "site-replay")]
        if let Some(store) = self.replay_store.as_ref() {
            let resp = store.lookup(method.as_str(), target.url.as_str())?;
            return Ok((resp.status, resp.headers, resp.body, None));
        }
        if let Some(proxy) = self.proxy.as_ref() {
            return self
                .execute_proxy_hop(proxy, target, method, headers, body, max_body_bytes)
                .await;
        }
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
        let (parts, _) = build_request(
            target,
            method,
            headers,
            None,
            self.request_options(true, false),
        )?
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

    fn tls_request_ctx<'a>(
        &'a self,
        target: &'a TargetUrl,
        method: &'a Method,
        headers: &'a [(String, String)],
        body: Option<&'a [u8]>,
        max_body_bytes: usize,
    ) -> TlsRequestCtx<'a> {
        TlsRequestCtx {
            target,
            method,
            headers,
            body,
            default_user_agent: &self.config.user_agent,
            browser_headers: self.config.browser_headers,
            connect_timeout: self.config.connect_timeout,
            max_body_bytes,
            is_hsts: is_hsts_host(self.hsts_store.as_ref(), &target.host),
        }
    }

    async fn execute_proxy_hop(
        &self,
        proxy: &ProxyConfig,
        target: &TargetUrl,
        method: &Method,
        headers: &[(String, String)],
        body: Option<&[u8]>,
        max_body_bytes: usize,
    ) -> Result<(u16, Vec<(String, String)>, Vec<u8>, Option<TlsCertSummary>), NetError> {
        let host = target
            .host
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .unwrap_or(&target.host);
        if let Ok(ip) = host.parse::<std::net::IpAddr>() {
            let _ = crate::ssrf::check_ip_allowed(ip, self.config.ip_policy)?;
        }
        let tcp =
            dial_proxy_stream(proxy, self.config.ip_policy, self.config.connect_timeout).await?;
        if target.is_tls {
            let ctx = self.tls_request_ctx(target, method, headers, body, max_body_bytes);
            return execute_proxy_tls_hop(
                tcp,
                proxy,
                self.config.ip_policy,
                &self.tls_config,
                &self.http1_only_tls_config,
                &ctx,
            )
            .await;
        }
        let proxy_headers = with_proxy_auth(headers, proxy.auth_header.as_deref());
        let req = build_request(
            target,
            method,
            &proxy_headers,
            body,
            self.request_options(false, true),
        )?;
        let (status, resp_headers, resp_body) = send_http1(tcp, req, max_body_bytes).await?;
        Ok((status, resp_headers, resp_body, None))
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
        if target.is_tls {
            let ctx = self.tls_request_ctx(target, method, headers, body, max_body_bytes);
            return execute_direct_tls_hop(
                checked_addrs,
                &self.tls_config,
                &self.http1_only_tls_config,
                &ctx,
                &self.h2_pool,
            )
            .await;
        }
        let tcp = connect_checked_tcp(checked_addrs, self.config.connect_timeout).await?;
        let req = build_request(
            target,
            method,
            headers,
            body,
            self.request_options(false, false),
        )?;
        let (status, resp_headers, resp_body) = send_http1(tcp, req, max_body_bytes).await?;
        Ok((status, resp_headers, resp_body, None))
    }

    pub(crate) fn headers_with_jar_cookies(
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

    pub(crate) fn store_response_cookies(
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

pub(crate) fn redirect_location(status: u16, resp_headers: &[(String, String)]) -> Option<String> {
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
