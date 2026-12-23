//! Minimal synchronous HTTP/1.1 client with TLS (`rustls` + `webpki-roots`).

use std::fmt;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, TcpStream, ToSocketAddrs};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};
use url::{Host, Url};
use zeroize::Zeroizing;

use crate::error::SyncError;

const DEFAULT_TIMEOUT_SECS: u64 = 15;
const DEFAULT_MAX_RESPONSE_BYTES: usize = 16 * 1024 * 1024;
const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_HEADER_LINES: usize = 128;

/// Configuration for synchronous HTTP(S) sync backends.
///
/// Credentials are zeroized on drop and redacted in `Debug` output.
pub struct HttpSyncConfig {
    /// Base URL for the remote sync endpoint (for example `https://sync.example/dav`).
    pub base_url: String,
    /// Permit plaintext `http://` only when the target host is loopback.
    pub allow_loopback_http: bool,
    /// Timeout applied to connect, read, and write socket operations.
    pub timeout: Duration,
    /// Maximum response body size accepted in bytes.
    pub max_response_bytes: usize,
    /// Optional bearer token sent as `Authorization: Bearer <token>`.
    pub bearer_token: Option<Zeroizing<String>>,
    /// Optional basic authentication credentials `(username, password)`.
    pub basic_auth: Option<(String, Zeroizing<String>)>,
}

impl Default for HttpSyncConfig {
    fn default() -> Self {
        Self {
            base_url: String::new(),
            allow_loopback_http: false,
            timeout: Duration::from_secs(DEFAULT_TIMEOUT_SECS),
            max_response_bytes: DEFAULT_MAX_RESPONSE_BYTES,
            bearer_token: None,
            basic_auth: None,
        }
    }
}

impl fmt::Debug for HttpSyncConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpSyncConfig")
            .field("base_url", &self.base_url)
            .field("allow_loopback_http", &self.allow_loopback_http)
            .field("timeout", &self.timeout)
            .field("max_response_bytes", &self.max_response_bytes)
            .field(
                "bearer_token",
                &self.bearer_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field(
                "basic_auth",
                &self
                    .basic_auth
                    .as_ref()
                    .map(|(user, _)| (user, "[REDACTED]")),
            )
            .finish()
    }
}

impl HttpSyncConfig {
    /// Creates a config targeting `base_url` with safe TLS-only defaults.
    pub fn new(base_url: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into(),
            ..Self::default()
        }
    }

    /// Sets whether plaintext `http://` is allowed for loopback hosts.
    pub fn with_allow_loopback_http(mut self, allow: bool) -> Self {
        self.allow_loopback_http = allow;
        self
    }

    /// Sets the socket connect, read, and write timeout.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Sets the maximum response body size in bytes.
    pub fn with_max_response_bytes(mut self, max_bytes: usize) -> Self {
        self.max_response_bytes = max_bytes;
        self
    }

    /// Configures a bearer authentication token.
    pub fn with_bearer_token(mut self, token: impl Into<String>) -> Self {
        self.bearer_token = Some(Zeroizing::new(token.into()));
        self
    }

    /// Configures HTTP Basic authentication credentials.
    pub fn with_basic_auth(
        mut self,
        username: impl Into<String>,
        password: impl Into<String>,
    ) -> Self {
        self.basic_auth = Some((username.into(), Zeroizing::new(password.into())));
        self
    }
}

/// Decoded HTTP/1.1 response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    /// Numeric HTTP status code.
    pub status: u16,
    /// Lowercased response header `(name, value)` pairs.
    pub headers: Vec<(String, String)>,
    /// Raw decoded response body bytes.
    pub body: Vec<u8>,
}

impl HttpResponse {
    /// Returns the first header value matching `name` (ASCII case-insensitive).
    pub fn header(&self, name: &str) -> Option<&str> {
        let target = name.to_ascii_lowercase();
        self.headers
            .iter()
            .find(|(k, _)| k == &target)
            .map(|(_, v)| v.as_str())
    }
}

/// Synchronous HTTP/1.1 client for sync storage backends.
pub(crate) struct HttpSyncClient {
    base_url: Url,
    host: String,
    port: u16,
    use_tls: bool,
    timeout: Duration,
    max_response_bytes: usize,
    auth_header: Option<Zeroizing<String>>,
    tls_config: Option<Arc<ClientConfig>>,
}

