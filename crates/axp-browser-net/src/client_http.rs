//! HTTP target URL parsing and request construction helpers for [`crate::NetworkClient`].

use bytes::{Bytes, BytesMut};
use http::header::{HeaderName, HeaderValue};
use http::{HeaderMap, Method, Request, header};
use http_body_util::{BodyExt, Full};
use hyper::client::conn::{http1, http2};
use hyper_util::rt::{TokioExecutor, TokioIo};
use tokio::io::{AsyncRead, AsyncWrite};
use url::{Host, Url};

use crate::client_types::DEFAULT_USER_AGENT;
use crate::content_encoding::DEFAULT_ACCEPT_ENCODING;
use crate::error::NetError;

pub(crate) const BROWSER_USER_AGENT: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
pub(crate) const BROWSER_ACCEPT: &str =
    "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,*/*;q=0.8";
pub(crate) const BROWSER_ACCEPT_LANGUAGE: &str = "en-US,en;q=0.9";
pub(crate) const BROWSER_SEC_CH_UA: &str = "\"Chromium\";v=\"131\", \"Not_A Brand\";v=\"24\"";
pub(crate) const BROWSER_SEC_CH_UA_MOBILE: &str = "?0";
pub(crate) const BROWSER_SEC_CH_UA_PLATFORM: &str = "\"Linux\"";
pub(crate) const BROWSER_SEC_FETCH_DEST: &str = "document";
pub(crate) const BROWSER_SEC_FETCH_MODE: &str = "navigate";
pub(crate) const BROWSER_SEC_FETCH_SITE: &str = "none";
pub(crate) const BROWSER_SEC_FETCH_USER: &str = "?1";
pub(crate) const BROWSER_UPGRADE_INSECURE_REQUESTS: &str = "1";

#[derive(Debug, Clone, Copy)]
pub(crate) struct RequestOptions<'a> {
    pub(crate) default_user_agent: &'a str,
    pub(crate) is_http2: bool,
    pub(crate) browser_headers: bool,
    pub(crate) use_absolute_uri: bool,
}

#[derive(Debug, Default)]
struct PresentHeaders {
    user_agent: bool,
    accept: bool,
    accept_language: bool,
    accept_encoding: bool,
    sec_ch_ua: bool,
    sec_ch_ua_mobile: bool,
    sec_ch_ua_platform: bool,
    sec_fetch_dest: bool,
    sec_fetch_mode: bool,
    sec_fetch_site: bool,
    sec_fetch_user: bool,
    upgrade_insecure_requests: bool,
}

impl PresentHeaders {
    fn record(&mut self, lower_name: &str) {
        match lower_name {
            "user-agent" => self.user_agent = true,
            "accept" => self.accept = true,
            "accept-language" => self.accept_language = true,
            "accept-encoding" => self.accept_encoding = true,
            "sec-ch-ua" => self.sec_ch_ua = true,
            "sec-ch-ua-mobile" => self.sec_ch_ua_mobile = true,
            "sec-ch-ua-platform" => self.sec_ch_ua_platform = true,
            "sec-fetch-dest" => self.sec_fetch_dest = true,
            "sec-fetch-mode" => self.sec_fetch_mode = true,
            "sec-fetch-site" => self.sec_fetch_site = true,
            "sec-fetch-user" => self.sec_fetch_user = true,
            "upgrade-insecure-requests" => self.upgrade_insecure_requests = true,
            _ => {}
        }
    }
}

pub(crate) struct TargetUrl {
    pub(crate) url: Url,
    pub(crate) h2_uri: String,
    pub(crate) is_tls: bool,
    pub(crate) host: String,
    pub(crate) host_header: String,
    pub(crate) port: u16,
    pub(crate) path_and_query: String,
    pub(crate) origin: String,
}

