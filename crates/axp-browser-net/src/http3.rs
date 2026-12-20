//! HTTP/3 (QUIC) transport support, `Alt-Svc` cache, and Happy Eyeballs v2 racing.

use std::collections::HashMap;
use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use axp_browser_proto::TlsCertSummary;
use bytes::{Buf, Bytes, BytesMut};
use http::{HeaderMap, Request};
use quinn::crypto::rustls::QuicClientConfig;
use rustls::RootCertStore;
use rustls_pki_types::CertificateDer;

use crate::cookies::ClearSiteDataDirective;
use crate::error::NetError;
use crate::tls_info::parse_x509_der;

/// Delay before starting the fallback TCP/TLS (`H2`/`H1.1`) attempt during an HTTP/3 race.
pub const DEFAULT_H3_FALLBACK_DELAY: Duration = Duration::from_millis(250);

/// Maximum allowed `Alt-Svc` entry lifetime in seconds (7 days).
pub const MAX_ALT_SVC_MAX_AGE_SECS: u64 = 7 * 24 * 3600;

const DEFAULT_ALT_SVC_MAX_AGE_SECS: u64 = 86_400;
const MAX_ALT_SVC_ENTRIES: usize = 1_024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct AltSvcEntry {
    port: u16,
    expires_at: Instant,
}

/// Profile- and origin-scoped cache of advertised HTTP/3 `Alt-Svc` ports.
///
/// Cross-host alternative authorities are rejected to preserve same-origin pinning.
#[derive(Debug, Clone, Default)]
pub struct AltSvcStore {
    entries: HashMap<(String, String), AltSvcEntry>,
}

impl AltSvcStore {
    /// Construct an empty `Alt-Svc` store.
    #[must_use]
    pub fn new() -> Self {
        Self {
            entries: HashMap::new(),
        }
    }

    /// Record an `Alt-Svc` response header for `(profile_id, origin)`.
    ///
    /// `Alt-Svc: clear` removes the cached entry. Only same-host `h3=":<port>"`
    /// entries are accepted, with `ma` defaulting to 86,400 seconds and clamped to
    /// [`MAX_ALT_SVC_MAX_AGE_SECS`].
    pub fn record_header(
        &mut self,
        profile_id: &str,
        origin: &str,
        header_value: &str,
        now: Instant,
    ) {
        let trimmed = header_value.trim();
        if trimmed.is_empty() {
            return;
        }
        let key = (profile_id.to_owned(), origin.to_owned());
        if trimmed.eq_ignore_ascii_case("clear") {
            self.entries.remove(&key);
            return;
        }

        for candidate in trimmed.split(',') {
            if let Some((port, max_age_secs)) = parse_h3_alt_svc_candidate(candidate) {
                if max_age_secs == 0 {
                    self.entries.remove(&key);
                    return;
                }
                let clamped = max_age_secs.min(MAX_ALT_SVC_MAX_AGE_SECS);
                let expires_at = now.checked_add(Duration::from_secs(clamped)).unwrap_or(now);
                self.entries.retain(|_, entry| now < entry.expires_at);
                if !self.entries.contains_key(&key)
                    && self.entries.len() >= MAX_ALT_SVC_ENTRIES
                    && let Some(evict_key) = self
                        .entries
                        .iter()
                        .min_by_key(|(_, entry)| entry.expires_at)
                        .map(|(k, _)| k.clone())
                {
                    self.entries.remove(&evict_key);
                }
                self.entries.insert(key, AltSvcEntry { port, expires_at });
                return;
            }
        }
    }

    /// Return the advertised HTTP/3 UDP port for `(profile_id, origin)` if unexpired.
    ///
    /// Expired entries are removed lazily on lookup.
    pub fn lookup_h3_port(&mut self, profile_id: &str, origin: &str, now: Instant) -> Option<u16> {
        let key = (profile_id.to_owned(), origin.to_owned());
        let entry = self.entries.get(&key).copied()?;
        if now >= entry.expires_at {
            self.entries.remove(&key);
            return None;
        }
        Some(entry.port)
    }

    /// Remove any cached `Alt-Svc` entry for `(profile_id, origin)`.
    pub fn clear_origin(&mut self, profile_id: &str, origin: &str) {
        self.entries
            .remove(&(profile_id.to_owned(), origin.to_owned()));
    }
}

