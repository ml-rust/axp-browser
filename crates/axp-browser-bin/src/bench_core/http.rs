//! Bounded loopback-only HTTP/1.1 client for `bench-core` fixtures.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;

const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;
const IO_TIMEOUT: Duration = Duration::from_secs(10);

pub(super) struct LoopbackResponse {
    pub(super) status: u16,
    headers: HashMap<String, String>,
    pub(super) body: Vec<u8>,
}

impl LoopbackResponse {
    pub(super) fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .map(String::as_str)
    }

    pub(super) fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    pub(super) fn json(&self) -> Result<Value, String> {
        serde_json::from_slice(&self.body).map_err(|e| format!("invalid json response: {e}"))
    }
}

pub(super) async fn loopback_get(url: &str) -> Result<LoopbackResponse, String> {
    loopback_request("GET", url, None).await
}

pub(super) async fn loopback_post_json(
    url: &str,
    payload: &Value,
) -> Result<LoopbackResponse, String> {
    let bytes = serde_json::to_vec(payload).map_err(|e| e.to_string())?;
    loopback_request("POST", url, Some(&bytes)).await
}

async fn loopback_request(
    method: &str,
    raw_url: &str,
    json_body: Option<&[u8]>,
) -> Result<LoopbackResponse, String> {
    let (addr, host_hdr, path) = parse_loopback_url(raw_url)?;
    let mut stream = tokio::time::timeout(IO_TIMEOUT, TcpStream::connect(addr))
        .await
        .map_err(|_| {
            format!(
                "connect timed out after {}s for {addr}",
                IO_TIMEOUT.as_secs()
            )
        })?
        .map_err(|e| format!("connect {addr}: {e}"))?;

    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {host_hdr}\r\nUser-Agent: axp-browser-core\r\nConnection: close\r\n"
    );
    if let Some(body) = json_body {
        req.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n\r\n",
            body.len()
        ));
    } else {
        req.push_str("\r\n");
    }

    tokio::time::timeout(
        IO_TIMEOUT,
        write_request(&mut stream, req.as_bytes(), json_body),
    )
    .await
    .map_err(|_| format!("write timed out after {}s for {addr}", IO_TIMEOUT.as_secs()))??;

    let raw = tokio::time::timeout(IO_TIMEOUT, read_bounded(&mut stream))
        .await
        .map_err(|_| format!("read timed out after {}s for {addr}", IO_TIMEOUT.as_secs()))??;

    parse_http_response(&raw)
}

async fn write_request(
    stream: &mut TcpStream,
    head: &[u8],
    body: Option<&[u8]>,
) -> Result<(), String> {
    stream.write_all(head).await.map_err(|e| e.to_string())?;
    if let Some(bytes) = body {
        stream.write_all(bytes).await.map_err(|e| e.to_string())?;
    }
    let _ = stream.flush().await;
    Ok(())
}

async fn read_bounded(stream: &mut TcpStream) -> Result<Vec<u8>, String> {
    let mut raw = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        let n = stream.read(&mut buf).await.map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        if raw.len().saturating_add(n) > MAX_BODY_BYTES {
            return Err(format!("response exceeded {MAX_BODY_BYTES} bytes"));
        }
        raw.extend_from_slice(&buf[..n]);
    }
    Ok(raw)
}

/// Validate and split an `http://` loopback URL into socket address, `Host` header, and path.
pub(super) fn parse_loopback_url(raw_url: &str) -> Result<(SocketAddr, String, String), String> {
    let rest = raw_url
        .strip_prefix("http://")
        .ok_or_else(|| format!("only http:// loopback URLs are allowed: {raw_url}"))?;
    let without_fragment = rest.split('#').next().unwrap_or(rest);
    let (authority, path) = split_authority_and_path(without_fragment);
    if path.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return Err(format!(
            "invalid control or whitespace byte in URL path: {raw_url}"
        ));
    }

    let (host_str, port) = split_host_and_port(authority, raw_url)?;
    let ip: IpAddr = if host_str.eq_ignore_ascii_case("localhost") {
        IpAddr::V4(Ipv4Addr::LOCALHOST)
    } else {
        host_str
            .parse::<IpAddr>()
            .map_err(|_| format!("non-loopback host rejected: {host_str}"))?
    };
    if !ip.is_loopback() {
        return Err(format!("non-loopback host rejected: {ip}"));
    }
    let host_hdr = match ip {
        IpAddr::V4(v4) => format!("{v4}:{port}"),
        IpAddr::V6(v6) => format!("[{v6}]:{port}"),
    };
    Ok((SocketAddr::new(ip, port), host_hdr, path))
}

fn split_authority_and_path(input: &str) -> (&str, String) {
    let slash = input.find('/');
    let query = input.find('?');
    match (slash, query) {
        (Some(s), Some(q)) if s < q => (&input[..s], input[s..].to_owned()),
        (Some(_), Some(q)) => (&input[..q], format!("/{}", &input[q..])),
        (Some(s), None) => (&input[..s], input[s..].to_owned()),
        (None, Some(q)) => (&input[..q], format!("/{}", &input[q..])),
        (None, None) => (input, "/".to_owned()),
    }
}