pub(crate) fn parse_target_url(raw_url: &str) -> Result<TargetUrl, NetError> {
    let url = Url::parse(raw_url).map_err(|err| NetError::InvalidUrl {
        url: raw_url.to_owned(),
        reason: err.to_string(),
    })?;
    let is_tls = match url.scheme() {
        "http" => false,
        "https" => true,
        other => {
            return Err(NetError::InvalidUrl {
                url: raw_url.to_owned(),
                reason: format!("unsupported scheme `{other}`"),
            });
        }
    };
    let port = url
        .port_or_known_default()
        .ok_or_else(|| NetError::InvalidUrl {
            url: raw_url.to_owned(),
            reason: "missing port".to_owned(),
        })?;
    let (host, origin_host) = match url.host() {
        Some(Host::Domain(domain)) => {
            let lower = domain.to_ascii_lowercase();
            (lower.clone(), lower)
        }
        Some(Host::Ipv4(v4)) => {
            let s = v4.to_string();
            (s.clone(), s)
        }
        Some(Host::Ipv6(v6)) => (v6.to_string(), format!("[{v6}]")),
        None => {
            return Err(NetError::InvalidUrl {
                url: raw_url.to_owned(),
                reason: "missing host".to_owned(),
            });
        }
    };
    let default_port = if is_tls { 443 } else { 80 };
    let host_header = if port == default_port {
        origin_host.clone()
    } else {
        format!("{origin_host}:{port}")
    };
    let origin = format!("{}://{origin_host}:{port}", url.scheme());

    let mut path_and_query = url.path().to_owned();
    if path_and_query.is_empty() {
        path_and_query.push('/');
    }
    if let Some(query) = url.query() {
        path_and_query.push('?');
        path_and_query.push_str(query);
    }

    let mut h2_url = url.clone();
    h2_url.set_fragment(None);
    let h2_uri: String = h2_url.into();

    Ok(TargetUrl {
        url,
        h2_uri,
        is_tls,
        host,
        host_header,
        port,
        path_and_query,
        origin,
    })
}

pub(crate) fn build_request(
    target: &TargetUrl,
    method: &Method,
    headers: &[(String, String)],
    body: Option<&[u8]>,
    opts: RequestOptions<'_>,
) -> Result<Request<Full<Bytes>>, NetError> {
    let uri = if opts.is_http2 || opts.use_absolute_uri {
        target.h2_uri.as_str()
    } else {
        target.path_and_query.as_str()
    };
    let mut builder = Request::builder().method(method.clone()).uri(uri);
    if !opts.is_http2 {
        builder = builder
            .header(header::HOST, &target.host_header)
            .header(header::CONNECTION, "close");
    }

    let mut present = PresentHeaders::default();
    for (name, value) in headers {
        let lower = name.to_ascii_lowercase();
        if lower == "host" || lower == "connection" {
            continue;
        }
        present.record(&lower);
        let header_name = HeaderName::from_bytes(name.as_bytes())
            .map_err(|err| NetError::Http(format!("invalid header name `{name}`: {err}")))?;
        let header_value = if lower == "cookie" {
            let Some(val) = build_cookie_header_value(value) else {
                continue;
            };
            val
        } else {
            HeaderValue::from_str(value).map_err(|err| {
                NetError::Http(format!("invalid header value for `{name}`: {err}"))
            })?
        };
        builder = builder.header(header_name, header_value);
    }

    if !present.user_agent {
        let ua = if opts.browser_headers && opts.default_user_agent == DEFAULT_USER_AGENT {
            BROWSER_USER_AGENT
        } else {
            opts.default_user_agent
        };
        builder = builder.header(header::USER_AGENT, ua);
    }
    if opts.browser_headers {
        builder = append_browser_defaults(builder, &present);
    }
    if !present.accept_encoding {
        builder = builder.header(header::ACCEPT_ENCODING, DEFAULT_ACCEPT_ENCODING);
    }

    let payload = body.map(Bytes::copy_from_slice).unwrap_or_default();
    builder
        .body(Full::new(payload))
        .map_err(|err| NetError::Http(format!("failed to build request: {err}")))
}

