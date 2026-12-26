//! Streaming HTTP/1.1 and HTTP/2 response support for [`NetworkClient`].

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use bytes::Bytes;
use http::{Method, Request};
use http_body_util::{BodyExt, Full};
use hyper::client::conn::{http1, http2};
use hyper_util::rt::{TokioExecutor, TokioIo};
use rustls_pki_types::ServerName;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

use crate::client::{NetworkClient, redirect_location};
use crate::client_http::{
    RequestOptions, TargetUrl, build_request, collect_response_headers, parse_target_url,
};
use crate::client_privacy::{
    apply_cors_set_cookie_policy, apply_post_response_privacy, apply_pre_resolve_privacy,
    find_header_value, is_hsts_host,
};
use crate::client_proxy::{
    ProxyConfig, connect_checked_tcp, dial_proxy_stream, establish_connect_tunnel, with_proxy_auth,
};
use crate::client_tls::can_retry_h2_as_h1;
use crate::client_types::NetworkRequest;
use crate::error::NetError;
use crate::ssrf::{check_ip_allowed, resolve_and_filter_host};
use crate::tls_info::extract_tls_summary;

/// Maximum payload size yielded by a single [`StreamingResponse::next_chunk`] call (64 KiB).
const MAX_STREAM_CHUNK_BYTES: usize = 64 * 1024;

type StreamHopResponse = (u16, Vec<(String, String)>, hyper::body::Incoming);

enum TlsStreamOutcome {
    Completed(StreamHopResponse),
    RetryHttp1,
}

/// Streaming HTTP response whose body frames are pulled incrementally in bounded chunks.
pub struct StreamingResponse {
    final_url: String,
    status: u16,
    headers: Vec<(String, String)>,
    body: hyper::body::Incoming,
    pending: Bytes,
}

impl StreamingResponse {
    /// Return the numeric HTTP status code.
    #[must_use]
    pub const fn status(&self) -> u16 {
        self.status
    }

    /// Return the final resolved URL after following any redirects.
    #[must_use]
    pub fn final_url(&self) -> &str {
        &self.final_url
    }

    /// Return the response headers as name-value pairs.
    #[must_use]
    pub fn headers(&self) -> &[(String, String)] {
        &self.headers
    }

    /// Return the first response header value matching `name` ASCII-case-insensitively.
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        find_header_value(&self.headers, name)
    }

    /// Read the next response body chunk, capped at 64 KiB without buffering the full body.
    ///
    /// Returns `Ok(None)` when the response stream ends cleanly.
    pub async fn next_chunk(&mut self) -> Result<Option<Bytes>, NetError> {
        if !self.pending.is_empty() {
            return Ok(Some(take_bounded_chunk(&mut self.pending)));
        }
        while let Some(frame_res) = self.body.frame().await {
            let frame = frame_res.map_err(|err| NetError::Http(err.to_string()))?;
            if let Ok(mut chunk) = frame.into_data()
                && !chunk.is_empty()
            {
                if chunk.len() <= MAX_STREAM_CHUNK_BYTES {
                    return Ok(Some(chunk));
                }
                let head = chunk.split_to(MAX_STREAM_CHUNK_BYTES);
                self.pending = chunk;
                return Ok(Some(head));
            }
        }
        Ok(None)
    }
}

fn take_bounded_chunk(buf: &mut Bytes) -> Bytes {
    if buf.len() <= MAX_STREAM_CHUNK_BYTES {
        std::mem::take(buf)
    } else {
        buf.split_to(MAX_STREAM_CHUNK_BYTES)
    }
}

impl NetworkClient {
    /// Execute `request` and return a [`StreamingResponse`] without buffering the full body.
    ///
    /// Enforces the same URL validation, SSRF IP pinning, TLS policy, proxy/timeout settings,
    /// and bounded redirect following as [`NetworkClient::send`], while explicitly bypassing
    /// `singleflight`, [`crate::HttpCache`], and eager full-body decompression.
    pub async fn send_stream(
        &self,
        request: &NetworkRequest,
    ) -> Result<StreamingResponse, NetError> {
        let timeout = self.config.request_timeout;
        tokio::time::timeout(timeout, self.send_stream_with_redirects(request))
            .await
            .map_err(|_| NetError::Http("request timed out".to_owned()))?
    }

