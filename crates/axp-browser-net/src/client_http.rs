//! HTTP target URL parsing and request construction helpers for [`crate::NetworkClient`].

use bytes::Bytes;
use http::header::{HeaderName, HeaderValue};
use http::{Method, Request, header};
use http_body_util::Full;
use url::{Host, Url};

use crate::content_encoding::DEFAULT_ACCEPT_ENCODING;
use crate::error::NetError;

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
    default_user_agent: &str,
    is_http2: bool,
) -> Result<Request<Full<Bytes>>, NetError> {
    let uri = if is_http2 {
        target.h2_uri.as_str()
    } else {
        target.path_and_query.as_str()
    };
    let mut builder = Request::builder().method(method.clone()).uri(uri);
    if !is_http2 {
        builder = builder
            .header(header::HOST, &target.host_header)
            .header(header::CONNECTION, "close");
    }

    let mut has_user_agent = false;
    let mut has_accept_encoding = false;
    for (name, value) in headers {
        let lower = name.to_ascii_lowercase();
        if lower == "host" || lower == "connection" {
            continue;
        }
        if lower == "user-agent" {
            has_user_agent = true;
        } else if lower == "accept-encoding" {
            has_accept_encoding = true;
        }
        let header_name = HeaderName::from_bytes(name.as_bytes())
            .map_err(|err| NetError::Http(format!("invalid header name `{name}`: {err}")))?;
        let header_value = HeaderValue::from_str(value)
            .map_err(|err| NetError::Http(format!("invalid header value for `{name}`: {err}")))?;
        builder = builder.header(header_name, header_value);
    }
    if !has_user_agent {
        builder = builder.header(header::USER_AGENT, default_user_agent);
    }
    if !has_accept_encoding {
        builder = builder.header(header::ACCEPT_ENCODING, DEFAULT_ACCEPT_ENCODING);
    }

    let payload = body.map(Bytes::copy_from_slice).unwrap_or_default();
    builder
        .body(Full::new(payload))
        .map_err(|err| NetError::Http(format!("failed to build request: {err}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::DEFAULT_USER_AGENT;

    #[test]
    fn h2_request_uri_strips_fragment() -> Result<(), NetError> {
        let target = parse_target_url("https://example.test/docs/page?q=1#section-2")?;
        let req = build_request(&target, &Method::GET, &[], None, DEFAULT_USER_AGENT, true)?;
        assert_eq!(req.uri().to_string(), "https://example.test/docs/page?q=1");
        assert!(!req.uri().to_string().contains('#'));

        let h1_req = build_request(&target, &Method::GET, &[], None, DEFAULT_USER_AGENT, false)?;
        assert_eq!(h1_req.uri().to_string(), "/docs/page?q=1");
        assert_eq!(
            h1_req
                .headers()
                .get(header::ACCEPT_ENCODING)
                .and_then(|v| v.to_str().ok()),
            Some(DEFAULT_ACCEPT_ENCODING)
        );

        let custom = vec![("Accept-Encoding".to_owned(), "identity".to_owned())];
        let override_req = build_request(
            &target,
            &Method::GET,
            &custom,
            None,
            DEFAULT_USER_AGENT,
            false,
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
}