fn append_browser_defaults(
    mut builder: http::request::Builder,
    present: &PresentHeaders,
) -> http::request::Builder {
    if !present.accept {
        builder = builder.header(header::ACCEPT, BROWSER_ACCEPT);
    }
    if !present.accept_language {
        builder = builder.header(header::ACCEPT_LANGUAGE, BROWSER_ACCEPT_LANGUAGE);
    }
    if !present.sec_ch_ua {
        builder = builder.header("sec-ch-ua", BROWSER_SEC_CH_UA);
    }
    if !present.sec_ch_ua_mobile {
        builder = builder.header("sec-ch-ua-mobile", BROWSER_SEC_CH_UA_MOBILE);
    }
    if !present.sec_ch_ua_platform {
        builder = builder.header("sec-ch-ua-platform", BROWSER_SEC_CH_UA_PLATFORM);
    }
    if !present.sec_fetch_dest {
        builder = builder.header("sec-fetch-dest", BROWSER_SEC_FETCH_DEST);
    }
    if !present.sec_fetch_mode {
        builder = builder.header("sec-fetch-mode", BROWSER_SEC_FETCH_MODE);
    }
    if !present.sec_fetch_site {
        builder = builder.header("sec-fetch-site", BROWSER_SEC_FETCH_SITE);
    }
    if !present.sec_fetch_user {
        builder = builder.header("sec-fetch-user", BROWSER_SEC_FETCH_USER);
    }
    if !present.upgrade_insecure_requests {
        builder = builder.header(
            "upgrade-insecure-requests",
            BROWSER_UPGRADE_INSECURE_REQUESTS,
        );
    }
    builder
}

pub(crate) async fn send_http1<S>(
    stream: S,
    request: Request<Full<Bytes>>,
    max_body_bytes: usize,
) -> Result<(u16, Vec<(String, String)>, Vec<u8>), NetError>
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
    let body = read_bounded_body(response.into_body(), max_body_bytes).await?;
    Ok((status, headers, body))
}

pub(crate) async fn send_on_h2_sender(
    sender: &mut http2::SendRequest<Full<Bytes>>,
    request: Request<Full<Bytes>>,
    max_body_bytes: usize,
) -> Result<(u16, Vec<(String, String)>, Vec<u8>), NetError> {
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
    let body = read_bounded_body(response.into_body(), max_body_bytes).await?;
    Ok((status, headers, body))
}

pub(crate) async fn send_http2<S>(
    stream: S,
    request: Request<Full<Bytes>>,
    max_body_bytes: usize,
) -> Result<
    (
        u16,
        Vec<(String, String)>,
        Vec<u8>,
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
    let (status, headers, body) = send_on_h2_sender(&mut sender, request, max_body_bytes).await?;
    Ok((status, headers, body, sender))
}

pub(crate) fn build_cookie_header_value(raw: &str) -> Option<HeaderValue> {
    if let Ok(val) = HeaderValue::from_bytes(raw.as_bytes()) {
        return Some(val);
    }
    let kept: Vec<&str> = raw
        .split("; ")
        .filter(|part| !part.is_empty() && HeaderValue::from_bytes(part.as_bytes()).is_ok())
        .collect();
    if kept.is_empty() {
        return None;
    }
    HeaderValue::from_bytes(kept.join("; ").as_bytes()).ok()
}

pub(crate) fn collect_response_headers(map: &HeaderMap) -> Vec<(String, String)> {
    map.iter()
        .filter_map(|(name, value)| {
            let lower = name.as_str();
            if let Ok(val) = std::str::from_utf8(value.as_bytes()) {
                return Some((lower.to_owned(), val.to_owned()));
            }
            if lower.eq_ignore_ascii_case("set-cookie") {
                return Some((
                    lower.to_owned(),
                    String::from_utf8_lossy(value.as_bytes()).into_owned(),
                ));
            }
            None
        })
        .collect()
}

