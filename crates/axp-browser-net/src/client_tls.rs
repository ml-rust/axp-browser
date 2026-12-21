//! TLS client configuration and HTTP/2-to-HTTP/1.1 fallback helpers for [`crate::NetworkClient`].

use std::net::SocketAddr;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use axp_browser_proto::TlsCertSummary;
use http::Method;
use rustls::RootCertStore;
use rustls_pki_types::ServerName;
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

use crate::client_http::{RequestOptions, TargetUrl, build_request, send_http1, send_http2};
use crate::client_pool::H2Pool;
use crate::client_proxy::{
    ProxyConfig, connect_checked_tcp, dial_proxy_stream, establish_connect_tunnel,
};
use crate::error::NetError;
use crate::ssrf::IpFilterPolicy;
use crate::tls_info::extract_tls_summary;

pub(crate) type HttpHopResponse = (u16, Vec<(String, String)>, Vec<u8>, Option<TlsCertSummary>);

pub(crate) enum TlsHopOutcome {
    Completed(Box<HttpHopResponse>),
    RetryHttp1,
}

pub(crate) struct TlsRequestCtx<'a> {
    pub(crate) target: &'a TargetUrl,
    pub(crate) method: &'a Method,
    pub(crate) headers: &'a [(String, String)],
    pub(crate) body: Option<&'a [u8]>,
    pub(crate) default_user_agent: &'a str,
    pub(crate) browser_headers: bool,
    pub(crate) connect_timeout: Duration,
    pub(crate) max_body_bytes: usize,
    pub(crate) is_hsts: bool,
}

pub(crate) fn default_root_store() -> Arc<RootCertStore> {
    static DEFAULT_ROOTS: OnceLock<Arc<RootCertStore>> = OnceLock::new();
    Arc::clone(DEFAULT_ROOTS.get_or_init(|| {
        let mut root_store = RootCertStore::empty();
        root_store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        Arc::new(root_store)
    }))
}

pub(crate) fn default_tls_configs()
-> Result<(Arc<rustls::ClientConfig>, Arc<rustls::ClientConfig>), NetError> {
    static DEFAULT_CONFIGS: OnceLock<(Arc<rustls::ClientConfig>, Arc<rustls::ClientConfig>)> =
        OnceLock::new();
    if let Some(configs) = DEFAULT_CONFIGS.get() {
        return Ok((Arc::clone(&configs.0), Arc::clone(&configs.1)));
    }
    let built = build_tls_configs(&default_root_store())?;
    let cached = DEFAULT_CONFIGS.get_or_init(|| built);
    Ok((Arc::clone(&cached.0), Arc::clone(&cached.1)))
}

pub(crate) fn build_tls_configs(
    root_store: &Arc<RootCertStore>,
) -> Result<(Arc<rustls::ClientConfig>, Arc<rustls::ClientConfig>), NetError> {
    // `ring` is retained to avoid a CMake build dependency until `aws-lc-rs` is enabled.
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let base = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|err| NetError::Http(format!("TLS protocol setup failed: {err}")))?
        .with_root_certificates(Arc::clone(root_store))
        .with_no_client_auth();

    let mut h2_and_h1 = base.clone();
    h2_and_h1.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];

    let mut http1_only = base;
    http1_only.alpn_protocols = vec![b"http/1.1".to_vec()];

    Ok((Arc::new(h2_and_h1), Arc::new(http1_only)))
}

pub(crate) fn can_retry_h2_as_h1(method: &Method, body: Option<&[u8]>, err: &NetError) -> bool {
    if matches!(err, NetError::ResponseTooLarge { .. }) {
        return false;
    }
    let idempotent = matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS);
    let empty_body = body.is_none_or(<[u8]>::is_empty);
    let pre_request_handshake_err =
        matches!(err, NetError::Http(msg) if msg.starts_with("HTTP/2 handshake failed:"));
    idempotent || empty_body || pre_request_handshake_err
}

pub(crate) async fn execute_tls_once(
    tcp: TcpStream,
    tls_config: &Arc<rustls::ClientConfig>,
    allow_h2_retry: bool,
    ctx: &TlsRequestCtx<'_>,
    h2_pool: Option<&H2Pool>,
) -> Result<TlsHopOutcome, NetError> {
    let server_name =
        ServerName::try_from(ctx.target.host.clone()).map_err(|err| NetError::InvalidUrl {
            url: ctx.target.url.to_string(),
            reason: format!("invalid TLS server name: {err}"),
        })?;
    let connector = TlsConnector::from(Arc::clone(tls_config));
    let tls_stream = tokio::time::timeout(ctx.connect_timeout, connector.connect(server_name, tcp))
        .await
        .map_err(|_| NetError::Http("TLS handshake timed out".to_owned()))?
        .map_err(|err| {
            let message = format!("TLS handshake failed: {err}");
            if ctx.is_hsts {
                NetError::HstsTlsError {
                    host: ctx.target.host.clone(),
                    message,
                }
            } else {
                NetError::Http(message)
            }
        })?;
    let tls_summary = extract_tls_summary(tls_stream.get_ref().1);
    let is_h2 = tls_stream.get_ref().1.alpn_protocol() == Some(b"h2");
    let req = build_request(
        ctx.target,
        ctx.method,
        ctx.headers,
        ctx.body,
        RequestOptions {
            default_user_agent: ctx.default_user_agent,
            is_http2: is_h2,
            browser_headers: ctx.browser_headers,
            use_absolute_uri: false,
        },
    )?;
    if is_h2 {
        match send_http2(tls_stream, req, ctx.max_body_bytes).await {
            Ok((status, resp_headers, resp_body, sender)) => {
                if let Some(pool) = h2_pool {
                    pool.insert(
                        ctx.target.host.clone(),
                        ctx.target.port,
                        sender,
                        tls_summary.clone(),
                    );
                }
                Ok(TlsHopOutcome::Completed(Box::new((
                    status,
                    resp_headers,
                    resp_body,
                    tls_summary,
                ))))
            }
            Err(err) if allow_h2_retry && can_retry_h2_as_h1(ctx.method, ctx.body, &err) => {
                Ok(TlsHopOutcome::RetryHttp1)
            }
            Err(err) => Err(err),
        }
    } else {
        let (status, resp_headers, resp_body) =
            send_http1(tls_stream, req, ctx.max_body_bytes).await?;
        Ok(TlsHopOutcome::Completed(Box::new((
            status,
            resp_headers,
            resp_body,
            tls_summary,
        ))))
    }
}

