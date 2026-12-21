//! SSRF-safe outbound HTTP proxy dialing, `CONNECT` tunneling, and forwarding helpers.

use std::net::SocketAddr;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use url::{Host, Url};

use crate::client_http::TargetUrl;
use crate::error::NetError;
use crate::ssrf::{IpFilterPolicy, resolve_and_filter_host};
use crate::websocket::base64_encode;

const MAX_CONNECT_RESPONSE_BYTES: usize = 16 * 1024;

/// Parsed outbound HTTP proxy configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProxyConfig {
    pub(crate) host: String,
    pub(crate) port: u16,
    pub(crate) auth_header: Option<String>,
}

/// Parse an `http://[user:pass@]host:port` proxy URL while rejecting non-`http` schemes and CR/LF.
pub(crate) fn parse_proxy_url(raw: &str) -> Result<ProxyConfig, NetError> {
    if raw.is_empty() || raw.contains(['\r', '\n']) {
        return Err(NetError::InvalidUrl {
            url: raw.to_owned(),
            reason: "proxy URL must be non-empty and contain no CR/LF".to_owned(),
        });
    }
    let url = Url::parse(raw).map_err(|err| NetError::InvalidUrl {
        url: raw.to_owned(),
        reason: format!("invalid proxy URL: {err}"),
    })?;
    if url.scheme() != "http" {
        return Err(NetError::InvalidUrl {
            url: raw.to_owned(),
            reason: format!(
                "unsupported proxy scheme `{}` (only `http` is supported)",
                url.scheme()
            ),
        });
    }
    let host = match url.host() {
        Some(Host::Domain(domain)) => domain.to_ascii_lowercase(),
        Some(Host::Ipv4(v4)) => v4.to_string(),
        Some(Host::Ipv6(v6)) => v6.to_string(),
        None => {
            return Err(NetError::InvalidUrl {
                url: raw.to_owned(),
                reason: "proxy URL is missing host".to_owned(),
            });
        }
    };
    if host.contains(['\r', '\n']) {
        return Err(NetError::InvalidUrl {
            url: raw.to_owned(),
            reason: "proxy host contains CR/LF".to_owned(),
        });
    }
    let port = url
        .port_or_known_default()
        .ok_or_else(|| NetError::InvalidUrl {
            url: raw.to_owned(),
            reason: "proxy URL is missing port".to_owned(),
        })?;
    let auth_header = build_proxy_auth_header(raw, url.username(), url.password())?;
    Ok(ProxyConfig {
        host,
        port,
        auth_header,
    })
}

fn build_proxy_auth_header(
    raw_url: &str,
    raw_user: &str,
    raw_pass: Option<&str>,
) -> Result<Option<String>, NetError> {
    if raw_user.is_empty() && raw_pass.is_none() {
        return Ok(None);
    }
    let user = percent_decode_str(raw_url, raw_user)?;
    let pass = match raw_pass {
        Some(p) => percent_decode_str(raw_url, p)?,
        None => String::new(),
    };
    if user.contains(['\r', '\n']) || pass.contains(['\r', '\n']) {
        return Err(NetError::InvalidUrl {
            url: raw_url.to_owned(),
            reason: "proxy credentials contain CR/LF".to_owned(),
        });
    }
    let encoded = base64_encode(format!("{user}:{pass}").as_bytes());
    Ok(Some(format!("Basic {encoded}")))
}

fn percent_decode_str(raw_url: &str, input: &str) -> Result<String, NetError> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hi = bytes.get(i + 1).and_then(|&b| hex_digit(b));
            let lo = bytes.get(i + 2).and_then(|&b| hex_digit(b));
            let (Some(hi), Some(lo)) = (hi, lo) else {
                return Err(NetError::InvalidUrl {
                    url: raw_url.to_owned(),
                    reason: "invalid percent-encoding in proxy credentials".to_owned(),
                });
            };
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| NetError::InvalidUrl {
        url: raw_url.to_owned(),
        reason: "proxy credentials are not valid UTF-8".to_owned(),
    })
}

const fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Dial the first reachable SSRF-checked socket address within `timeout`.
pub(crate) async fn connect_checked_tcp(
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

/// SSRF-filter and open a TCP connection to a parsed [`ProxyConfig`].
pub(crate) async fn dial_proxy_stream(
    proxy: &ProxyConfig,
    ip_policy: IpFilterPolicy,
    connect_timeout: Duration,
) -> Result<TcpStream, NetError> {
    let addrs = resolve_and_filter_host(&proxy.host, proxy.port, ip_policy).await?;
    connect_checked_tcp(&addrs, connect_timeout).await
}

/// Return a header list with `Proxy-Authorization` appended when configured and absent.
pub(crate) fn with_proxy_auth(
    headers: &[(String, String)],
    auth_header: Option<&str>,
) -> Vec<(String, String)> {
    let mut out = headers.to_vec();
    let Some(auth) = auth_header else {
        return out;
    };
    if !out
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("proxy-authorization"))
    {
        out.push(("proxy-authorization".to_owned(), auth.to_owned()));
    }
    out
}