impl HttpSyncClient {
    /// Validates `config` and constructs a reusable HTTP(S) client.
    pub(crate) fn new(config: HttpSyncConfig) -> Result<Self, SyncError> {
        let base_url = Url::parse(&config.base_url)
            .map_err(|err| backend_err(format!("invalid base URL: {err}")))?;
        let use_tls = validate_scheme_and_host(&base_url, config.allow_loopback_http)?;
        let host = base_url
            .host_str()
            .ok_or_else(|| backend_err("base URL is missing a host"))?
            .to_owned();
        let port = base_url
            .port_or_known_default()
            .ok_or_else(|| backend_err("base URL is missing a port"))?;
        let auth_header = build_auth_header(&config)?;
        let tls_config = if use_tls {
            Some(build_tls_config()?)
        } else {
            None
        };
        Ok(Self {
            base_url,
            host,
            port,
            use_tls,
            timeout: config.timeout,
            max_response_bytes: config.max_response_bytes,
            auth_header,
            tls_config,
        })
    }

    /// Executes an HTTP/1.1 request relative to the configured base URL.
    pub(crate) fn request(
        &self,
        method: &str,
        relative_path: &str,
        headers: &[(&str, &str)],
        body: Option<&[u8]>,
    ) -> Result<HttpResponse, SyncError> {
        let target = join_request_path(&self.base_url, relative_path);
        let req_bytes = self.build_request_bytes(method, &target, headers, body)?;
        let tcp = self.connect_tcp()?;

        if self.use_tls {
            let tls_config = self
                .tls_config
                .as_ref()
                .ok_or_else(|| backend_err("missing TLS configuration"))?;
            let server_name = make_server_name(&self.host)?;
            let conn = ClientConnection::new(Arc::clone(tls_config), server_name)
                .map_err(|err| backend_err(format!("TLS handshake init failed: {err}")))?;
            let mut stream = StreamOwned::new(conn, tcp);
            write_all_and_read_response(&mut stream, method, &req_bytes, self.max_response_bytes)
        } else {
            let mut stream = tcp;
            write_all_and_read_response(&mut stream, method, &req_bytes, self.max_response_bytes)
        }
    }

    fn connect_tcp(&self) -> Result<TcpStream, SyncError> {
        let clean_host = self.host.trim_start_matches('[').trim_end_matches(']');
        let addrs = (clean_host, self.port)
            .to_socket_addrs()
            .map_err(|err| backend_err(format!("DNS resolution failed for {clean_host}: {err}")))?;
        let mut last_err = None;
        for addr in addrs {
            if !self.use_tls && !addr.ip().is_loopback() {
                return Err(backend_err(format!(
                    "plaintext http:// resolved to non-loopback address {}",
                    addr.ip()
                )));
            }
            match TcpStream::connect_timeout(&addr, self.timeout) {
                Ok(stream) => {
                    stream
                        .set_read_timeout(Some(self.timeout))
                        .map_err(|err| backend_err(format!("failed to set read timeout: {err}")))?;
                    stream
                        .set_write_timeout(Some(self.timeout))
                        .map_err(|err| {
                            backend_err(format!("failed to set write timeout: {err}"))
                        })?;
                    return Ok(stream);
                }
                Err(err) => last_err = Some(err),
            }
        }
        let detail = last_err.map_or_else(|| "no resolved addresses".to_owned(), |e| e.to_string());
        Err(backend_err(format!(
            "TCP connect failed for {}:{}: {detail}",
            self.host, self.port
        )))
    }