pub(crate) async fn execute_proxy_tls_hop(
    tcp: TcpStream,
    proxy: &ProxyConfig,
    ip_policy: IpFilterPolicy,
    tls_config: &Arc<rustls::ClientConfig>,
    http1_only_tls_config: &Arc<rustls::ClientConfig>,
    ctx: &TlsRequestCtx<'_>,
) -> Result<HttpHopResponse, NetError> {
    let mut tcp = tcp;
    establish_connect_tunnel(
        &mut tcp,
        ctx.target,
        proxy.auth_header.as_deref(),
        ctx.connect_timeout,
    )
    .await?;
    match execute_tls_once(tcp, tls_config, true, ctx, None).await? {
        TlsHopOutcome::Completed(res) => Ok(*res),
        TlsHopOutcome::RetryHttp1 => {
            let mut fallback_tcp = dial_proxy_stream(proxy, ip_policy, ctx.connect_timeout).await?;
            establish_connect_tunnel(
                &mut fallback_tcp,
                ctx.target,
                proxy.auth_header.as_deref(),
                ctx.connect_timeout,
            )
            .await?;
            match execute_tls_once(fallback_tcp, http1_only_tls_config, false, ctx, None).await? {
                TlsHopOutcome::Completed(res) => Ok(*res),
                TlsHopOutcome::RetryHttp1 => Err(NetError::Http(
                    "HTTP/1.1 fallback unexpectedly negotiated HTTP/2".to_owned(),
                )),
            }
        }
    }
}

pub(crate) async fn execute_direct_tls_hop(
    checked_addrs: &[SocketAddr],
    tls_config: &Arc<rustls::ClientConfig>,
    http1_only_tls_config: &Arc<rustls::ClientConfig>,
    ctx: &TlsRequestCtx<'_>,
    h2_pool: &H2Pool,
) -> Result<HttpHopResponse, NetError> {
    if let Some((sender, tls_summary)) = h2_pool.try_get(&ctx.target.host, ctx.target.port) {
        let req = build_request(
            ctx.target,
            ctx.method,
            ctx.headers,
            ctx.body,
            RequestOptions {
                default_user_agent: ctx.default_user_agent,
                is_http2: true,
                browser_headers: ctx.browser_headers,
                use_absolute_uri: false,
            },
        )?;
        if let Some((status, resp_headers, resp_body)) = h2_pool
            .send_on_pooled_h2(
                &ctx.target.host,
                ctx.target.port,
                sender,
                ctx.method,
                ctx.body,
                req,
                ctx.max_body_bytes,
            )
            .await?
        {
            return Ok((status, resp_headers, resp_body, tls_summary));
        }
    }
    let tcp = connect_checked_tcp(checked_addrs, ctx.connect_timeout).await?;
    match execute_tls_once(tcp, tls_config, true, ctx, Some(h2_pool)).await? {
        TlsHopOutcome::Completed(res) => Ok(*res),
        TlsHopOutcome::RetryHttp1 => {
            let fallback_tcp = connect_checked_tcp(checked_addrs, ctx.connect_timeout).await?;
            match execute_tls_once(fallback_tcp, http1_only_tls_config, false, ctx, None).await? {
                TlsHopOutcome::Completed(res) => Ok(*res),
                TlsHopOutcome::RetryHttp1 => Err(NetError::Http(
                    "HTTP/1.1 fallback unexpectedly negotiated HTTP/2".to_owned(),
                )),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tls_configs_set_expected_alpn_protocols() -> Result<(), NetError> {
        let roots = Arc::new(RootCertStore::empty());
        let (h2_cfg, h1_cfg) = build_tls_configs(&roots)?;
        assert_eq!(
            h2_cfg.alpn_protocols,
            vec![b"h2".to_vec(), b"http/1.1".to_vec()]
        );
        assert_eq!(h1_cfg.alpn_protocols, vec![b"http/1.1".to_vec()]);
        Ok(())
    }

    #[test]
    fn h2_retry_policy_respects_idempotency_and_error_kind() {
        let req_err = NetError::Http("HTTP/2 request failed: stream reset".to_owned());
        let hs_err = NetError::Http("HTTP/2 handshake failed: GOAWAY".to_owned());
        let too_large = NetError::ResponseTooLarge { limit: 1024 };

        assert!(can_retry_h2_as_h1(&Method::GET, None, &req_err));
        assert!(can_retry_h2_as_h1(&Method::HEAD, None, &req_err));
        assert!(can_retry_h2_as_h1(&Method::OPTIONS, None, &req_err));
        assert!(can_retry_h2_as_h1(&Method::POST, None, &req_err));
        assert!(can_retry_h2_as_h1(&Method::POST, Some(b""), &req_err));
        assert!(can_retry_h2_as_h1(&Method::POST, Some(b"payload"), &hs_err));
        assert!(!can_retry_h2_as_h1(
            &Method::POST,
            Some(b"payload"),
            &req_err
        ));
        assert!(!can_retry_h2_as_h1(&Method::GET, None, &too_large));
    }
}