async fn read_bounded_body(
    mut body: hyper::body::Incoming,
    max_bytes: usize,
) -> Result<Vec<u8>, NetError> {
    let mut out = BytesMut::new();
    while let Some(frame_res) = body.frame().await {
        let frame = frame_res.map_err(|err| NetError::Http(err.to_string()))?;
        if let Ok(chunk) = frame.into_data() {
            if out.len().saturating_add(chunk.len()) > max_bytes {
                return Err(NetError::ResponseTooLarge { limit: max_bytes });
            }
            out.extend_from_slice(&chunk);
        }
    }
    Ok(out.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts(
        is_http2: bool,
        browser_headers: bool,
        use_absolute_uri: bool,
    ) -> RequestOptions<'static> {
        RequestOptions {
            default_user_agent: DEFAULT_USER_AGENT,
            is_http2,
            browser_headers,
            use_absolute_uri,
        }
    }

    #[test]
    fn h2_request_uri_strips_fragment() -> Result<(), NetError> {
        let target = parse_target_url("https://example.test/docs/page?q=1#section-2")?;
        let req = build_request(&target, &Method::GET, &[], None, opts(true, false, false))?;
        assert_eq!(req.uri().to_string(), "https://example.test/docs/page?q=1");
        assert!(!req.uri().to_string().contains('#'));

        let h1_req = build_request(&target, &Method::GET, &[], None, opts(false, false, false))?;
        assert_eq!(h1_req.uri().to_string(), "/docs/page?q=1");
        assert_eq!(
            h1_req
                .headers()
                .get(header::ACCEPT_ENCODING)
                .and_then(|v| v.to_str().ok()),
            Some(DEFAULT_ACCEPT_ENCODING)
        );
        assert_eq!(
            h1_req
                .headers()
                .get(header::USER_AGENT)
                .and_then(|v| v.to_str().ok()),
            Some(DEFAULT_USER_AGENT)
        );
        assert!(h1_req.headers().get("sec-ch-ua").is_none());

        let custom = vec![("Accept-Encoding".to_owned(), "identity".to_owned())];
        let override_req = build_request(
            &target,
            &Method::GET,
            &custom,
            None,
            opts(false, false, false),
        )?;
        assert_eq!(
            override_req
                .headers()
                .get(header::ACCEPT_ENCODING)
                .and_then(|v| v.to_str().ok()),
            Some("identity")
        );
        Ok(())
    }

    #[test]
    fn browser_headers_emit_defaults() -> Result<(), NetError> {
        let target = parse_target_url("https://example.test/page")?;
        let req = build_request(&target, &Method::GET, &[], None, opts(false, true, false))?;
        assert_eq!(
            req.headers()
                .get(header::USER_AGENT)
                .and_then(|v| v.to_str().ok()),
            Some(BROWSER_USER_AGENT)
        );
        assert_eq!(
            req.headers()
                .get(header::ACCEPT)
                .and_then(|v| v.to_str().ok()),
            Some(BROWSER_ACCEPT)
        );
        assert_eq!(
            req.headers()
                .get(header::ACCEPT_LANGUAGE)
                .and_then(|v| v.to_str().ok()),
            Some(BROWSER_ACCEPT_LANGUAGE)
        );
        assert_eq!(
            req.headers().get("sec-ch-ua").and_then(|v| v.to_str().ok()),
            Some(BROWSER_SEC_CH_UA)
        );
        assert_eq!(
            req.headers()
                .get("sec-ch-ua-mobile")
                .and_then(|v| v.to_str().ok()),
            Some(BROWSER_SEC_CH_UA_MOBILE)
        );
        assert_eq!(
            req.headers()
                .get("sec-ch-ua-platform")
                .and_then(|v| v.to_str().ok()),
            Some(BROWSER_SEC_CH_UA_PLATFORM)
        );
        assert_eq!(
            req.headers()
                .get("sec-fetch-dest")
                .and_then(|v| v.to_str().ok()),
            Some(BROWSER_SEC_FETCH_DEST)
        );
        assert_eq!(
            req.headers()
                .get("sec-fetch-mode")
                .and_then(|v| v.to_str().ok()),
            Some(BROWSER_SEC_FETCH_MODE)
        );
        assert_eq!(
            req.headers()
                .get("sec-fetch-site")
                .and_then(|v| v.to_str().ok()),
            Some(BROWSER_SEC_FETCH_SITE)
        );
        assert_eq!(
            req.headers()
                .get("sec-fetch-user")
                .and_then(|v| v.to_str().ok()),
            Some(BROWSER_SEC_FETCH_USER)
        );
        assert_eq!(
            req.headers()
                .get("upgrade-insecure-requests")
                .and_then(|v| v.to_str().ok()),
            Some(BROWSER_UPGRADE_INSECURE_REQUESTS)
        );
        Ok(())
    }

    #[test]
    fn browser_headers_preserve_caller_overrides() -> Result<(), NetError> {
        let target = parse_target_url("https://example.test/page")?;
        let caller_headers = vec![
            ("User-Agent".to_owned(), "custom-agent/2.0".to_owned()),
            ("Accept".to_owned(), "application/json".to_owned()),
            ("sec-ch-ua-platform".to_owned(), "\"macOS\"".to_owned()),
            ("sec-fetch-dest".to_owned(), "empty".to_owned()),
            ("sec-fetch-mode".to_owned(), "cors".to_owned()),
        ];
        let custom_req = build_request(
            &target,
            &Method::GET,
            &caller_headers,
            None,
            opts(false, true, false),
        )?;
        assert_eq!(
            custom_req
                .headers()
                .get(header::USER_AGENT)
                .and_then(|v| v.to_str().ok()),
            Some("custom-agent/2.0")
        );
        assert_eq!(
            custom_req
                .headers()
                .get(header::ACCEPT)
                .and_then(|v| v.to_str().ok()),
            Some("application/json")
        );
        assert_eq!(
            custom_req
                .headers()
                .get("sec-ch-ua-platform")
                .and_then(|v| v.to_str().ok()),
            Some("\"macOS\"")
        );
        assert_eq!(
            custom_req
                .headers()
                .get(header::ACCEPT_LANGUAGE)
                .and_then(|v| v.to_str().ok()),
            Some(BROWSER_ACCEPT_LANGUAGE)
        );
        assert_eq!(
            custom_req
                .headers()
                .get("sec-fetch-dest")
                .and_then(|v| v.to_str().ok()),
            Some("empty")
        );
        assert_eq!(
            custom_req
                .headers()
                .get("sec-fetch-mode")
                .and_then(|v| v.to_str().ok()),
            Some("cors")
        );
        assert_eq!(
            custom_req
                .headers()
                .get("sec-fetch-site")
                .and_then(|v| v.to_str().ok()),
            Some(BROWSER_SEC_FETCH_SITE)
        );

        let custom_cfg_ua = RequestOptions {
            default_user_agent: "configured-agent/3.0",
            is_http2: false,
            browser_headers: true,
            use_absolute_uri: true,
        };
        let proxy_req = build_request(&target, &Method::GET, &[], None, custom_cfg_ua)?;
        assert_eq!(proxy_req.uri().to_string(), "https://example.test/page");
        assert_eq!(
            proxy_req
                .headers()
                .get(header::USER_AGENT)
                .and_then(|v| v.to_str().ok()),
            Some("configured-agent/3.0")
        );
        assert!(proxy_req.headers().get(header::HOST).is_some());
        Ok(())
    }

    #[test]
    fn non_ascii_cookie_header_and_set_cookie_roundtrip_and_bad_cookie_omitted()
    -> Result<(), NetError> {
        let target = parse_target_url("http://127.0.0.1:8861/cookie")?;
        let headers = vec![("Cookie".to_owned(), "g=é; e=😀; novalue".to_owned())];
        let req = build_request(
            &target,
            &Method::GET,
            &headers,
            None,
            opts(false, false, false),
        )?;
        assert_eq!(
            req.headers().get(header::COOKIE).map(HeaderValue::as_bytes),
            Some("g=é; e=😀; novalue".as_bytes())
        );

        let mixed = vec![("Cookie".to_owned(), "ok=1; bad=a\nb; keep=é".to_owned())];
        let req2 = build_request(
            &target,
            &Method::GET,
            &mixed,
            None,
            opts(false, false, false),
        )?;
        assert_eq!(
            req2.headers()
                .get(header::COOKIE)
                .map(HeaderValue::as_bytes),
            Some("ok=1; keep=é".as_bytes())
        );

        let mut resp_map = HeaderMap::new();
        resp_map.insert(
            header::SET_COOKIE,
            HeaderValue::from_bytes("srv=café; Path=/".as_bytes())
                .map_err(|err| NetError::Http(err.to_string()))?,
        );
        let collected = collect_response_headers(&resp_map);
        assert_eq!(
            collected,
            vec![("set-cookie".to_owned(), "srv=café; Path=/".to_owned())]
        );
        Ok(())
    }
}
