//! HTTP/1.1 JSON-RPC and SSE transport helpers over local Unix domain sockets.

use std::path::Path;

use serde_json::{Value, json};

use crate::error::ClientError;

/// Send a JSON-RPC 2.0 request over `socket_path` and return the `result` object.
pub(crate) async fn unix_rpc(
    socket_path: &Path,
    rpc_id: u64,
    method: &str,
    params: Value,
) -> Result<Value, ClientError> {
    let body = json!({
        "jsonrpc": "2.0",
        "id": rpc_id,
        "method": method,
        "params": params,
    })
    .to_string();
    let request = format!(
        "POST / HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let response_body = unix_http_exchange(socket_path, request.as_bytes()).await?;
    let envelope: Value = serde_json::from_str(&response_body)?;
    if let Some(error_obj) = envelope.get("error").filter(|value| !value.is_null()) {
        let code = error_obj["code"].as_i64().unwrap_or(-32000);
        let message = error_obj["message"]
            .as_str()
            .unwrap_or("unknown RPC error")
            .to_owned();
        return Err(ClientError::Rpc { code, message });
    }
    envelope
        .get("result")
        .cloned()
        .ok_or_else(|| ClientError::Protocol(format!("missing `result` in `{method}` response")))
}

/// Issue an HTTP GET request over `socket_path` with an optional bearer token.
pub(crate) async fn unix_http_get(
    socket_path: &Path,
    path: &str,
    bearer: Option<&str>,
) -> Result<String, ClientError> {
    let auth = bearer.map_or_else(String::new, |token| {
        format!("Authorization: Bearer {token}\r\n")
    });
    let request =
        format!("GET {path} HTTP/1.1\r\nHost: localhost\r\n{auth}Connection: close\r\n\r\n");
    unix_http_exchange(socket_path, request.as_bytes()).await
}

/// Extract the final `kind == "result"` JSON value from an AXP job SSE stream.
pub(crate) fn extract_sse_result(sse: &str) -> Value {
    let mut result_val = Value::Null;
    for line in sse.lines() {
        if let Some(data) = line.strip_prefix("data:")
            && let Ok(frame) = serde_json::from_str::<Value>(data.trim())
            && frame["kind"] == "result"
        {
            result_val = frame["value"].clone();
        }
    }
    result_val
}

#[cfg(unix)]
async fn unix_http_exchange(socket_path: &Path, request: &[u8]) -> Result<String, ClientError> {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::UnixStream;

    let mut stream = UnixStream::connect(socket_path).await?;
    stream.write_all(request).await?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await?;

    let text = String::from_utf8(raw)
        .map_err(|err| ClientError::Protocol(format!("non-UTF-8 HTTP response: {err}")))?;
    let (headers, body) = text
        .split_once("\r\n\r\n")
        .ok_or_else(|| ClientError::Protocol("missing HTTP header separator".to_owned()))?;
    let is_chunked = headers.lines().any(|line| {
        line.to_ascii_lowercase()
            .contains("transfer-encoding: chunked")
    });
    if is_chunked {
        Ok(decode_chunked_body(body))
    } else {
        Ok(body.to_owned())
    }
}

#[cfg(not(unix))]
async fn unix_http_exchange(_socket_path: &Path, _request: &[u8]) -> Result<String, ClientError> {
    Err(ClientError::UnsupportedPlatform(
        "Unix domain sockets are only supported on Unix platforms",
    ))
}

fn decode_chunked_body(mut input: &str) -> String {
    let mut out = String::new();
    while let Some((size_line, rest)) = input.split_once("\r\n") {
        let size_hex = size_line.split(';').next().unwrap_or("").trim();
        let Ok(size) = usize::from_str_radix(size_hex, 16) else {
            break;
        };
        if size == 0 || rest.len() < size {
            break;
        }
        out.push_str(&rest[..size]);
        input = rest[size..].strip_prefix("\r\n").unwrap_or(&rest[size..]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_chunked_http_body() {
        let chunked = "5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n";
        assert_eq!(decode_chunked_body(chunked), "hello world");
    }

    #[test]
    fn extracts_result_frame_from_sse() {
        let sse = "data: {\"kind\":\"log\",\"msg\":\"ok\"}\n\ndata: {\"kind\":\"result\",\"value\":{\"tab_id\":42}}\n\n";
        assert_eq!(extract_sse_result(sse), json!({ "tab_id": 42 }));
    }
}