fn split_host_and_port<'a>(authority: &'a str, raw_url: &str) -> Result<(&'a str, u16), String> {
    if let Some(after_bracket) = authority.strip_prefix('[') {
        let close = after_bracket
            .find(']')
            .ok_or_else(|| format!("invalid IPv6 URL host: {raw_url}"))?;
        let ipv6 = &after_bracket[..close];
        let port_str = after_bracket[close + 1..].strip_prefix(':').unwrap_or("80");
        let port = port_str
            .parse::<u16>()
            .map_err(|_| format!("invalid port in URL: {raw_url}"))?;
        Ok((ipv6, port))
    } else if let Some((h, p)) = authority.rsplit_once(':') {
        let port = p
            .parse::<u16>()
            .map_err(|_| format!("invalid port in URL: {raw_url}"))?;
        Ok((h, port))
    } else {
        Ok((authority, 80))
    }
}

fn parse_http_response(raw: &[u8]) -> Result<LoopbackResponse, String> {
    let sep = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| "missing HTTP header separator".to_owned())?;
    let head = String::from_utf8_lossy(&raw[..sep]);
    let mut lines = head.split("\r\n");
    let status_line = lines
        .next()
        .ok_or_else(|| "missing HTTP status line".to_owned())?;
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| format!("invalid HTTP status line: {status_line}"))?;

    let mut headers = HashMap::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
        }
    }
    let raw_body = &raw[sep + 4..];
    let is_chunked = headers
        .get("transfer-encoding")
        .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"));
    let body = if is_chunked {
        decode_chunked_bytes(raw_body)?
    } else {
        if let Some(len_str) = headers.get("content-length") {
            let expected = len_str
                .parse::<usize>()
                .map_err(|_| format!("invalid Content-Length header: {len_str}"))?;
            if raw_body.len() != expected {
                return Err(format!(
                    "truncated HTTP body: expected {expected} bytes, got {}",
                    raw_body.len()
                ));
            }
        }
        raw_body.to_vec()
    };
    Ok(LoopbackResponse {
        status,
        headers,
        body,
    })
}

/// Strictly decode an HTTP/1.1 `Transfer-Encoding: chunked` body.
pub(super) fn decode_chunked_bytes(mut input: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    loop {
        let Some(pos) = input.windows(2).position(|w| w == b"\r\n") else {
            return Err("missing CRLF after chunk size".to_owned());
        };
        let size_line = String::from_utf8_lossy(&input[..pos]);
        let size_hex = size_line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_hex, 16)
            .map_err(|_| format!("invalid chunk size hex: `{size_hex}`"))?;
        let after_size = &input[pos + 2..];
        if size == 0 {
            if !after_size.starts_with(b"\r\n") {
                return Err("missing terminating CRLF after zero-size chunk".to_owned());
            }
            return Ok(out);
        }
        let needed = size
            .checked_add(2)
            .ok_or_else(|| "chunk size overflow".to_owned())?;
        if after_size.len() < needed {
            return Err(format!(
                "truncated chunk body: expected {needed} bytes, got {}",
                after_size.len()
            ));
        }
        if &after_size[size..needed] != b"\r\n" {
            return Err("missing trailing CRLF after chunk payload".to_owned());
        }
        out.extend_from_slice(&after_size[..size]);
        input = &after_size[needed..];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_loopback_url_accepts_valid_loopback_and_strips_fragment() -> Result<(), String> {
        let (addr, host, path) = parse_loopback_url("http://127.0.0.1:8080/b05?from=1#frag")?;
        assert_eq!(addr, SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 8080));
        assert_eq!(host, "127.0.0.1:8080");
        assert_eq!(path, "/b05?from=1");

        let (q_addr, _, q_path) = parse_loopback_url("http://localhost:9000?k=v#top")?;
        assert_eq!(q_addr.port(), 9000);
        assert_eq!(q_path, "/?k=v");

        let (v6_addr, v6_host, v6_path) = parse_loopback_url("http://[::1]:7070/b09")?;
        assert!(v6_addr.ip().is_loopback());
        assert_eq!(v6_host, "[::1]:7070");
        assert_eq!(v6_path, "/b09");
        Ok(())
    }

    #[test]
    fn parse_loopback_url_rejects_non_loopback_and_injection() {
        assert!(parse_loopback_url("http://example.com/b05").is_err());
        assert!(parse_loopback_url("http://192.168.1.5:8080/b05").is_err());
        assert!(parse_loopback_url("https://127.0.0.1:8080/b05").is_err());
        assert!(parse_loopback_url("http://127.0.0.1:8080/b05\r\nInjected: 1").is_err());
        assert!(parse_loopback_url("http://127.0.0.1:8080/has space").is_err());
        assert!(parse_loopback_url("http://127.0.0.1:8080/del\x7fbyte").is_err());
    }

    #[test]
    fn decode_chunked_bytes_handles_valid_and_malformed_inputs() -> Result<(), String> {
        let decoded = decode_chunked_bytes(b"5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n")?;
        assert_eq!(decoded, b"hello world");
        assert!(decode_chunked_bytes(b"5\r\nhel").is_err());
        assert!(decode_chunked_bytes(b"zz\r\nhello\r\n0\r\n\r\n").is_err());
        assert!(decode_chunked_bytes(b"5\r\nhelloXX0\r\n\r\n").is_err());
        assert!(decode_chunked_bytes(b"5\r\nhello\r\n").is_err());
        assert!(decode_chunked_bytes(b"5\r\nhello\r\n0\r\n").is_err());
        Ok(())
    }
}
