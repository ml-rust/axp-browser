//! Cookie-jar header helpers and redirect/decoding predicates extracted from [`super::client`].

use std::sync::PoisonError;

use http::Method;

use crate::client::NetworkClient;
use crate::client_http::TargetUrl;
use crate::client_privacy::find_header_value;
use crate::client_types::NetworkResponse;
use crate::cookies::Cookie;

impl NetworkClient {
    pub(crate) fn headers_with_jar_cookies(
        &self,
        target: &TargetUrl,
        cookie_context: Option<&(String, String)>,
        base_headers: &[(String, String)],
        is_top_level_safe_navigation: bool,
    ) -> Vec<(String, String)> {
        let mut hop_headers = base_headers.to_vec();
        let (Some(jar), Some((profile_id, top_site))) = (self.cookie_jar.as_ref(), cookie_context)
        else {
            return hop_headers;
        };
        let guard = jar.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(cookie_val) = guard.cookie_header_for_request(
            profile_id,
            top_site,
            &target.origin,
            target.url.path(),
            target.is_tls,
            is_top_level_safe_navigation,
        ) else {
            return hop_headers;
        };
        if let Some((_, existing)) = hop_headers
            .iter_mut()
            .find(|(name, _)| name.eq_ignore_ascii_case("cookie"))
        {
            existing.push_str("; ");
            existing.push_str(&cookie_val);
        } else {
            hop_headers.push(("cookie".to_owned(), cookie_val));
        }
        hop_headers
    }

    pub(crate) fn store_response_cookies(
        &self,
        target: &TargetUrl,
        cookie_context: Option<&(String, String)>,
        resp_headers: &[(String, String)],
    ) {
        let (Some(jar), Some((profile_id, top_site))) = (self.cookie_jar.as_ref(), cookie_context)
        else {
            return;
        };
        if !resp_headers
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case("set-cookie"))
        {
            return;
        }
        let mut guard = jar.lock().unwrap_or_else(PoisonError::into_inner);
        for (name, value) in resp_headers {
            if !name.eq_ignore_ascii_case("set-cookie") {
                continue;
            }
            if let Some(cookie) = Cookie::parse_set_cookie(value) {
                let _ = guard.set_cookie(profile_id, top_site, &target.origin, cookie);
            }
        }
    }
}

pub(super) fn cached_network_response(
    final_url: String,
    cached: crate::http_cache::CachedResponse,
    redirects_followed: usize,
) -> NetworkResponse {
    NetworkResponse {
        final_url,
        status: cached.status,
        headers: cached.headers,
        body: cached.body,
        redirects_followed,
        tls_summary: None,
        clear_site_data: None,
    }
}

pub(crate) fn redirect_location(status: u16, resp_headers: &[(String, String)]) -> Option<String> {
    if is_redirect_status(status) {
        find_header_value(resp_headers, "location").map(ToOwned::to_owned)
    } else {
        None
    }
}

pub(super) fn should_decode_body(method: &Method, status: u16) -> bool {
    method != Method::HEAD && !(100..200).contains(&status) && !matches!(status, 204 | 206 | 304)
}

const fn is_redirect_status(status: u16) -> bool {
    matches!(status, 301 | 302 | 303 | 307 | 308)
}
