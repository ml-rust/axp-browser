//! Bounded loopback-only HTTP/1.1 client over `hyper` and `hyper-util`.

use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use bytes::{Bytes, BytesMut};
use http::{Method, Request, StatusCode, header};
use http_body_util::{BodyExt, Full};
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use tokio::net::TcpStream;
use url::{Host, Url};

use crate::error::NetError;

/// Maximum permitted HTTP response body size (`16 MiB`).
pub const MAX_HTTP_BODY_BYTES: usize = 16 * 1024 * 1024;
const HTTP_IO_TIMEOUT: Duration = Duration::from_secs(10);

/// Response returned by `LoopbackHttpClient`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    /// Numeric HTTP status code.
    pub status: u16,
    /// UTF-8 response body text.
    pub body: String,
}

/// Minimal loopback-only HTTP/1.1 client with zero proxy interference.
#[derive(Debug, Clone, Copy)]
pub struct LoopbackHttpClient {
    max_body_bytes: usize,
}

impl Default for LoopbackHttpClient {
    fn default() -> Self {
        Self::new()
    }
}

impl LoopbackHttpClient {
    /// Create a loopback client enforcing `MAX_HTTP_BODY_BYTES`.
    #[must_use]
    pub fn new() -> Self {
        Self {
            max_body_bytes: MAX_HTTP_BODY_BYTES,
        }
    }

    /// Create a loopback client with a custom body cap (clamped to `MAX_HTTP_BODY_BYTES`).
    #[must_use]
    pub fn with_max_body_bytes(limit: usize) -> Self {
        Self {
            max_body_bytes: limit.min(MAX_HTTP_BODY_BYTES),
        }
    }

    /// Issue a loopback `GET` request and return the UTF-8 response text.
    pub async fn get_text(&self, url: &str) -> Result<String, NetError> {
        let resp = self.send(Method::GET, url, None, None).await?;
        if resp.status >= 400 {
            return Err(NetError::HttpStatus {
                status: resp.status,
                url: url.to_owned(),
            });
        }
        Ok(resp.body)
    }

    /// Issue a loopback `POST` request with a JSON payload.
    pub async fn post_json(
        &self,
        url: &str,
        body: &serde_json::Value,
    ) -> Result<HttpResponse, NetError> {
        let payload = serde_json::to_vec(body).map_err(|e| NetError::Json(e.to_string()))?;
        self.send(
            Method::POST,
            url,
            Some("application/json"),
            Some(Bytes::from(payload)),
        )
        .await
    }

    /// Issue a loopback `POST` request with an empty body.
    pub async fn post_empty(&self, url: &str) -> Result<HttpResponse, NetError> {
        self.send(Method::POST, url, None, None).await
    }

    async fn send(
        &self,
        method: Method,
        raw_url: &str,
        content_type: Option<&str>,
        body: Option<Bytes>,
    ) -> Result<HttpResponse, NetError> {
        let (addr, host_header, path_and_query) = parse_loopback_target(raw_url)?;
        let stream = tokio::time::timeout(HTTP_IO_TIMEOUT, TcpStream::connect(addr))
            .await
            .map_err(|_| NetError::Http("request timed out".to_owned()))?
            .map_err(|e| NetError::Http(e.to_string()))?;
        let io = TokioIo::new(stream);
        let (mut sender, conn) = tokio::time::timeout(HTTP_IO_TIMEOUT, http1::handshake(io))
            .await
            .map_err(|_| NetError::Http("request timed out".to_owned()))?
            .map_err(|e| NetError::Http(e.to_string()))?;

        tokio::spawn(async move {
            let _ = conn.await;
        });

        let mut builder = Request::builder()
            .method(method)
            .uri(&path_and_query)
            .header(header::HOST, host_header)
            .header(header::CONNECTION, "close")
            .header(header::USER_AGENT, "axp-browser-host");
        if let Some(ct) = content_type {
            builder = builder.header(header::CONTENT_TYPE, ct);
        }
        let req_body = Full::new(body.unwrap_or_default());
        let request = builder
            .body(req_body)
            .map_err(|e| NetError::Http(e.to_string()))?;

        let response = tokio::time::timeout(HTTP_IO_TIMEOUT, sender.send_request(request))
            .await
            .map_err(|_| NetError::Http("request timed out".to_owned()))?
            .map_err(|e| NetError::Http(e.to_string()))?;
        let status: StatusCode = response.status();
        let bytes = tokio::time::timeout(
            HTTP_IO_TIMEOUT,
            read_bounded_body(response.into_body(), self.max_body_bytes),
        )
        .await
        .map_err(|_| NetError::Http("request timed out".to_owned()))??;
        let text = String::from_utf8_lossy(&bytes).into_owned();
        Ok(HttpResponse {
            status: status.as_u16(),
            body: text,
        })
    }
}