pub(crate) fn update_alt_svc_from_response(
    store: &Arc<Mutex<AltSvcStore>>,
    is_tls: bool,
    profile_id: Option<&str>,
    origin: &str,
    resp_headers: &[(String, String)],
    clear_site_data: Option<&ClearSiteDataDirective>,
) {
    if !is_tls {
        return;
    }
    let profile = profile_id.unwrap_or("");
    let mut guard = store.lock().unwrap_or_else(PoisonError::into_inner);
    if clear_site_data.is_some_and(|d| d.cache || d.cookies) {
        guard.clear_origin(profile, origin);
        return;
    }
    let now = Instant::now();
    for (name, value) in resp_headers {
        if name.eq_ignore_ascii_case("alt-svc") {
            guard.record_header(profile, origin, value, now);
        }
    }
}

pub(crate) fn lookup_alt_svc_port(
    store: &Arc<Mutex<AltSvcStore>>,
    profile_id: Option<&str>,
    origin: &str,
) -> Option<u16> {
    store
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .lookup_h3_port(profile_id.unwrap_or(""), origin, Instant::now())
}

fn parse_h3_alt_svc_candidate(raw: &str) -> Option<(u16, u64)> {
    let mut parts = raw.split(';');
    let proto_and_auth = parts.next()?.trim();
    let (proto, authority_raw) = proto_and_auth.split_once('=')?;
    if !proto.trim().eq_ignore_ascii_case("h3") {
        return None;
    }

    let authority = unquote(authority_raw.trim());
    // Reject cross-host alt-authority to preserve same-origin pinning.
    let port_str = authority.strip_prefix(':')?;
    let port = port_str.parse::<u16>().ok()?;
    if port == 0 {
        return None;
    }

    let mut max_age = DEFAULT_ALT_SVC_MAX_AGE_SECS;
    for param in parts {
        let param = param.trim();
        if let Some((k, v)) = param.split_once('=')
            && k.trim().eq_ignore_ascii_case("ma")
            && let Ok(parsed) = unquote(v.trim()).parse::<u64>()
        {
            max_age = parsed;
        }
    }
    Some((port, max_age))
}

fn unquote(value: &str) -> &str {
    value
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(value)
}

/// Decoded HTTP/3 response status, headers, body, and optional TLS leaf summary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct H3Response {
    /// Numeric HTTP status code.
    pub status: u16,
    /// Response headers as name-value pairs.
    pub headers: Vec<(String, String)>,
    /// Raw response body bytes.
    pub body: Vec<u8>,
    /// Extracted leaf TLS certificate metadata, if present on the QUIC peer identity.
    pub tls_summary: Option<TlsCertSummary>,
}

/// HTTP/3 (`quinn` + `h3`) client with 0-RTT disabled and SSRF-pinned UDP dialing.
#[derive(Debug, Clone)]
pub struct H3Client {
    client_config: quinn::ClientConfig,
    early_data_enabled: bool,
}

impl H3Client {
    /// Construct an HTTP/3 client trusting `root_store` with 0-RTT explicitly disabled.
    pub fn new(root_store: Arc<RootCertStore>) -> Result<Self, NetError> {
        // `ring` is retained to avoid a CMake build dependency until `aws-lc-rs` is enabled.
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let mut tls_config = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|err| NetError::Http(format!("HTTP/3 TLS setup failed: {err}")))?
            .with_root_certificates(root_store)
            .with_no_client_auth();
        tls_config.alpn_protocols = vec![b"h3".to_vec()];
        // Disable 0-RTT early data globally to prevent replay attacks.
        tls_config.enable_early_data = false;

