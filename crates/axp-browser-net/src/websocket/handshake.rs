//! RFC 6455 HTTP/1.1 upgrade request builder and `101 Switching Protocols` validator.

use url::{Host, Url};

use crate::error::NetError;
use crate::websocket::crypto::compute_accept_key;

/// Build an HTTP/1.1 `Upgrade: websocket` handshake request for a `ws://` or `wss://` URL.
pub fn build_upgrade_request(
    raw_url: &str,
    client_key: &str,
    origin: Option<&str>,
    protocol: Option<&str>,
) -> Result<String, NetError> {
    reject_crlf("Sec-WebSocket-Key", client_key)?;
    if let Some(origin_val) = origin {
        reject_crlf("Origin", origin_val)?;
    }
    if let Some(proto_val) = protocol {
        reject_crlf("Sec-WebSocket-Protocol", proto_val)?;
    }
    let url = Url::parse(raw_url).map_err(|err| NetError::InvalidUrl {
        url: raw_url.to_owned(),
        reason: err.to_string(),
    })?;
    let default_port = match url.scheme() {
        "ws" => 80,
        "wss" => 443,
        other => {
            return Err(NetError::InvalidUrl {
                url: raw_url.to_owned(),
                reason: format!("unsupported WebSocket scheme `{other}`"),
            });
        }
    };
    let host_header = format_host_header(&url, default_port, raw_url)?;
    let mut path_and_query = url.path().to_owned();
    if path_and_query.is_empty() {
        path_and_query.push('/');
    }
    if let Some(query) = url.query() {
        path_and_query.push('?');
        path_and_query.push_str(query);
    }

    let mut req = format!(
        "GET {path_and_query} HTTP/1.1\r\n\
         Host: {host_header}\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Key: {client_key}\r\n\
         Sec-WebSocket-Version: 13\r\n"
    );
    if let Some(origin_val) = origin {
        req.push_str("Origin: ");
        req.push_str(origin_val);
        req.push_str("\r\n");
    }
    if let Some(proto_val) = protocol {
        req.push_str("Sec-WebSocket-Protocol: ");
        req.push_str(proto_val);
        req.push_str("\r\n");
    }
    req.push_str("\r\n");
    Ok(req)
}

/// Validate a raw HTTP/1.1 `101 Switching Protocols` response against `expected_client_key`.
///
/// Returns the negotiated `Sec-WebSocket-Protocol` value, if any.
pub fn validate_upgrade_response(
    raw_headers: &str,
    expected_client_key: &str,
) -> Result<Option<String>, NetError> {
    let mut lines = raw_headers.split("\r\n");
    let status_line = lines
        .next()
        .ok_or_else(|| NetError::Http("empty WebSocket upgrade response".to_owned()))?;
    let mut status_parts = status_line.split_whitespace();
    let _http_ver = status_parts.next();
    let status_code = status_parts.next();
    if status_code != Some("101") {
        return Err(NetError::Http(format!(
            "WebSocket upgrade rejected with status line `{status_line}`"
        )));
    }

    let mut has_upgrade = false;
    let mut has_connection = false;
    let mut accept_value = None;
    let mut selected_protocol = None;

    for line in lines {
        if line.is_empty() {
            break;
        }
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let val = value.trim();
        if name.eq_ignore_ascii_case("upgrade") && val.eq_ignore_ascii_case("websocket") {
            has_upgrade = true;
        } else if name.eq_ignore_ascii_case("connection")
            && val
                .split(',')
                .any(|tok| tok.trim().eq_ignore_ascii_case("upgrade"))
        {
            has_connection = true;
        } else if name.eq_ignore_ascii_case("sec-websocket-accept") {
            accept_value = Some(val);
        } else if name.eq_ignore_ascii_case("sec-websocket-protocol") {
            selected_protocol = Some(val.to_owned());
        }
    }

    if !has_upgrade {
        return Err(NetError::Http(
            "WebSocket response missing `Upgrade: websocket`".to_owned(),
        ));
    }
    if !has_connection {
        return Err(NetError::Http(
            "WebSocket response missing `Connection: Upgrade`".to_owned(),
        ));
    }
    let expected_accept = compute_accept_key(expected_client_key);
    if accept_value != Some(expected_accept.as_str()) {
        return Err(NetError::Http(
            "WebSocket `Sec-WebSocket-Accept` mismatch".to_owned(),
        ));
    }
    Ok(selected_protocol)
}

fn reject_crlf(field: &str, value: &str) -> Result<(), NetError> {
    if value.contains(['\r', '\n']) {
        return Err(NetError::Http(format!(
            "WebSocket handshake `{field}` must not contain CR or LF"
        )));
    }
    Ok(())
}

fn format_host_header(url: &Url, default_port: u16, raw_url: &str) -> Result<String, NetError> {
    let host = match url.host() {
        Some(Host::Domain(domain)) => domain.to_ascii_lowercase(),
        Some(Host::Ipv4(v4)) => v4.to_string(),
        Some(Host::Ipv6(v6)) => format!("[{v6}]"),
        None => {
            return Err(NetError::InvalidUrl {
                url: raw_url.to_owned(),
                reason: "missing host".to_owned(),
            });
        }
    };
    let port = url.port().unwrap_or(default_port);
    if port == default_port {
        Ok(host)
    } else {
        Ok(format!("{host}:{port}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_and_validates_rfc6455_handshake() -> Result<(), NetError> {
        let key = "dGhlIHNhbXBsZSBub25jZQ==";
        let req = build_upgrade_request(
            "wss://chat.example/socket?v=1",
            key,
            Some("https://app.example"),
            Some("chat"),
        )?;
        assert!(req.starts_with("GET /socket?v=1 HTTP/1.1\r\n"));
        assert!(req.contains("Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n"));
        assert!(req.contains("Origin: https://app.example\r\n"));
        assert!(req.contains("Sec-WebSocket-Protocol: chat\r\n"));

        let resp = "HTTP/1.1 101 Switching Protocols\r\n\
                    Upgrade: WebSocket\r\n\
                    Connection: keep-alive, Upgrade\r\n\
                    Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n\
                    Sec-WebSocket-Protocol: chat\r\n\r\n";
        let proto = validate_upgrade_response(resp, key)?;
        assert_eq!(proto.as_deref(), Some("chat"));
        Ok(())
    }

    #[test]
    fn rejects_crlf_in_handshake_fields() {
        let valid_key = "dGhlIHNhbXBsZSBub25jZQ==";
        let url = "wss://chat.example/socket";
        assert!(matches!(
            build_upgrade_request(url, "abc\r\nX-Injected: 1", None, None),
            Err(NetError::Http(_))
        ));
        assert!(matches!(
            build_upgrade_request(url, valid_key, Some("https://a.test\r\nX: 1"), None),
            Err(NetError::Http(_))
        ));
        assert!(matches!(
            build_upgrade_request(url, valid_key, None, Some("chat\nX: 1")),
            Err(NetError::Http(_))
        ));
    }
}