    fn build_request_bytes(
        &self,
        method: &str,
        target: &str,
        headers: &[(&str, &str)],
        body: Option<&[u8]>,
    ) -> Result<Zeroizing<Vec<u8>>, SyncError> {
        validate_no_header_ctl("HTTP method", method)?;
        validate_no_header_ctl("HTTP request target", target)?;
        let host_header = format_host_header(&self.host, self.port, self.use_tls);
        let mut out = Zeroizing::new(Vec::with_capacity(256 + body.map_or(0, <[u8]>::len)));
        out.extend_from_slice(format!("{method} {target} HTTP/1.1\r\n").as_bytes());
        out.extend_from_slice(format!("Host: {host_header}\r\n").as_bytes());
        out.extend_from_slice(b"Connection: close\r\n");
        if let Some(auth) = &self.auth_header {
            out.extend_from_slice(b"Authorization: ");
            out.extend_from_slice(auth.as_bytes());
            out.extend_from_slice(b"\r\n");
        }
        for (name, value) in headers {
            validate_no_header_ctl("HTTP header name", name)?;
            validate_no_header_ctl("HTTP header value", value)?;
            out.extend_from_slice(format!("{name}: {value}\r\n").as_bytes());
        }
        if let Some(payload) = body {
            out.extend_from_slice(format!("Content-Length: {}\r\n", payload.len()).as_bytes());
            out.extend_from_slice(b"\r\n");
            out.extend_from_slice(payload);
        } else {
            out.extend_from_slice(b"\r\n");
        }
        Ok(out)
    }
}

fn validate_scheme_and_host(url: &Url, allow_loopback_http: bool) -> Result<bool, SyncError> {
    match url.scheme() {
        "https" => Ok(true),
        "http" => {
            if !allow_loopback_http {
                return Err(backend_err(
                    "plaintext http:// is forbidden unless allow_loopback_http is enabled for a loopback host",
                ));
            }
            if !is_loopback_host(url) {
                return Err(backend_err(
                    "plaintext http:// is permitted only for loopback hosts (127.0.0.1, ::1, localhost)",
                ));
            }
            Ok(false)
        }
        other => Err(backend_err(format!(
            "unsupported sync URL scheme `{other}`"
        ))),
    }
}

fn is_loopback_host(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

fn build_tls_config() -> Result<Arc<ClientConfig>, SyncError> {
    static DEFAULT_TLS_CONFIG: OnceLock<Arc<ClientConfig>> = OnceLock::new();
    if let Some(cfg) = DEFAULT_TLS_CONFIG.get() {
        return Ok(Arc::clone(cfg));
    }
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let builder = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|err| backend_err(format!("TLS config error: {err}")))?;
    let built = Arc::new(builder.with_root_certificates(roots).with_no_client_auth());
    Ok(Arc::clone(DEFAULT_TLS_CONFIG.get_or_init(|| built)))
}

fn make_server_name(host: &str) -> Result<ServerName<'static>, SyncError> {
    let stripped = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = stripped.parse::<IpAddr>() {
        return Ok(ServerName::IpAddress(ip.into()));
    }
    ServerName::try_from(stripped.to_owned())
        .map_err(|err| backend_err(format!("invalid TLS server name `{stripped}`: {err}")))
}

fn validate_no_header_ctl(label: &str, value: &str) -> Result<(), SyncError> {
    if value.bytes().any(|b| matches!(b, b'\r' | b'\n' | b'\0')) {
        return Err(backend_err(format!(
            "{label} contains forbidden control character"
        )));
    }
    Ok(())
}

fn build_auth_header(config: &HttpSyncConfig) -> Result<Option<Zeroizing<String>>, SyncError> {
    if let Some(token) = &config.bearer_token {
        validate_no_header_ctl("bearer token", token.as_str())?;
        return Ok(Some(Zeroizing::new(format!("Bearer {}", token.as_str()))));
    }
    if let Some((user, pass)) = &config.basic_auth {
        validate_no_header_ctl("basic auth username", user)?;
        validate_no_header_ctl("basic auth password", pass.as_str())?;
        let creds = Zeroizing::new(format!("{user}:{}", pass.as_str()));
        let encoded = Zeroizing::new(encode_base64(creds.as_bytes()));
        return Ok(Some(Zeroizing::new(format!("Basic {}", encoded.as_str()))));
    }
    Ok(None)
}

fn format_host_header(host: &str, port: u16, use_tls: bool) -> String {
    let default_port = if use_tls { 443 } else { 80 };
    if port == default_port {
        host.to_owned()
    } else {
        format!("{host}:{port}")
    }
}

fn join_request_path(base_url: &Url, relative_path: &str) -> String {
    let base = base_url.path().trim_end_matches('/');
    let rel = if relative_path.starts_with('/') {
        relative_path
    } else {
        ""
    };
    if rel.is_empty() && !relative_path.is_empty() {
        format!("{base}/{relative_path}")
    } else if base.is_empty() && rel.is_empty() {
        "/".to_owned()
    } else {
        format!("{base}{rel}")
    }
}