fn parse_loopback_target(raw_url: &str) -> Result<(SocketAddr, String, String), NetError> {
    let parsed = Url::parse(raw_url).map_err(|e| NetError::InvalidUrl {
        url: raw_url.to_owned(),
        reason: e.to_string(),
    })?;
    if parsed.scheme() != "http" {
        return Err(NetError::InvalidUrl {
            url: raw_url.to_owned(),
            reason: "only http:// loopback URLs are supported".to_owned(),
        });
    }
    let ip: IpAddr = match parsed.host() {
        Some(Host::Ipv4(v4)) if v4.is_loopback() => IpAddr::V4(v4),
        Some(Host::Ipv6(v6)) if v6.is_loopback() => IpAddr::V6(v6),
        Some(Host::Domain(domain)) if domain.eq_ignore_ascii_case("localhost") => {
            IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)
        }
        _ => {
            return Err(NetError::NonLoopbackHost(
                parsed.host_str().unwrap_or_default().to_owned(),
            ));
        }
    };
    let port = parsed.port_or_known_default().unwrap_or(80);
    let host_header = match ip {
        IpAddr::V4(v4) => format!("{v4}:{port}"),
        IpAddr::V6(v6) => format!("[{v6}]:{port}"),
    };
    let mut path_and_query = parsed.path().to_owned();
    if path_and_query.is_empty() {
        path_and_query.push('/');
    }
    if let Some(query) = parsed.query() {
        path_and_query.push('?');
        path_and_query.push_str(query);
    }
    Ok((SocketAddr::new(ip, port), host_header, path_and_query))
}

async fn read_bounded_body(
    mut body: hyper::body::Incoming,
    max_bytes: usize,
) -> Result<Bytes, NetError> {
    let mut out = BytesMut::new();
    while let Some(frame_res) = body.frame().await {
        let frame = frame_res.map_err(|e| NetError::Http(e.to_string()))?;
        if let Ok(chunk) = frame.into_data() {
            if out.len().saturating_add(chunk.len()) > max_bytes {
                return Err(NetError::ResponseTooLarge { limit: max_bytes });
            }
            out.extend_from_slice(&chunk);
        }
    }
    Ok(out.freeze())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn spawn_mini_http_server(
        body: String,
    ) -> std::io::Result<(String, tokio::task::JoinHandle<()>)> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let body = body.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let _ = stream.read(&mut buf).await;
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: text/html; charset=utf-8\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = stream.write_all(resp.as_bytes()).await;
                });
            }
        });
        Ok((format!("http://{addr}"), handle))
    }

    #[tokio::test]
    async fn http_client_rejects_non_loopback_and_oversized_responses()
    -> Result<(), Box<dyn std::error::Error>> {
        let client = LoopbackHttpClient::with_max_body_bytes(8);
        assert!(client.get_text("http://example.com/").await.is_err());

        let (base, handle) = spawn_mini_http_server("0123456789abcdef".to_owned()).await?;
        assert!(client.get_text(&format!("{base}/")).await.is_err());
        handle.abort();
        Ok(())
    }
}
