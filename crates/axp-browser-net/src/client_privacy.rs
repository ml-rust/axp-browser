//! Pre-resolve and post-response privacy hooks wired into [`crate::NetworkClient`].

use std::sync::{Arc, Mutex, PoisonError};

use axp_browser_proto::ShieldMode;
use http::Method;
use url::Url;

use crate::cookies::{ClearSiteDataDirective, CookieJar, parse_clear_site_data, schemeful_site};
use crate::cors::{CorsRequest, CorsResponseHeaders, evaluate_cors};
use crate::error::NetError;
use crate::filter::{FilterDecision, FilterEngine, FilterRequest, FilterResourceType};
use crate::hsts::HstsStore;
use crate::tracking::strip_tracking_params;

const BODY_HEADERS: &[&str] = &[
    "content-length",
    "content-type",
    "content-encoding",
    "content-language",
    "content-location",
    "transfer-encoding",
];

pub(crate) fn apply_pre_resolve_privacy(
    raw_url: &str,
    top_site: Option<&str>,
    shield_mode: ShieldMode,
    filter_engine: Option<&FilterEngine>,
    hsts_store: Option<&Arc<Mutex<HstsStore>>>,
) -> Result<String, NetError> {
    let Ok(mut url) = Url::parse(raw_url) else {
        return Ok(raw_url.to_owned());
    };
    if !matches!(url.scheme(), "http" | "https") {
        return Ok(raw_url.to_owned());
    }

    let _ = strip_tracking_params(&mut url, top_site, shield_mode);

    if let Some(engine) = filter_engine
        && !engine.is_empty()
    {
        let is_third_party = is_third_party_request(&url, top_site);
        let req = FilterRequest {
            url: &url,
            top_site,
            initiator_origin: top_site,
            resource_type: FilterResourceType::Document,
            is_third_party,
        };
        if let FilterDecision::Block { rule } = engine.check(&req, shield_mode) {
            return Err(NetError::BlockedByFilter {
                url: url.to_string(),
                rule,
            });
        }
    }

    if let Some(store) = hsts_store {
        let guard = store.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = guard.upgrade_if_required(&mut url);
    }

    Ok(url.into())
}

pub(crate) fn is_hsts_host(hsts_store: Option<&Arc<Mutex<HstsStore>>>, host: &str) -> bool {
    let Some(store) = hsts_store else {
        return false;
    };
    store
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .is_hsts_host(host)
}

pub(crate) fn apply_post_response_privacy(
    is_tls: bool,
    host: &str,
    origin: &str,
    resp_headers: &[(String, String)],
    cookie_context: Option<&(String, String)>,
    cookie_jar: Option<&Arc<Mutex<CookieJar>>>,
    hsts_store: Option<&Arc<Mutex<HstsStore>>>,
) -> Option<ClearSiteDataDirective> {
    if !is_tls {
        return None;
    }

    if let Some(store) = hsts_store
        && let Some(hsts_val) = find_header_value(resp_headers, "strict-transport-security")
    {
        let mut guard = store.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = guard.record_header(host, hsts_val);
    }

    let mut directive = ClearSiteDataDirective::default();
    let mut saw_header = false;
    for (name, value) in resp_headers {
        if name.eq_ignore_ascii_case("clear-site-data") {
            saw_header = true;
            let parsed = parse_clear_site_data(value);
            directive.cookies |= parsed.cookies;
            directive.storage |= parsed.storage;
            directive.cache |= parsed.cache;
        }
    }
    if !saw_header || directive.is_empty() {
        return None;
    }

    if directive.cookies
        && let (Some(jar), Some((profile_id, _))) = (cookie_jar, cookie_context)
    {
        let mut guard = jar.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = guard.clear_origin(profile_id, origin);
    }

    Some(directive)
}

pub(crate) fn find_header_value<'a>(
    headers: &'a [(String, String)],
    target_name: &str,
) -> Option<&'a str> {
    headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(target_name))
        .map(|(_, value)| value.as_str())
}

pub(crate) fn apply_cors_set_cookie_policy(
    cors_request_origin: Option<&str>,
    scheme: &str,
    host_header: &str,
    method: &Method,
    request_headers: &[(String, String)],
    has_cookie_context: bool,
    resp_headers: &mut Vec<(String, String)>,
) -> bool {
    let Some(req_origin) = cors_request_origin else {
        return false;
    };
    let credentials_include = has_cookie_context
        || request_headers.iter().any(|(name, _)| {
            name.eq_ignore_ascii_case("cookie") || name.eq_ignore_ascii_case("authorization")
        });
    let cors_req = CorsRequest {
        request_origin: req_origin.to_owned(),
        target_origin: format!("{scheme}://{host_header}"),
        method: method.as_str().to_owned(),
        credentials_include,
        request_headers: request_headers.iter().map(|(k, _)| k.clone()).collect(),
        is_preflight: false,
    };
    let cors_resp = parse_cors_response_headers(resp_headers);
    let decision = evaluate_cors(&cors_req, &cors_resp);
    if decision.strip_set_cookie {
        resp_headers.retain(|(name, _)| !name.eq_ignore_ascii_case("set-cookie"));
    }
    decision.strip_set_cookie
}

fn parse_cors_response_headers(headers: &[(String, String)]) -> CorsResponseHeaders {
    let allow_origin =
        find_header_value(headers, "access-control-allow-origin").map(ToOwned::to_owned);
    let allow_credentials = find_header_value(headers, "access-control-allow-credentials")
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("true"));
    CorsResponseHeaders {
        allow_origin,
        allow_credentials,
        allow_methods: split_header_list(headers, "access-control-allow-methods"),
        allow_headers: split_header_list(headers, "access-control-allow-headers"),
        vary: split_header_list(headers, "vary"),
    }
}

fn split_header_list(headers: &[(String, String)], target_name: &str) -> Vec<String> {
    headers
        .iter()
        .filter(|(name, _)| name.eq_ignore_ascii_case(target_name))
        .flat_map(|(_, value)| value.split(','))
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

pub(crate) fn apply_redirect_method_rewrite(
    status: u16,
    method: &mut Method,
    body: &mut Option<Vec<u8>>,
    headers: &mut Vec<(String, String)>,
) {
    let should_drop_body = match status {
        303 => *method != Method::GET && *method != Method::HEAD,
        301 | 302 => *method == Method::POST,
        _ => false,
    };
    if should_drop_body {
        *method = Method::GET;
        *body = None;
        headers.retain(|(name, _)| {
            let lower = name.to_ascii_lowercase();
            !BODY_HEADERS.contains(&lower.as_str())
        });
    }
}

fn is_third_party_request(url: &Url, top_site: Option<&str>) -> bool {
    let Some(site_raw) = top_site else {
        return false;
    };
    let site_norm = if Url::parse(site_raw).is_ok() {
        schemeful_site(site_raw)
    } else {
        let host = site_raw.trim().trim_end_matches('.').to_ascii_lowercase();
        schemeful_site(&format!("{}://{host}", url.scheme()))
    };
    let target_site = schemeful_site(url.as_str());
    !site_norm.is_empty() && target_site != site_norm
}