    async fn send_stream_with_redirects(
        &self,
        request: &NetworkRequest,
    ) -> Result<StreamingResponse, NetError> {
        let cookie_context = request.cookie_context.as_ref();
        let top_site = cookie_context.map(|(_, s)| s.as_str());
        let initial_url = apply_pre_resolve_privacy(
            &request.url,
            top_site,
            self.shield_mode,
            self.filter_engine.as_deref(),
            self.hsts_store.as_ref(),
        )?;
        let mut target = parse_target_url(&initial_url)?;
        let mut method = request.method.clone();
        let mut headers = request.headers.clone();
        let mut body = request.body.clone();
        let cors_request_origin = request.cors_request_origin.as_deref();
        let mut redirects_followed = 0usize;

        loop {
            let is_top_level_safe_navigation =
                (method == Method::GET || method == Method::HEAD) && cors_request_origin.is_none();
            let mut hop_headers = self.headers_with_jar_cookies(
                &target,
                cookie_context,
                &headers,
                is_top_level_safe_navigation,
            );
            ensure_identity_accept_encoding(&mut hop_headers);

            let (status, mut resp_headers, resp_body) = self
                .execute_stream_hop(&target, &method, &hop_headers, body.as_deref())
                .await?;

            self.finalize_stream_hop_privacy(
                &target,
                &method,
                &hop_headers,
                cookie_context,
                cors_request_origin,
                &mut resp_headers,
            );

            let Some(location) = redirect_location(status, &resp_headers) else {
                return Ok(StreamingResponse {
                    final_url: target.url.to_string(),
                    status,
                    headers: resp_headers,
                    body: resp_body,
                    pending: Bytes::new(),
                });
            };

            drop(resp_body);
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

    fn finalize_stream_hop_privacy(
        &self,
        target: &TargetUrl,
        method: &Method,
        hop_headers: &[(String, String)],
        cookie_context: Option<&(String, String)>,
        cors_request_origin: Option<&str>,
        resp_headers: &mut Vec<(String, String)>,
    ) {
        let _ = apply_post_response_privacy(
            target.is_tls,
            &target.host,
            &target.origin,
            resp_headers,
            cookie_context,
            self.cookie_jar.as_ref(),
            self.hsts_store.as_ref(),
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
    }

    async fn execute_stream_hop(
        &self,
        target: &TargetUrl,
        method: &Method,
        headers: &[(String, String)],
        body: Option<&[u8]>,
    ) -> Result<StreamHopResponse, NetError> {
        if let Some(proxy) = self.proxy.as_ref() {
            return self
                .execute_stream_proxy_hop(proxy, target, method, headers, body)
                .await;
        }
        let checked_addrs =
            resolve_and_filter_host(&target.host, target.port, self.config.ip_policy).await?;
        if target.is_tls {
            return self
                .execute_stream_direct_tls_hop(&checked_addrs, target, method, headers, body)
                .await;
        }
        let tcp = connect_checked_tcp(&checked_addrs, self.config.connect_timeout).await?;
        let req = build_request(
            target,
            method,
            headers,
            body,
            self.request_options(false, false),
        )?;
        send_http1_stream(tcp, req).await
    }

    async fn execute_stream_proxy_hop(
        &self,
        proxy: &ProxyConfig,
        target: &TargetUrl,
        method: &Method,
        headers: &[(String, String)],
        body: Option<&[u8]>,
    ) -> Result<StreamHopResponse, NetError> {
        let host = target
            .host
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .unwrap_or(&target.host);
        if let Ok(ip) = host.parse::<IpAddr>() {
            let _ = check_ip_allowed(ip, self.config.ip_policy)?;
        }
        let mut tcp =
            dial_proxy_stream(proxy, self.config.ip_policy, self.config.connect_timeout).await?;
        if target.is_tls {
            establish_connect_tunnel(
                &mut tcp,
                target,
                proxy.auth_header.as_deref(),
                self.config.connect_timeout,
            )
            .await?;
            match self
                .execute_stream_tls_once(tcp, &self.tls_config, true, target, method, headers, body)
                .await?
            {
                TlsStreamOutcome::Completed(res) => return Ok(res),
                TlsStreamOutcome::RetryHttp1 => {
                    let mut fallback = dial_proxy_stream(
                        proxy,
                        self.config.ip_policy,
                        self.config.connect_timeout,
                    )
                    .await?;
                    establish_connect_tunnel(
                        &mut fallback,
                        target,
                        proxy.auth_header.as_deref(),
                        self.config.connect_timeout,
                    )
                    .await?;
                    return self
                        .execute_stream_tls_fallback_h1(fallback, target, method, headers, body)
                        .await;
                }
            }
        }
        let proxy_headers = with_proxy_auth(headers, proxy.auth_header.as_deref());
        let req = build_request(
            target,
            method,
            &proxy_headers,
            body,
            self.request_options(false, true),
        )?;
        send_http1_stream(tcp, req).await
    }

    async fn execute_stream_direct_tls_hop(
        &self,
        checked_addrs: &[SocketAddr],
        target: &TargetUrl,
        method: &Method,
        headers: &[(String, String)],
        body: Option<&[u8]>,
    ) -> Result<StreamHopResponse, NetError> {
        if let Some((mut sender, _tls_summary)) = self.h2_pool.try_get(&target.host, target.port) {
            let req = build_request(
                target,
                method,
                headers,
                body,
                self.request_options(true, false),
            )?;
            match send_on_h2_sender_stream(&mut sender, req).await {
                Ok(resp) => return Ok(resp),
                Err(err) => {
                    self.h2_pool.evict(&target.host, target.port);
                    let pre_send = matches!(
                        &err,
                        NetError::Http(msg) if msg.starts_with("HTTP/2 connection not ready:")
                    );
                    if !pre_send && !can_retry_h2_as_h1(method, body, &err) {
                        return Err(err);
                    }
                }
            }
        }
        let tcp = connect_checked_tcp(checked_addrs, self.config.connect_timeout).await?;
        match self
            .execute_stream_tls_once(tcp, &self.tls_config, true, target, method, headers, body)
            .await?
        {
            TlsStreamOutcome::Completed(res) => Ok(res),
            TlsStreamOutcome::RetryHttp1 => {
                let fallback =
                    connect_checked_tcp(checked_addrs, self.config.connect_timeout).await?;
                self.execute_stream_tls_fallback_h1(fallback, target, method, headers, body)
                    .await
            }
        }
    }

    async fn execute_stream_tls_fallback_h1(
        &self,
        tcp: TcpStream,
        target: &TargetUrl,
        method: &Method,
        headers: &[(String, String)],
        body: Option<&[u8]>,
    ) -> Result<StreamHopResponse, NetError> {
        match self
            .execute_stream_tls_once(
                tcp,
                &self.http1_only_tls_config,
                false,
                target,
                method,
                headers,
                body,
            )
            .await?
        {
            TlsStreamOutcome::Completed(res) => Ok(res),
            TlsStreamOutcome::RetryHttp1 => Err(NetError::Http(
                "HTTP/1.1 fallback unexpectedly negotiated HTTP/2".to_owned(),
            )),
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn execute_stream_tls_once(
        &self,
        tcp: TcpStream,
        tls_config: &Arc<rustls::ClientConfig>,
        allow_h2_retry: bool,
        target: &TargetUrl,
        method: &Method,
        headers: &[(String, String)],
        body: Option<&[u8]>,
    ) -> Result<TlsStreamOutcome, NetError> {
        let server_name =
            ServerName::try_from(target.host.clone()).map_err(|err| NetError::InvalidUrl {
                url: target.url.to_string(),
                reason: format!("invalid TLS server name: {err}"),
            })?;
        let is_hsts = is_hsts_host(self.hsts_store.as_ref(), &target.host);
        let connector = TlsConnector::from(Arc::clone(tls_config));
        let tls_stream = tokio::time::timeout(
            self.config.connect_timeout,
            connector.connect(server_name, tcp),
        )
        .await
        .map_err(|_| NetError::Http("TLS handshake timed out".to_owned()))?
        .map_err(|err| {
            let message = format!("TLS handshake failed: {err}");
            if is_hsts {
                NetError::HstsTlsError {
                    host: target.host.clone(),
                    message,
                }
            } else {
                NetError::Http(message)
            }
        })?;
        let tls_summary = extract_tls_summary(tls_stream.get_ref().1);
        let is_h2 = tls_stream.get_ref().1.alpn_protocol() == Some(b"h2");
        let req = build_request(
            target,
            method,
            headers,
            body,
            RequestOptions {
                default_user_agent: &self.config.user_agent,
                is_http2: is_h2,
                browser_headers: self.config.browser_headers,
                use_absolute_uri: false,
            },
        )?;
        if is_h2 {
            match send_http2_stream(tls_stream, req).await {
                Ok((status, resp_headers, resp_body, sender)) => {
                    if self.proxy.is_none() {
                        self.h2_pool
                            .insert(target.host.clone(), target.port, sender, tls_summary);
                    }
                    Ok(TlsStreamOutcome::Completed((
                        status,
                        resp_headers,
                        resp_body,
                    )))
                }
                Err(err) if allow_h2_retry && can_retry_h2_as_h1(method, body, &err) => {
                    Ok(TlsStreamOutcome::RetryHttp1)
                }
                Err(err) => Err(err),
            }
        } else {
            Ok(TlsStreamOutcome::Completed(
                send_http1_stream(tls_stream, req).await?,
            ))
        }
    }
}

fn ensure_identity_accept_encoding(headers: &mut Vec<(String, String)>) {
    if !headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("accept-encoding"))
    {
        headers.push(("accept-encoding".to_owned(), "identity".to_owned()));
    }
}

async fn send_http1_stream<S>(
    stream: S,
    request: Request<Full<Bytes>>,
) -> Result<StreamHopResponse, NetError>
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
    Ok((status, headers, response.into_body()))
}

async fn send_on_h2_sender_stream(
    sender: &mut http2::SendRequest<Full<Bytes>>,
    request: Request<Full<Bytes>>,
) -> Result<StreamHopResponse, NetError> {
    sender
        .ready()
        .await
        .map_err(|err| NetError::Http(format!("HTTP/2 connection not ready: {err}")))?;
    let response = sender
        .send_request(request)
        .await
        .map_err(|err| NetError::Http(format!("HTTP/2 request failed: {err}")))?;
    let status = response.status().as_u16();
    let headers = collect_response_headers(response.headers());
    Ok((status, headers, response.into_body()))
}

async fn send_http2_stream<S>(
    stream: S,
    request: Request<Full<Bytes>>,
) -> Result<
    (
        u16,
        Vec<(String, String)>,
        hyper::body::Incoming,
        http2::SendRequest<Full<Bytes>>,
    ),
    NetError,
>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (mut sender, conn) = http2::handshake(TokioExecutor::new(), TokioIo::new(stream))
        .await
        .map_err(|err| NetError::Http(format!("HTTP/2 handshake failed: {err}")))?;
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let (status, headers, body) = send_on_h2_sender_stream(&mut sender, request).await?;
    Ok((status, headers, body, sender))
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;
    use crate::client_types::NetworkClientConfig;
    use crate::ssrf::IpFilterPolicy;

    #[tokio::test]
    async fn streams_large_loopback_response_in_bounded_chunks_after_redirect()
    -> Result<(), NetError> {
        let payload_len = 300 * 1024;
        let expected: Vec<u8> = (0..payload_len).map(|i| (i % 251) as u8).collect();
        let server_payload = expected.clone();

        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|err| NetError::Http(err.to_string()))?;
        let addr = listener
            .local_addr()
            .map_err(|err| NetError::Http(err.to_string()))?;

        let server = tokio::spawn(async move {
            // Hop 1: 302 redirect to /file.bin
            if let Ok((mut stream, _)) = listener.accept().await {
                let mut req_buf = [0u8; 1024];
                let _ = stream.read(&mut req_buf).await;
                let resp = "HTTP/1.1 302 Found\r\nLocation: /file.bin\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.shutdown().await;
            }
            // Hop 2: 300 KiB body sent in 128 KiB writes (larger than 64 KiB cap)
            if let Ok((mut stream, _)) = listener.accept().await {
                let mut req_buf = [0u8; 1024];
                let _ = stream.read(&mut req_buf).await;
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    server_payload.len()
                );
                let _ = stream.write_all(head.as_bytes()).await;
                for slice in server_payload.chunks(128 * 1024) {
                    let _ = stream.write_all(slice).await;
                }
                let _ = stream.shutdown().await;
            }
        });

        let config = NetworkClientConfig {
            ip_policy: IpFilterPolicy::AllowLoopback,
            ..NetworkClientConfig::default()
        };
        let client = NetworkClient::new(config)?;
        let start_url = format!("http://{addr}/start");
        let expected_final_url = format!("http://{addr}/file.bin");
        let req = NetworkRequest::get(start_url);
        let mut resp = client.send_stream(&req).await?;

        assert_eq!(resp.status(), 200);
        assert_eq!(resp.final_url(), expected_final_url);
        assert_eq!(
            resp.header("content-type"),
            Some("application/octet-stream")
        );
        assert!(!resp.headers().is_empty());

        let mut received = Vec::with_capacity(expected.len());
        let mut chunks = 0usize;
        while let Some(chunk) = resp.next_chunk().await? {
            assert!(!chunk.is_empty());
            assert!(
                chunk.len() <= MAX_STREAM_CHUNK_BYTES,
                "chunk size {} exceeded {MAX_STREAM_CHUNK_BYTES}",
                chunk.len()
            );
            received.extend_from_slice(&chunk);
            chunks = chunks.saturating_add(1);
        }

        let _ = server.await;
        assert!(
            chunks >= 5,
            "expected at least 5 chunks for 300 KiB, got {chunks}"
        );
        assert_eq!(received, expected);
        Ok(())
    }
}