        let quic_tls = QuicClientConfig::try_from(tls_config)
            .map_err(|err| NetError::Http(format!("QUIC TLS config failed: {err}")))?;
        let client_config = quinn::ClientConfig::new(Arc::new(quic_tls));
        Ok(Self {
            client_config,
            early_data_enabled: false,
        })
    }

    /// Return whether TLS 0-RTT early data is enabled (always `false`).
    #[must_use]
    pub const fn early_data_enabled(&self) -> bool {
        self.early_data_enabled
    }

    /// Send an HTTP/3 request to one of the SSRF-pinned `addrs` on UDP `h3_port`.
    ///
    /// Never re-resolves DNS; only dials `SocketAddr::new(addr.ip(), h3_port)`.
    #[allow(clippy::too_many_arguments)]
    pub async fn send(
        &self,
        addrs: &[SocketAddr],
        h3_port: u16,
        host: &str,
        is_hsts: bool,
        req: Request<Bytes>,
        connect_timeout: Duration,
        max_body_bytes: usize,
    ) -> Result<H3Response, NetError> {
        let (endpoint, conn) = self
            .connect_pinned(addrs, h3_port, host, is_hsts, connect_timeout)
            .await?;
        send_on_h3_connection(endpoint, conn, req, connect_timeout, max_body_bytes).await
    }

    async fn connect_pinned(
        &self,
        addrs: &[SocketAddr],
        h3_port: u16,
        host: &str,
        is_hsts: bool,
        connect_timeout: Duration,
    ) -> Result<(quinn::Endpoint, quinn::Connection), NetError> {
        let mut last_err = None;
        for &addr in addrs {
            let dial_addr = SocketAddr::new(addr.ip(), h3_port);
            let bind_addr = ephemeral_bind_addr(dial_addr.ip());
            let mut endpoint = match quinn::Endpoint::client(bind_addr) {
                Ok(ep) => ep,
                Err(err) => {
                    last_err = Some(format!("UDP bind failed: {err}"));
                    continue;
                }
            };
            endpoint.set_default_client_config(self.client_config.clone());

            let connecting = match endpoint.connect(dial_addr, host) {
                Ok(c) => c,
                Err(err) => {
                    last_err = Some(format!("QUIC connect setup failed: {err}"));
                    continue;
                }
            };

            match tokio::time::timeout(connect_timeout, connecting).await {
                Ok(Ok(conn)) => return Ok((endpoint, conn)),
                Ok(Err(err)) => {
                    let message = format!("QUIC handshake failed: {err}");
                    if is_hsts && is_quic_tls_error(&err) {
                        return Err(NetError::HstsTlsError {
                            host: host.to_owned(),
                            message,
                        });
                    }
                    last_err = Some(message);
                }
                Err(_) => last_err = Some("QUIC handshake timed out".to_owned()),
            }
        }
        Err(NetError::Http(last_err.unwrap_or_else(|| {
            "no reachable checked addresses for HTTP/3".to_owned()
        })))
    }
}

fn is_quic_tls_error(err: &quinn::ConnectionError) -> bool {
    matches!(
        err,
        quinn::ConnectionError::TransportError(t_err)
            if (0x0100..=0x01ff).contains(&u64::from(t_err.code))
    )
}

struct H3ConnectionGuard {
    endpoint: quinn::Endpoint,
    abort_handle: Option<tokio::task::AbortHandle>,
}

impl Drop for H3ConnectionGuard {
    fn drop(&mut self) {
        if let Some(handle) = self.abort_handle.take() {
            handle.abort();
        }
        self.endpoint.close(0u32.into(), b"done");
    }
}

const fn ephemeral_bind_addr(ip: IpAddr) -> SocketAddr {
    match ip {
        IpAddr::V4(_) => SocketAddr::new(IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED), 0),
        IpAddr::V6(_) => SocketAddr::new(IpAddr::V6(std::net::Ipv6Addr::UNSPECIFIED), 0),
    }
}

async fn send_on_h3_connection(
    endpoint: quinn::Endpoint,
    conn: quinn::Connection,
    req: Request<Bytes>,
    connect_timeout: Duration,
    max_body_bytes: usize,
) -> Result<H3Response, NetError> {
    let mut guard = H3ConnectionGuard {
        endpoint,
        abort_handle: None,
    };
    let tls_summary = extract_quic_tls_summary(&conn);
    let quinn_conn = h3_quinn::Connection::new(conn);
    let (mut driver, mut send_request) =
        tokio::time::timeout(connect_timeout, h3::client::new(quinn_conn))
            .await
            .map_err(|_| NetError::Http("HTTP/3 handshake timed out".to_owned()))?
            .map_err(|err| NetError::Http(format!("HTTP/3 handshake failed: {err}")))?;

    let drive_task = tokio::spawn(async move {
        let _ = std::future::poll_fn(|cx| driver.poll_close(cx)).await;
    });
    guard.abort_handle = Some(drive_task.abort_handle());

    let (status, headers, body) =
        exchange_h3_request(&mut send_request, req, max_body_bytes).await?;
    Ok(H3Response {
        status,
        headers,
        body,
        tls_summary,
    })
}