fn write_all_and_read_response<S: Read + Write>(
    stream: &mut S,
    method: &str,
    request_bytes: &[u8],
    max_response_bytes: usize,
) -> Result<HttpResponse, SyncError> {
    stream
        .write_all(request_bytes)
        .map_err(|err| backend_err(format!("HTTP write failed: {err}")))?;
    stream
        .flush()
        .map_err(|err| backend_err(format!("HTTP flush failed: {err}")))?;

    let mut reader = BufReader::new(stream);
    let (status, headers) = read_status_and_headers(&mut reader)?;
    let body = if method.eq_ignore_ascii_case("HEAD")
        || (100..200).contains(&status)
        || status == 204
        || status == 304
    {
        Vec::new()
    } else {
        read_body(&mut reader, &headers, max_response_bytes)?
    };
    Ok(HttpResponse {
        status,
        headers,
        body,
    })
}

fn read_status_and_headers<R: BufRead>(
    reader: &mut R,
) -> Result<(u16, Vec<(String, String)>), SyncError> {
    let mut total_bytes = 0usize;
    let status_line = read_bounded_line(reader, &mut total_bytes)?;
    let status = parse_status_code(&status_line)?;

    let mut headers = Vec::new();
    for _ in 0..MAX_HEADER_LINES {
        let line = read_bounded_line(reader, &mut total_bytes)?;
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            return Ok((status, headers));
        }
        let (name, value) = trimmed
            .split_once(':')
            .ok_or_else(|| backend_err("malformed HTTP response header"))?;
        headers.push((name.trim().to_ascii_lowercase(), value.trim().to_owned()));
    }
    Err(backend_err("HTTP response exceeded maximum header count"))
}

fn read_bounded_line<R: BufRead>(
    reader: &mut R,
    total_bytes: &mut usize,
) -> Result<String, SyncError> {
    let mut line = String::new();
    let read = reader
        .read_line(&mut line)
        .map_err(|err| backend_err(format!("HTTP header read failed: {err}")))?;
    if read == 0 {
        return Err(backend_err(
            "unexpected EOF while reading HTTP response headers",
        ));
    }
    *total_bytes = total_bytes.saturating_add(read);
    if *total_bytes > MAX_HEADER_BYTES {
        return Err(backend_err("HTTP response headers exceeded size limit"));
    }
    Ok(line)
}

fn parse_status_code(line: &str) -> Result<u16, SyncError> {
    let mut parts = line.split_whitespace();
    let version = parts
        .next()
        .ok_or_else(|| backend_err("empty HTTP status line"))?;
    if !version.starts_with("HTTP/1.") {
        return Err(backend_err(format!("unsupported HTTP version `{version}`")));
    }
    let code_str = parts
        .next()
        .ok_or_else(|| backend_err("missing HTTP status code"))?;
    code_str
        .parse::<u16>()
        .map_err(|_| backend_err(format!("invalid HTTP status code `{code_str}`")))
}

fn read_body<R: BufRead>(
    reader: &mut R,
    headers: &[(String, String)],
    max_response_bytes: usize,
) -> Result<Vec<u8>, SyncError> {
    let is_chunked = headers.iter().any(|(name, value)| {
        name == "transfer-encoding" && value.to_ascii_lowercase().contains("chunked")
    });
    if is_chunked {
        return read_chunked_body(reader, max_response_bytes);
    }
    if let Some((_, len_str)) = headers.iter().find(|(name, _)| name == "content-length") {
        let len = len_str
            .parse::<usize>()
            .map_err(|_| backend_err(format!("invalid Content-Length `{len_str}`")))?;
        if len > max_response_bytes {
            return Err(backend_err(format!(
                "HTTP response body length {len} exceeds limit {max_response_bytes}"
            )));
        }
        let mut buf = vec![0u8; len];
        reader
            .read_exact(&mut buf)
            .map_err(|err| backend_err(format!("HTTP body read failed: {err}")))?;
        return Ok(buf);
    }
    read_to_eof_bounded(reader, max_response_bytes)
}