/// Format an HTTP/1.1 `CONNECT` tunnel request for `target`.
pub(crate) fn build_connect_request(
    target: &TargetUrl,
    auth_header: Option<&str>,
) -> Result<String, NetError> {
    if target.host.contains(['\r', '\n']) {
        return Err(NetError::InvalidUrl {
            url: target.url.to_string(),
            reason: "target host contains CR/LF".to_owned(),
        });
    }
    let authority = format_authority(&target.host, target.port);
    let mut req = format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n");
    if let Some(auth) = auth_header {
        if auth.contains(['\r', '\n']) {
            return Err(NetError::Http(
                "proxy authorization header contains CR/LF".to_owned(),
            ));
        }
        req.push_str("Proxy-Authorization: ");
        req.push_str(auth);
        req.push_str("\r\n");
    }
    req.push_str("\r\n");
    Ok(req)
}

fn format_authority(host: &str, port: u16) -> String {
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

/// Send an HTTP/1.1 `CONNECT` request and require a bounded `2xx` response head.
pub(crate) async fn establish_connect_tunnel(
    stream: &mut TcpStream,
    target: &TargetUrl,
    auth_header: Option<&str>,
    timeout: Duration,
) -> Result<(), NetError> {
    let req = build_connect_request(target, auth_header)?;
    tokio::time::timeout(timeout, stream.write_all(req.as_bytes()))
        .await
        .map_err(|_| NetError::Http("proxy CONNECT write timed out".to_owned()))?
        .map_err(|err| NetError::Http(format!("proxy CONNECT write failed: {err}")))?;

    let head = read_connect_response_head(stream, timeout).await?;
    let status = parse_connect_status(&head)?;
    if !(200..300).contains(&status) {
        let status_line = first_line_lossy(&head);
        return Err(NetError::Http(format!(
            "proxy CONNECT rejected with {status_line}"
        )));
    }
    Ok(())
}

async fn read_connect_response_head(
    stream: &mut TcpStream,
    timeout: Duration,
) -> Result<Vec<u8>, NetError> {
    tokio::time::timeout(timeout, async {
        let mut buf = Vec::with_capacity(256);
        let mut peek_buf = [0u8; 512];
        while buf.len() < MAX_CONNECT_RESPONSE_BYTES {
            let n = stream
                .peek(&mut peek_buf)
                .await
                .map_err(|err| NetError::Http(format!("proxy CONNECT read failed: {err}")))?;
            if n == 0 {
                return Err(NetError::Http(
                    "proxy closed connection before CONNECT response completed".to_owned(),
                ));
            }
            let overlap_len = buf.len().min(3);
            let mut search = [0u8; 515];
            search[..overlap_len].copy_from_slice(&buf[buf.len() - overlap_len..]);
            search[overlap_len..overlap_len + n].copy_from_slice(&peek_buf[..n]);
            let window = &search[..overlap_len + n];
            let take = window
                .windows(4)
                .position(|w| w == b"\r\n\r\n")
                .map_or(n, |pos| (pos + 4 - overlap_len).min(n));
            if buf.len().saturating_add(take) > MAX_CONNECT_RESPONSE_BYTES {
                return Err(NetError::Http(format!(
                    "proxy CONNECT response head exceeded {MAX_CONNECT_RESPONSE_BYTES} bytes"
                )));
            }
            let start = buf.len();
            buf.resize(start + take, 0);
            let _ = stream
                .read_exact(&mut buf[start..])
                .await
                .map_err(|err| NetError::Http(format!("proxy CONNECT read failed: {err}")))?;
            if buf.ends_with(b"\r\n\r\n") {
                return Ok(buf);
            }
        }
        Err(NetError::Http(format!(
            "proxy CONNECT response head exceeded {MAX_CONNECT_RESPONSE_BYTES} bytes"
        )))
    })
    .await
    .map_err(|_| NetError::Http("proxy CONNECT response timed out".to_owned()))?
}

fn parse_connect_status(head: &[u8]) -> Result<u16, NetError> {
    let line_end = head
        .windows(2)
        .position(|w| w == b"\r\n")
        .unwrap_or(head.len());
    let line = std::str::from_utf8(&head[..line_end])
        .map_err(|_| NetError::Http("proxy CONNECT status line is not valid UTF-8".to_owned()))?;
    let rest = line
        .strip_prefix("HTTP/1.1 ")
        .or_else(|| line.strip_prefix("HTTP/1.0 "))
        .ok_or_else(|| NetError::Http(format!("invalid proxy CONNECT status line: `{line}`")))?;
    let code_str = rest
        .get(..3)
        .ok_or_else(|| NetError::Http(format!("truncated proxy CONNECT status line: `{line}`")))?;
    if rest.len() > 3 && rest.as_bytes()[3] != b' ' {
        return Err(NetError::Http(format!(
            "invalid proxy CONNECT status line: `{line}`"
        )));
    }
    code_str
        .parse::<u16>()
        .map_err(|_| NetError::Http(format!("invalid proxy CONNECT status code: `{line}`")))
}

fn first_line_lossy(head: &[u8]) -> String {
    let end = head
        .windows(2)
        .position(|w| w == b"\r\n")
        .unwrap_or(head.len());
    String::from_utf8_lossy(&head[..end]).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client_http::parse_target_url;

    #[test]
    fn parse_proxy_url_accepts_http_with_optional_auth() -> Result<(), NetError> {
        let bare = parse_proxy_url("http://proxy.example:3128")?;
        assert_eq!(bare.host, "proxy.example");
        assert_eq!(bare.port, 3128);
        assert_eq!(bare.auth_header, None);

        let default_port = parse_proxy_url("http://Proxy.Example")?;
        assert_eq!(default_port.host, "proxy.example");
        assert_eq!(default_port.port, 80);

        let with_auth = parse_proxy_url("http://alice:s3cr%3At@127.0.0.1:8080")?;
        assert_eq!(with_auth.host, "127.0.0.1");
        assert_eq!(with_auth.port, 8080);
        let expected = format!("Basic {}", base64_encode(b"alice:s3cr:t"));
        assert_eq!(with_auth.auth_header.as_deref(), Some(expected.as_str()));

        let v6 = parse_proxy_url("http://[::1]:8888")?;
        assert_eq!(v6.host, "::1");
        assert_eq!(v6.port, 8888);
        Ok(())
    }

    #[test]
    fn parse_proxy_url_rejects_bad_schemes_and_crlf() {
        assert!(matches!(
            parse_proxy_url("https://proxy.example:443"),
            Err(NetError::InvalidUrl { .. })
        ));
        assert!(matches!(
            parse_proxy_url("socks5://127.0.0.1:1080"),
            Err(NetError::InvalidUrl { .. })
        ));
        assert!(matches!(
            parse_proxy_url("http://user%0d%0aInjected:pass@127.0.0.1:8080"),
            Err(NetError::InvalidUrl { .. })
        ));
        assert!(matches!(
            parse_proxy_url("http://127.0.0.1:8080\r\nX-Bad: 1"),
            Err(NetError::InvalidUrl { .. })
        ));
        assert!(matches!(
            parse_proxy_url(""),
            Err(NetError::InvalidUrl { .. })
        ));
    }

    #[test]
    fn build_connect_request_and_parse_status() -> Result<(), NetError> {
        let target = parse_target_url("https://example.test:8443/path?a=1")?;
        let req = build_connect_request(&target, Some("Basic dXNlcjpwYXNz"))?;
        assert_eq!(
            req,
            "CONNECT example.test:8443 HTTP/1.1\r\nHost: example.test:8443\r\nProxy-Authorization: Basic dXNlcjpwYXNz\r\n\r\n"
        );
        let no_auth = build_connect_request(&target, None)?;
        assert_eq!(
            no_auth,
            "CONNECT example.test:8443 HTTP/1.1\r\nHost: example.test:8443\r\n\r\n"
        );
        assert_eq!(
            parse_connect_status(b"HTTP/1.1 200 Connection Established\r\n\r\n")?,
            200
        );
        assert_eq!(
            parse_connect_status(b"HTTP/1.0 407 Proxy Authentication Required\r\n\r\n")?,
            407
        );
        assert!(parse_connect_status(b"INVALID\r\n\r\n").is_err());
        assert!(parse_connect_status(b"HTTP/1.1 2000 OK\r\n\r\n").is_err());
        assert_eq!(parse_connect_status(b"HTTP/1.1 200\r\n\r\n")?, 200);
        assert!(matches!(
            build_connect_request(&target, Some("Basic abc\r\nX-Injected: 1")),
            Err(NetError::Http(_))
        ));
        Ok(())
    }

    #[tokio::test]
    async fn read_connect_response_head_preserves_trailing_tls_bytes_across_split()
    -> Result<(), Box<dyn std::error::Error>> {
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let srv = tokio::spawn(async move {
            if let Ok((mut stream, _)) = listener.accept().await {
                let _ = stream
                    .write_all(b"HTTP/1.1 200 Connection Established\r\n")
                    .await;
                tokio::time::sleep(Duration::from_millis(10)).await;
                let _ = stream.write_all(b"\r\n\x16\x03\x03TAIL").await;
            }
        });
        let mut client = TcpStream::connect(addr).await?;
        let head = read_connect_response_head(&mut client, Duration::from_secs(2)).await?;
        assert_eq!(head, b"HTTP/1.1 200 Connection Established\r\n\r\n");
        let mut trailing = [0u8; 7];
        let _ = client.read_exact(&mut trailing).await?;
        assert_eq!(&trailing, b"\x16\x03\x03TAIL");
        let _ = srv.await;
        Ok(())
    }
}