async fn exchange_h3_request(
    send_request: &mut h3::client::SendRequest<h3_quinn::OpenStreams, Bytes>,
    req: Request<Bytes>,
    max_body_bytes: usize,
) -> Result<(u16, Vec<(String, String)>, Vec<u8>), NetError> {
    let (parts, body_bytes) = req.into_parts();
    let head = Request::from_parts(parts, ());
    let mut stream = send_request
        .send_request(head)
        .await
        .map_err(|err| NetError::Http(format!("HTTP/3 request failed: {err}")))?;
    if !body_bytes.is_empty() {
        stream
            .send_data(body_bytes)
            .await
            .map_err(|err| NetError::Http(format!("HTTP/3 body send failed: {err}")))?;
    }
    stream
        .finish()
        .await
        .map_err(|err| NetError::Http(format!("HTTP/3 stream finish failed: {err}")))?;

    let response = stream
        .recv_response()
        .await
        .map_err(|err| NetError::Http(format!("HTTP/3 response failed: {err}")))?;
    let status = response.status().as_u16();
    let headers = collect_h3_headers(response.headers());
    let mut out = BytesMut::new();
    while let Some(mut chunk) = stream
        .recv_data()
        .await
        .map_err(|err| NetError::Http(format!("HTTP/3 body read failed: {err}")))?
    {
        let remaining = chunk.remaining();
        if out.len().saturating_add(remaining) > max_body_bytes {
            return Err(NetError::ResponseTooLarge {
                limit: max_body_bytes,
            });
        }
        let data = chunk.copy_to_bytes(remaining);
        out.extend_from_slice(&data);
    }
    Ok((status, headers, out.to_vec()))
}

fn extract_quic_tls_summary(conn: &quinn::Connection) -> Option<TlsCertSummary> {
    let identity = conn.peer_identity()?;
    let certs = identity.downcast::<Vec<CertificateDer<'static>>>().ok()?;
    let leaf = certs.first()?;
    parse_x509_der(leaf.as_ref(), "TLSv1.3".to_owned(), "TLS13_QUIC".to_owned())
}

fn collect_h3_headers(map: &HeaderMap) -> Vec<(String, String)> {
    map.iter()
        .filter_map(|(name, value)| {
            value
                .to_str()
                .ok()
                .map(|val| (name.as_str().to_owned(), val.to_owned()))
        })
        .collect()
}