fn read_chunked_body<R: BufRead>(
    reader: &mut R,
    max_response_bytes: usize,
) -> Result<Vec<u8>, SyncError> {
    let mut body = Vec::new();
    let mut header_bytes = 0usize;
    loop {
        let size_line = read_bounded_line(reader, &mut header_bytes)?;
        let size_token = size_line
            .trim_end_matches(['\r', '\n'])
            .split(';')
            .next()
            .unwrap_or("")
            .trim();
        let chunk_len = usize::from_str_radix(size_token, 16)
            .map_err(|_| backend_err(format!("invalid chunk size `{size_token}`")))?;
        if chunk_len == 0 {
            return Ok(body);
        }
        if body.len().saturating_add(chunk_len) > max_response_bytes {
            return Err(backend_err("chunked HTTP response exceeded size limit"));
        }
        let start = body.len();
        body.resize(start + chunk_len, 0);
        reader
            .read_exact(&mut body[start..])
            .map_err(|err| backend_err(format!("failed reading chunk payload: {err}")))?;
        let mut crlf = [0u8; 2];
        reader
            .read_exact(&mut crlf)
            .map_err(|err| backend_err(format!("failed reading chunk terminator: {err}")))?;
        if crlf != *b"\r\n" {
            return Err(backend_err("malformed chunk terminator: expected CRLF"));
        }
    }
}

fn read_to_eof_bounded<R: Read>(
    reader: &mut R,
    max_response_bytes: usize,
) -> Result<Vec<u8>, SyncError> {
    let mut body = Vec::new();
    let limit = u64::try_from(max_response_bytes)
        .unwrap_or(u64::MAX)
        .saturating_add(1);
    reader
        .take(limit)
        .read_to_end(&mut body)
        .map_err(|err| backend_err(format!("HTTP EOF body read failed: {err}")))?;
    if body.len() > max_response_bytes {
        return Err(backend_err(format!(
            "HTTP response body exceeded limit {max_response_bytes}"
        )));
    }
    Ok(body)
}

fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 {
            u32::from(chunk[1])
        } else {
            0
        };
        let b2 = if chunk.len() > 2 {
            u32::from(chunk[2])
        } else {
            0
        };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(char::from(TABLE[((triple >> 18) & 0x3f) as usize]));
        out.push(char::from(TABLE[((triple >> 12) & 0x3f) as usize]));
        if chunk.len() > 1 {
            out.push(char::from(TABLE[((triple >> 6) & 0x3f) as usize]));
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(char::from(TABLE[(triple & 0x3f) as usize]));
        } else {
            out.push('=');
        }
    }
    out
}

fn backend_err(message: impl Into<String>) -> SyncError {
    SyncError::Backend {
        message: message.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_control_chars_in_credentials_and_request_parts() {
        let bad_bearer = HttpSyncConfig::new("https://sync.example/dav")
            .with_bearer_token("tok\r\nX-Injected: 1");
        assert!(HttpSyncClient::new(bad_bearer).is_err());

        let bad_basic =
            HttpSyncConfig::new("https://sync.example/dav").with_basic_auth("user\0", "pass");
        assert!(HttpSyncClient::new(bad_basic).is_err());

        let client = HttpSyncClient::new(
            HttpSyncConfig::new("http://127.0.0.1:8080/dav").with_allow_loopback_http(true),
        )
        .expect("client");
        assert!(
            client
                .build_request_bytes("GET\r\n", "/", &[], None)
                .is_err()
        );
        assert!(
            client
                .build_request_bytes("GET", "/a\nb", &[], None)
                .is_err()
        );
        assert!(
            client
                .build_request_bytes("GET", "/", &[("X-Bad\r", "v")], None)
                .is_err()
        );
        assert!(
            client
                .build_request_bytes("GET", "/", &[("X-Ok", "v\0")], None)
                .is_err()
        );
    }

    #[test]
    fn chunked_body_rejects_non_crlf_terminator() {
        let mut reader = BufReader::new(&b"5\r\nhelloXX0\r\n\r\n"[..]);
        assert!(read_chunked_body(&mut reader, 1024).is_err());

        let mut ok_reader = BufReader::new(&b"5\r\nhello\r\n0\r\n\r\n"[..]);
        let body = read_chunked_body(&mut ok_reader, 1024).expect("valid chunked body");
        assert_eq!(body, b"hello");
    }
}
