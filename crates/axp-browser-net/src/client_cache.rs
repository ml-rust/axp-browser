//! HTTP disk cache lookup, revalidation, and `Clear-Site-Data` hooks for [`crate::NetworkClient`].

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use http::Method;

use crate::error::NetError;
use crate::http_cache::{
    CacheLookup, CachedResponse, HttpCache, HttpCacheKey, RevalidationHeaders,
};

pub(crate) fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

pub(crate) fn cache_key_for_request(
    method: &Method,
    cookie_context: Option<&(String, String)>,
    url: &str,
) -> Option<HttpCacheKey> {
    if *method != Method::GET {
        return None;
    }
    let (profile_id, top_site) = cookie_context?;
    Some(HttpCacheKey::new(profile_id, top_site, url))
}

pub(crate) fn pre_check_cache(
    http_cache: Option<&Arc<Mutex<HttpCache>>>,
    key: Option<&HttpCacheKey>,
    hop_headers: &mut Vec<(String, String)>,
    now_secs: u64,
) -> Option<CachedResponse> {
    let (Some(cache), Some(key)) = (http_cache, key) else {
        return None;
    };
    let mut guard = cache.lock().unwrap_or_else(PoisonError::into_inner);
    match guard.lookup(key, hop_headers, now_secs) {
        Ok(CacheLookup::Fresh(resp)) => Some(resp),
        Ok(
            CacheLookup::MustRevalidate { revalidation, .. }
            | CacheLookup::StaleWhileRevalidate { revalidation, .. },
        ) => {
            attach_revalidation_headers(hop_headers, &revalidation);
            None
        }
        Ok(CacheLookup::Miss) | Err(_) => None,
    }
}

pub(crate) fn attach_revalidation_headers(
    headers: &mut Vec<(String, String)>,
    revalidation: &RevalidationHeaders,
) {
    if let Some(etag) = &revalidation.if_none_match
        && !headers
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case("if-none-match"))
    {
        headers.push(("if-none-match".to_owned(), etag.clone()));
    }
    if let Some(last_mod) = &revalidation.if_modified_since
        && !headers
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case("if-modified-since"))
    {
        headers.push(("if-modified-since".to_owned(), last_mod.clone()));
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn finalize_cache_response(
    http_cache: Option<&Arc<Mutex<HttpCache>>>,
    cookie_context: Option<&(String, String)>,
    clear_cache: bool,
    key: Option<&HttpCacheKey>,
    origin: &str,
    req_headers: &[(String, String)],
    status: &mut u16,
    resp_headers: &mut Vec<(String, String)>,
    resp_body: &mut Vec<u8>,
    now_secs: u64,
) -> Result<(), NetError> {
    if clear_cache {
        clear_cache_for_origin(http_cache, cookie_context, origin)?;
    } else {
        finalize_cache_after_hop(
            http_cache,
            key,
            origin,
            req_headers,
            status,
            resp_headers,
            resp_body,
            now_secs,
        );
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn finalize_cache_after_hop(
    http_cache: Option<&Arc<Mutex<HttpCache>>>,
    key: Option<&HttpCacheKey>,
    origin: &str,
    req_headers: &[(String, String)],
    status: &mut u16,
    resp_headers: &mut Vec<(String, String)>,
    resp_body: &mut Vec<u8>,
    now_secs: u64,
) {
    let (Some(cache), Some(key)) = (http_cache, key) else {
        return;
    };
    let mut guard = cache.lock().unwrap_or_else(PoisonError::into_inner);
    if *status == 304 {
        if let Ok(Some(refreshed)) = guard.apply_304(key, req_headers, resp_headers, now_secs) {
            *status = refreshed.status;
            *resp_headers = refreshed.headers;
            *resp_body = refreshed.body;
        }
        return;
    }
    let _ = guard.store(
        key,
        origin,
        req_headers,
        *status,
        resp_headers,
        resp_body,
        now_secs,
    );
}

pub(crate) fn clear_cache_for_origin(
    http_cache: Option<&Arc<Mutex<HttpCache>>>,
    cookie_context: Option<&(String, String)>,
    origin: &str,
) -> Result<(), NetError> {
    let (Some(cache), Some((profile_id, _))) = (http_cache, cookie_context) else {
        return Ok(());
    };
    let mut guard = cache.lock().unwrap_or_else(PoisonError::into_inner);
    let _ = guard.clear_origin(profile_id, origin)?;
    Ok(())
}