/// Race an HTTP/3 attempt against a lazily started TCP/TLS fallback (Happy Eyeballs v2).
///
/// Starts `h3_fut` immediately. If `h3_fut` errors before `fallback_delay`, starts
/// `tcp_fut_factory` immediately. If `fallback_delay` elapses while `h3_fut` is still
/// pending, starts `tcp_fut_factory` and returns whichever attempt succeeds first.
pub async fn race_h3_and_tcp<H3Fut, TcpFut, T>(
    h3_fut: H3Fut,
    tcp_fut_factory: impl FnOnce() -> TcpFut,
    fallback_delay: Duration,
) -> Result<T, NetError>
where
    H3Fut: Future<Output = Result<T, NetError>>,
    TcpFut: Future<Output = Result<T, NetError>>,
{
    tokio::pin!(h3_fut);

    tokio::select! {
        h3_res = &mut h3_fut => {
            match h3_res {
                Ok(val) => return Ok(val),
                Err(_) => return tcp_fut_factory().await,
            }
        }
        () = tokio::time::sleep(fallback_delay) => {}
    }

    let tcp_fut = tcp_fut_factory();
    tokio::pin!(tcp_fut);

    tokio::select! {
        h3_res = &mut h3_fut => {
            match h3_res {
                Ok(val) => Ok(val),
                Err(_) => tcp_fut.await,
            }
        }
        tcp_res = &mut tcp_fut => {
            match tcp_res {
                Ok(val) => Ok(val),
                Err(_) => h3_fut.await,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alt_svc_records_expires_clears_and_isolates_profiles() {
        let mut store = AltSvcStore::new();
        let t0 = Instant::now();

        store.record_header(
            "profile-a",
            "https://example.test:443",
            r#"h3=":443"; ma=3600"#,
            t0,
        );
        assert_eq!(
            store.lookup_h3_port("profile-a", "https://example.test:443", t0),
            Some(443)
        );
        assert_eq!(
            store.lookup_h3_port("profile-b", "https://example.test:443", t0),
            None
        );

        let after_expiry = t0 + Duration::from_secs(3600);
        assert_eq!(
            store.lookup_h3_port("profile-a", "https://example.test:443", after_expiry),
            None
        );

        store.record_header(
            "profile-a",
            "https://example.test:443",
            r#"h3=":8443"; ma=3600"#,
            t0,
        );
        store.record_header("profile-a", "https://example.test:443", "clear", t0);
        assert_eq!(
            store.lookup_h3_port("profile-a", "https://example.test:443", t0),
            None
        );
    }

    #[test]
    fn alt_svc_rejects_cross_host_authority_and_clamps_max_age() {
        let mut store = AltSvcStore::new();
        let t0 = Instant::now();

        store.record_header(
            "p1",
            "https://example.test:443",
            r#"h3="evil.example:443"; ma=3600"#,
            t0,
        );
        assert_eq!(
            store.lookup_h3_port("p1", "https://example.test:443", t0),
            None
        );

        store.record_header(
            "p1",
            "https://example.test:443",
            r#"h3=":443"; ma=99999999"#,
            t0,
        );
        let just_before_cap = t0 + Duration::from_secs(MAX_ALT_SVC_MAX_AGE_SECS - 1);
        let at_cap = t0 + Duration::from_secs(MAX_ALT_SVC_MAX_AGE_SECS);
        assert_eq!(
            store.lookup_h3_port("p1", "https://example.test:443", just_before_cap),
            Some(443)
        );
        assert_eq!(
            store.lookup_h3_port("p1", "https://example.test:443", at_cap),
            None
        );
    }

    #[test]
    fn h3_client_disables_early_data() -> Result<(), NetError> {
        let root_store = Arc::new(RootCertStore::empty());
        let client = H3Client::new(root_store)?;
        assert!(!client.early_data_enabled());
        Ok(())
    }

    #[tokio::test]
    async fn race_h3_fast_win_skips_tcp() -> Result<(), NetError> {
        let mut tcp_started = false;
        let winner = race_h3_and_tcp(
            async { Ok::<_, NetError>("h3") },
            || {
                tcp_started = true;
                async { Ok::<_, NetError>("tcp") }
            },
            Duration::from_millis(250),
        )
        .await?;
        assert_eq!(winner, "h3");
        assert!(!tcp_started);
        Ok(())
    }

    #[tokio::test]
    async fn race_h3_fast_error_falls_back_immediately() -> Result<(), NetError> {
        let start = Instant::now();
        let winner = race_h3_and_tcp(
            async { Err::<&str, NetError>(NetError::Http("udp unreachable".to_owned())) },
            || async { Ok::<_, NetError>("tcp") },
            Duration::from_secs(5),
        )
        .await?;
        assert_eq!(winner, "tcp");
        assert!(start.elapsed() < Duration::from_millis(200));
        Ok(())
    }

    #[tokio::test]
    async fn race_h3_stalled_past_delay_picks_tcp() -> Result<(), NetError> {
        let winner = race_h3_and_tcp(
            async {
                tokio::time::sleep(Duration::from_secs(5)).await;
                Ok::<_, NetError>("h3")
            },
            || async { Ok::<_, NetError>("tcp") },
            Duration::from_millis(20),
        )
        .await?;
        assert_eq!(winner, "tcp");
        Ok(())
    }

    #[tokio::test]
    async fn race_tcp_error_waits_for_succeeding_h3() -> Result<(), NetError> {
        let winner = race_h3_and_tcp(
            async {
                tokio::time::sleep(Duration::from_millis(40)).await;
                Ok::<_, NetError>("h3")
            },
            || async { Err::<&str, NetError>(NetError::Http("tcp refused".to_owned())) },
            Duration::from_millis(10),
        )
        .await?;
        assert_eq!(winner, "h3");
        Ok(())
    }
}
