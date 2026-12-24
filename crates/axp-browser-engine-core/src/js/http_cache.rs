//! Request-ID delivery store and RFC 9111 HTTP caching rules for `fetch()` and `XMLHttpRequest`.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axp_browser_ipc::WireCredentialsMode;

use crate::js::backend::JsFetchResponse;

/// Maximum bytes stored for a single HTTP cache entry (4 MiB).
pub(crate) const MAX_HTTP_CACHE_ENTRY_BYTES: usize = 4 * 1024 * 1024;
/// Maximum total bytes stored across the HTTP cache (32 MiB).
pub(crate) const MAX_HTTP_CACHE_TOTAL_BYTES: usize = 32 * 1024 * 1024;

/// Cache key partitioning HTTP GET responses by requesting origin, fragment-stripped URL, and credentials mode.
pub(crate) type HttpCacheKey = (String, String, String);

/// Pending in-page `fetch(url, init)` or `XMLHttpRequest` request awaiting host fulfillment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsPendingFetch {
    /// Unique non-zero request identifier matching the response back to this call.
    pub request_id: u64,
    /// Resolved request URL.
    pub url: String,
    /// Normalized uppercase HTTP method (e.g. `GET`, `POST`).
    pub method: String,
    /// Page-supplied request headers as `(name, value)` pairs.
    pub headers: Vec<(String, String)>,
    /// Optional raw request body bytes.
    pub body: Option<Vec<u8>>,
    /// Fetch credentials mode (`omit`, `same-origin`, or `include`).
    pub credentials: WireCredentialsMode,
    /// Optional request timeout in milliseconds.
    pub timeout_ms: Option<u32>,
    /// Fetch `cache` option controlling HTTP cache lookup/storage.
    pub cache_mode: FetchCacheMode,
    /// Browser-attached `If-None-Match` ETag for conditional revalidation (never triggers CORS preflight).
    pub revalidation_etag: Option<String>,
    /// Requesting document origin (e.g. `http://127.0.0.1:8841`) for cache partitioning and CORS.
    pub request_origin: Option<String>,
}

static NEXT_FETCH_REQUEST_ID: AtomicU64 = AtomicU64::new(1);

/// Allocate a process-wide unique non-zero request identifier for a `fetch()` or `XMLHttpRequest` call.
#[must_use]
pub(crate) fn next_fetch_request_id() -> u64 {
    NEXT_FETCH_REQUEST_ID.fetch_add(1, Ordering::Relaxed)
}

/// Fetch `Request.cache` mode controlling HTTP cache lookup and storage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FetchCacheMode {
    /// Standard HTTP cache semantics (default).
    #[default]
    Default,
    /// Bypass cache on lookup and do not store the response.
    NoStore,
    /// Bypass cache on lookup, but may update cache with the response.
    Reload,
    /// Force conditional revalidation before reusing a stored response.
    NoCache,
    /// Reuse any matching stored response (fresh or stale) unless `Vary: *`.
    ForceCache,
    /// Serve only from cache; reject with a network error on miss.
    OnlyIfCached,
}

impl FetchCacheMode {
    /// Parse a Fetch API `cache` option string into [`FetchCacheMode`].
    #[must_use]
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "no-store" => Self::NoStore,
            "reload" => Self::Reload,
            "no-cache" => Self::NoCache,
            "force-cache" => Self::ForceCache,
            "only-if-cached" => Self::OnlyIfCached,
            _ => Self::Default,
        }
    }

    /// Return the canonical Fetch API string representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::NoStore => "no-store",
            Self::Reload => "reload",
            Self::NoCache => "no-cache",
            Self::ForceCache => "force-cache",
            Self::OnlyIfCached => "only-if-cached",
        }
    }
}

/// Return `true` for HTTP methods that must never read from or write to the HTTP cache
/// and must invalidate cached GET entries for the target URL (RFC 9111 §4.4).
#[must_use]
pub(crate) fn is_unsafe_method(method: &str) -> bool {
    matches!(
        method.to_ascii_uppercase().as_str(),
        "POST" | "PUT" | "PATCH" | "DELETE"
    )
}

/// Return `true` when the page itself supplied a conditional HTTP request header.
#[must_use]
pub(crate) fn has_page_conditional_header(headers: &[(String, String)]) -> bool {
    headers.iter().any(|(k, _)| {
        k.eq_ignore_ascii_case("if-none-match")
            || k.eq_ignore_ascii_case("if-modified-since")
            || k.eq_ignore_ascii_case("if-range")
            || k.eq_ignore_ascii_case("if-match")
            || k.eq_ignore_ascii_case("if-unmodified-since")
    })
}

/// Return `true` for headers added or modified by the host network stack that the renderer
/// cannot observe or compare reliably for `Vary`.
fn is_host_managed_vary_header(lower_name: &str) -> bool {
    matches!(
        lower_name,
        "cookie"
            | "origin"
            | "accept-language"
            | "accept-encoding"
            | "user-agent"
            | "authorization"
            | "referer"
            | "host"
            | "connection"
            | "accept"
    ) || lower_name.starts_with("sec-")
}

/// Normalize a URL for HTTP cache keying by stripping any `#fragment`.
#[must_use]
pub(crate) fn strip_url_fragment(url: &str) -> &str {
    url.split('#').next().unwrap_or(url)
}

/// Extract a canonical origin string (`scheme://host[:port]`) from `url`, or `""` if none.
#[must_use]
pub(crate) fn origin_key_from_url(url: Option<&str>) -> String {
    let Some(raw) = url else {
        return String::new();
    };
    let Ok(parsed) = url::Url::parse(raw) else {
        return String::new();
    };
    let origin = parsed.origin();
    if origin.is_tuple() {
        origin.ascii_serialization()
    } else {
        String::new()
    }
}

/// Cached HTTP GET response with parsed freshness and `Vary` metadata.
#[derive(Debug, Clone)]
pub(crate) struct CachedHttpResponse {
    pub(crate) response: JsFetchResponse,
    stored_at: Instant,
    insert_seq: u64,
    entry_bytes: usize,
    request_headers: Vec<(String, String)>,
    max_age_secs: Option<u64>,
    age_secs: u64,
    no_store: bool,
    no_cache: bool,
    expires: Option<SystemTime>,
    etag: Option<String>,
    vary: Vec<String>,
    vary_unverifiable: bool,
}

impl CachedHttpResponse {
    /// Construct a cached entry from a GET response, optional raw cache metadata headers
    /// (for cross-origin responses whose `ETag`/`Age`/`Vary` were stripped from JS headers),
    /// and the page-supplied request headers that produced it.
    #[must_use]
    pub(crate) fn from_response_with_meta(
        response: JsFetchResponse,
        cache_headers: &[(String, String)],
        request_headers: Vec<(String, String)>,
    ) -> Self {
        let mut max_age_secs = None;
        let mut age_secs = 0u64;
        let mut no_store = false;
        let mut no_cache = false;
        let mut expires = None;
        let mut etag = None;
        let mut vary = Vec::new();
        let mut vary_unverifiable = false;

        for (name, value) in response.headers.iter().chain(cache_headers.iter()) {
            if name.eq_ignore_ascii_case("cache-control") {
                parse_cache_control(value, &mut max_age_secs, &mut no_store, &mut no_cache);
            } else if name.eq_ignore_ascii_case("age") {
                if let Ok(secs) = value.trim().parse::<u64>() {
                    age_secs = age_secs.max(secs);
                }
            } else if name.eq_ignore_ascii_case("expires") {
                expires = parse_http_date(value);
            } else if name.eq_ignore_ascii_case("etag") {
                let trimmed = value.trim();
                if !trimmed.is_empty() {
                    etag = Some(trimmed.to_owned());
                }
            } else if name.eq_ignore_ascii_case("vary") {
                for field in value.split(',') {
                    let f = field.trim().to_ascii_lowercase();
                    if f == "*" || is_host_managed_vary_header(&f) {
                        vary_unverifiable = true;
                    } else if !f.is_empty() && !vary.contains(&f) {
                        vary.push(f);
                    }
                }
            }
        }

        let entry_bytes = estimate_entry_bytes(&response);
        Self {
            response,
            stored_at: Instant::now(),
            insert_seq: 0,
            entry_bytes,
            request_headers,
            max_age_secs,
            age_secs,
            no_store,
            no_cache,
            expires,
            etag,
            vary,
            vary_unverifiable,
        }
    }

    fn matches_vary(&self, req_headers: &[(String, String)]) -> bool {
        if self.vary_unverifiable {
            return false;
        }
        for field in &self.vary {
            let stored_val = header_value_ci(&self.request_headers, field);
            let incoming_val = header_value_ci(req_headers, field);
            if stored_val != incoming_val {
                return false;
            }
        }
        true
    }

    fn is_fresh(&self) -> bool {
        if self.no_store || self.no_cache || self.vary_unverifiable {
            return false;
        }
        let current_age =
            Duration::from_secs(self.age_secs).saturating_add(self.stored_at.elapsed());
        if let Some(max_age) = self.max_age_secs {
            return max_age > 0 && current_age < Duration::from_secs(max_age);
        }
        if let Some(exp) = self.expires {
            let effective_now = SystemTime::now()
                .checked_add(Duration::from_secs(self.age_secs))
                .unwrap_or(SystemTime::UNIX_EPOCH);
            return effective_now < exp;
        }
        false
    }

    /// Return `true` when this stored GET entry may be served directly for `cache_mode` and `req_headers`.
    #[must_use]
    pub(crate) fn can_serve(
        &self,
        cache_mode: FetchCacheMode,
        req_headers: &[(String, String)],
    ) -> bool {
        if self.no_store || self.vary_unverifiable || !self.matches_vary(req_headers) {
            return false;
        }
        match cache_mode {
            FetchCacheMode::NoStore | FetchCacheMode::Reload | FetchCacheMode::NoCache => false,
            FetchCacheMode::ForceCache | FetchCacheMode::OnlyIfCached => true,
            FetchCacheMode::Default => self.is_fresh(),
        }
    }

    /// Return an `ETag` for conditional `If-None-Match` revalidation when applicable.
    #[must_use]
    pub(crate) fn revalidation_etag(
        &self,
        cache_mode: FetchCacheMode,
        req_headers: &[(String, String)],
    ) -> Option<&str> {
        if self.no_store || self.vary_unverifiable || !self.matches_vary(req_headers) {
            return None;
        }
        if matches!(cache_mode, FetchCacheMode::NoStore | FetchCacheMode::Reload) {
            return None;
        }
        self.etag.as_deref()
    }
}

fn estimate_entry_bytes(resp: &JsFetchResponse) -> usize {
    let header_bytes: usize = resp.headers.iter().map(|(k, v)| k.len() + v.len()).sum();
    resp.body_bytes
        .len()
        .saturating_add(header_bytes)
        .saturating_add(resp.url.len())
}

/// Bounded FIFO HTTP GET cache (32 MiB total, 4 MiB per entry) shared via `Arc` across JS turns.
#[derive(Debug, Clone, Default)]
pub(crate) struct BoundedHttpCache {
    pub(crate) entries: HashMap<HttpCacheKey, CachedHttpResponse>,
    order: VecDeque<(u64, HttpCacheKey)>,
    total_bytes: usize,
    next_seq: u64,
}

impl BoundedHttpCache {
    fn insert(&mut self, key: HttpCacheKey, mut entry: CachedHttpResponse) {
        if entry.entry_bytes > MAX_HTTP_CACHE_ENTRY_BYTES {
            return;
        }
        if let Some(old) = self.entries.remove(&key) {
            self.total_bytes = self.total_bytes.saturating_sub(old.entry_bytes);
        }
        while self.total_bytes.saturating_add(entry.entry_bytes) > MAX_HTTP_CACHE_TOTAL_BYTES {
            let Some((seq, oldest_key)) = self.order.pop_front() else {
                break;
            };
            if self
                .entries
                .get(&oldest_key)
                .is_some_and(|e| e.insert_seq == seq)
                && let Some(removed) = self.entries.remove(&oldest_key)
            {
                self.total_bytes = self.total_bytes.saturating_sub(removed.entry_bytes);
            }
        }
        self.next_seq = self.next_seq.wrapping_add(1);
        entry.insert_seq = self.next_seq;
        self.total_bytes = self.total_bytes.saturating_add(entry.entry_bytes);
        self.entries.insert(key.clone(), entry);
        self.order.push_back((self.next_seq, key));
    }

    fn invalidate_url(&mut self, url_no_frag: &str) {
        let mut removed_bytes = 0usize;
        self.entries.retain(|(_, cached_url, _), entry| {
            if cached_url == url_no_frag {
                removed_bytes = removed_bytes.saturating_add(entry.entry_bytes);
                false
            } else {
                true
            }
        });
        self.total_bytes = self.total_bytes.saturating_sub(removed_bytes);
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
        self.total_bytes = 0;
    }

    #[cfg(test)]
    pub(crate) fn total_bytes(&self) -> usize {
        self.total_bytes
    }
}

/// Combined per-renderer fetch response delivery store (keyed by unique `request_id`),
/// RFC 9111 GET-only HTTP cache, and prefetched static script/style cache.
#[derive(Debug, Clone, Default)]
pub struct FetchCacheStore {
    /// One-shot responses keyed strictly by `request_id`. Removed once settled.
    pub(crate) by_id: HashMap<u64, JsFetchResponse>,
    /// RFC 9111 GET-only HTTP cache shared via `Arc` so per-turn clones are O(1).
    pub(crate) http_cache: Arc<BoundedHttpCache>,
    /// Prefetched static resources (scripts, styles, preload links, worker scripts) keyed by URL.
    pub(crate) prefetched: Arc<HashMap<String, JsFetchResponse>>,
}

impl FetchCacheStore {
    /// Clear all in-flight responses, HTTP cache entries, and prefetched resources.
    pub(crate) fn clear(&mut self) {
        self.by_id.clear();
        Arc::make_mut(&mut self.http_cache).clear();
        Arc::make_mut(&mut self.prefetched).clear();
    }

    /// Return `true` when `by_id`, `http_cache`, and `prefetched` are all empty.
    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.by_id.is_empty() && self.http_cache.entries.is_empty() && self.prefetched.is_empty()
    }

    /// Store a one-shot response for `request_id`.
    pub(crate) fn insert_by_id(&mut self, request_id: u64, resp: JsFetchResponse) {
        self.by_id.insert(request_id, resp);
    }

    /// Remove and return the one-shot response for `request_id`.
    pub(crate) fn take_by_id(&mut self, request_id: u64) -> Option<JsFetchResponse> {
        self.by_id.remove(&request_id)
    }

    /// Drop responses whose promises/XHRs have already been settled.
    pub(crate) fn drop_settled_ids(&mut self, ids: &[u64]) {
        for id in ids {
            self.by_id.remove(id);
        }
    }

    /// Check RFC 9111 GET HTTP cache for this request; on miss, attach browser `revalidation_etag`
    /// if a stale ETag exists and construct a [`JsPendingFetch`] with a unique `request_id`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn resolve_or_build_pending(
        &self,
        base_url: Option<&str>,
        req_origin: &str,
        raw_url: &str,
        method: &str,
        headers: Vec<(String, String)>,
        body: Option<Vec<u8>>,
        credentials: WireCredentialsMode,
        timeout_ms: Option<u32>,
        cache_mode: FetchCacheMode,
    ) -> Result<JsFetchResponse, Box<JsPendingFetch>> {
        let normalized_method = method.to_ascii_uppercase();
        let credentials_str = credentials.as_header_str();
        let resolved = base_url
            .and_then(|base| url::Url::parse(base).ok())
            .and_then(|base| base.join(raw_url).ok())
            .map(|u| u.to_string());
        let effective_mode = if has_page_conditional_header(&headers) {
            FetchCacheMode::NoStore
        } else {
            cache_mode
        };
        if let Some(resp) = self.lookup_http_cache(
            req_origin,
            &normalized_method,
            raw_url,
            resolved.as_deref(),
            credentials_str,
            effective_mode,
            &headers,
        ) {
            return Ok(resp);
        }
        let revalidation_etag = if effective_mode == FetchCacheMode::NoStore {
            None
        } else {
            self.lookup_revalidation_etag(
                req_origin,
                &normalized_method,
                raw_url,
                resolved.as_deref(),
                credentials_str,
                effective_mode,
                &headers,
            )
        };
        Err(Box::new(JsPendingFetch {
            request_id: next_fetch_request_id(),
            url: resolved.unwrap_or_else(|| raw_url.to_owned()),
            method: normalized_method,
            headers,
            body,
            credentials,
            timeout_ms,
            cache_mode: effective_mode,
            revalidation_etag,
            request_origin: (!req_origin.is_empty()).then(|| req_origin.to_owned()),
        }))
    }

    /// Store a prefetched static resource (script, stylesheet, preload, or test seed).
    pub(crate) fn insert_prefetched(&mut self, url: String, resp: JsFetchResponse) {
        Arc::make_mut(&mut self.prefetched).insert(url, resp);
    }

    /// Look up a prefetched static script/resource by raw or resolved URL.
    #[must_use]
    pub(crate) fn lookup_prefetched(
        &self,
        raw_url: &str,
        resolved_url: Option<&str>,
    ) -> Option<&JsFetchResponse> {
        for candidate in std::iter::once(raw_url).chain(resolved_url) {
            if let Some(resp) = self.prefetched.get(candidate) {
                return Some(resp);
            }
            let no_frag = strip_url_fragment(candidate);
            if let Some(entry) = self
                .http_cache
                .entries
                .iter()
                .find(|((_, u, _), _)| u == no_frag)
                .map(|(_, e)| e)
            {
                return Some(&entry.response);
            }
        }
        None
    }

    /// Look up a fresh, reusable HTTP cache entry for a GET request.
    #[allow(clippy::too_many_arguments)]
    #[must_use]
    pub(crate) fn lookup_http_cache(
        &self,
        request_origin: &str,
        method: &str,
        raw_url: &str,
        resolved_url: Option<&str>,
        credentials: &str,
        cache_mode: FetchCacheMode,
        req_headers: &[(String, String)],
    ) -> Option<JsFetchResponse> {
        if !method.eq_ignore_ascii_case("GET") || has_page_conditional_header(req_headers) {
            return None;
        }
        for candidate in std::iter::once(raw_url).chain(resolved_url) {
            let key = (
                request_origin.to_owned(),
                strip_url_fragment(candidate).to_owned(),
                credentials.to_owned(),
            );
            if let Some(entry) = self.http_cache.entries.get(&key)
                && entry.can_serve(cache_mode, req_headers)
            {
                return Some(entry.response.clone());
            }
        }
        None
    }

    /// Return a stored `ETag` for conditional `If-None-Match` revalidation of a stale GET entry.
    #[allow(clippy::too_many_arguments)]
    #[must_use]
    pub(crate) fn lookup_revalidation_etag(
        &self,
        request_origin: &str,
        method: &str,
        raw_url: &str,
        resolved_url: Option<&str>,
        credentials: &str,
        cache_mode: FetchCacheMode,
        req_headers: &[(String, String)],
    ) -> Option<String> {
        if !method.eq_ignore_ascii_case("GET") || has_page_conditional_header(req_headers) {
            return None;
        }
        for candidate in std::iter::once(raw_url).chain(resolved_url) {
            let key = (
                request_origin.to_owned(),
                strip_url_fragment(candidate).to_owned(),
                credentials.to_owned(),
            );
            if let Some(entry) = self.http_cache.entries.get(&key)
                && let Some(etag) = entry.revalidation_etag(cache_mode, req_headers)
            {
                return Some(etag.to_owned());
            }
        }
        None
    }

    /// Record an incoming HTTP response under RFC 9111 rules.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn apply_http_response(
        &mut self,
        request_origin: &str,
        method: &str,
        url: &str,
        credentials: &str,
        cache_mode: FetchCacheMode,
        req_headers: Vec<(String, String)>,
        cache_headers: &[(String, String)],
        resp: JsFetchResponse,
    ) -> JsFetchResponse {
        let url_no_frag = strip_url_fragment(url);
        if is_unsafe_method(method) {
            Arc::make_mut(&mut self.http_cache).invalidate_url(url_no_frag);
            return resp;
        }
        if !method.eq_ignore_ascii_case("GET") {
            return resp;
        }
        if cache_mode == FetchCacheMode::NoStore || has_page_conditional_header(&req_headers) {
            return resp;
        }
        let key = (
            request_origin.to_owned(),
            url_no_frag.to_owned(),
            credentials.to_owned(),
        );
        if resp.status == 304
            && let Some(existing) = self.http_cache.entries.get(&key).cloned()
        {
            let mut merged = existing.response;
            merge_revalidated_headers(&mut merged.headers, &resp.headers);
            let updated = CachedHttpResponse::from_response_with_meta(
                merged.clone(),
                cache_headers,
                req_headers,
            );
            if !updated.no_store {
                Arc::make_mut(&mut self.http_cache).insert(key, updated);
            }
            return merged;
        }
        if resp.status == 0 || resp.timed_out {
            return resp;
        }
        if is_cacheable_status(resp.status) {
            let entry = CachedHttpResponse::from_response_with_meta(
                resp.clone(),
                cache_headers,
                req_headers,
            );
            if !entry.no_store
                && (entry.max_age_secs.is_some() || entry.expires.is_some() || entry.etag.is_some())
            {
                Arc::make_mut(&mut self.http_cache).insert(key, entry);
            }
        }
        resp
    }
}

fn is_cacheable_status(status: u16) -> bool {
    matches!(
        status,
        200 | 203 | 204 | 206 | 300 | 301 | 404 | 405 | 410 | 414 | 501
    )
}

fn merge_revalidated_headers(target: &mut Vec<(String, String)>, updates: &[(String, String)]) {
    for (name, val) in updates {
        if let Some(slot) = target
            .iter_mut()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
        {
            slot.1 = val.clone();
        } else {
            target.push((name.clone(), val.clone()));
        }
    }
}

fn header_value_ci(headers: &[(String, String)], name: &str) -> String {
    let mut vals: Vec<&str> = headers
        .iter()
        .filter(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.trim())
        .collect();
    vals.sort_unstable();
    vals.join(", ")
}

fn parse_cache_control(
    value: &str,
    max_age_secs: &mut Option<u64>,
    no_store: &mut bool,
    no_cache: &mut bool,
) {
    for raw in value.split(',') {
        let dir = raw.trim();
        if dir.eq_ignore_ascii_case("no-store") {
            *no_store = true;
        } else if dir.eq_ignore_ascii_case("no-cache")
            || dir
                .get(..9)
                .is_some_and(|p| p.eq_ignore_ascii_case("no-cache="))
        {
            *no_cache = true;
        } else if let Some((k, v)) = dir.split_once('=')
            && (k.trim().eq_ignore_ascii_case("max-age")
                || k.trim().eq_ignore_ascii_case("s-maxage"))
        {
            let trimmed = v.trim().trim_matches('"');
            if let Ok(secs) = trimmed.parse::<u64>() {
                *max_age_secs = Some(secs);
            }
        }
    }
}

/// Parse an RFC 7231 IMF-fixdate (`Sun, 06 Nov 1994 08:49:37 GMT`) into `SystemTime`.
fn parse_http_date(raw: &str) -> Option<SystemTime> {
    let s = raw.trim();
    let after_comma = s.split_once(',').map_or(s, |(_, rest)| rest.trim());
    let parts: Vec<&str> = after_comma.split_whitespace().collect();
    if parts.len() < 4 {
        return None;
    }
    let day: u32 = parts[0].parse().ok()?;
    let month: u32 = match parts[1].to_ascii_lowercase().as_str() {
        "jan" => 1,
        "feb" => 2,
        "mar" => 3,
        "apr" => 4,
        "may" => 5,
        "jun" => 6,
        "jul" => 7,
        "aug" => 8,
        "sep" => 9,
        "oct" => 10,
        "nov" => 11,
        "dec" => 12,
        _ => return None,
    };
    let year: i64 = parts[2].parse().ok()?;
    let mut time_parts = parts[3].split(':');
    let hour: u64 = time_parts.next()?.parse().ok()?;
    let minute: u64 = time_parts.next()?.parse().ok()?;
    let second: u64 = time_parts.next()?.parse().ok()?;
    if year < 1970 || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    let days = days_from_civil(year, month, day)?;
    let secs = u64::try_from(days).ok()? * 86_400 + hour * 3_600 + minute * 60 + second;
    Some(UNIX_EPOCH + Duration::from_secs(secs))
}

/// Howard Hinnant's civil-from-days inverse: days since 1970-01-01.
fn days_from_civil(year: i64, month: u32, day: u32) -> Option<i64> {
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = i64::from(month);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resp_with_headers(status: u16, body: &str, headers: Vec<(&str, &str)>) -> JsFetchResponse {
        JsFetchResponse {
            status,
            url: "http://example.test/r".to_owned(),
            headers: headers
                .into_iter()
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
                .collect(),
            body_bytes: Arc::new(body.as_bytes().to_vec()),
            timed_out: false,
        }
    }

    #[test]
    fn post_never_reuses_and_invalidates_get() {
        let mut store = FetchCacheStore::default();
        let origin = "http://example.test";
        let get_resp = resp_with_headers(200, "v1", vec![("Cache-Control", "max-age=60")]);
        store.apply_http_response(
            origin,
            "GET",
            "http://example.test/r",
            "same-origin",
            FetchCacheMode::Default,
            Vec::new(),
            &[],
            get_resp,
        );
        assert!(
            store
                .lookup_http_cache(
                    origin,
                    "GET",
                    "http://example.test/r",
                    None,
                    "same-origin",
                    FetchCacheMode::Default,
                    &[]
                )
                .is_some()
        );
        let post_resp = resp_with_headers(200, "ok", vec![("Cache-Control", "max-age=60")]);
        store.apply_http_response(
            origin,
            "POST",
            "http://example.test/r",
            "same-origin",
            FetchCacheMode::Default,
            Vec::new(),
            &[],
            post_resp,
        );
        assert!(
            store
                .lookup_http_cache(
                    origin,
                    "POST",
                    "http://example.test/r",
                    None,
                    "same-origin",
                    FetchCacheMode::Default,
                    &[]
                )
                .is_none()
        );
        assert!(
            store
                .lookup_http_cache(
                    origin,
                    "GET",
                    "http://example.test/r",
                    None,
                    "same-origin",
                    FetchCacheMode::Default,
                    &[]
                )
                .is_none()
        );
    }

    #[test]
    fn vary_custom_vs_host_managed() {
        let mut store = FetchCacheStore::default();
        let origin = "http://example.test";
        let r1 = resp_with_headers(
            200,
            "en-body",
            vec![
                ("Cache-Control", "max-age=60"),
                ("Vary", "X-Custom-Lang"),
                ("ETag", "\"v1\""),
            ],
        );
        store.apply_http_response(
            origin,
            "GET",
            "http://example.test/r",
            "same-origin",
            FetchCacheMode::Default,
            vec![("X-Custom-Lang".to_owned(), "en".to_owned())],
            &[],
            r1,
        );
        assert!(
            store
                .lookup_http_cache(
                    origin,
                    "GET",
                    "http://example.test/r",
                    None,
                    "same-origin",
                    FetchCacheMode::Default,
                    &[("x-custom-lang".to_owned(), "en".to_owned())]
                )
                .is_some()
        );
        assert!(
            store
                .lookup_http_cache(
                    origin,
                    "GET",
                    "http://example.test/r",
                    None,
                    "same-origin",
                    FetchCacheMode::Default,
                    &[("x-custom-lang".to_owned(), "fr".to_owned())]
                )
                .is_none()
        );
        let r_cookie = resp_with_headers(
            200,
            "out",
            vec![("Cache-Control", "max-age=60"), ("Vary", "Cookie")],
        );
        store.apply_http_response(
            origin,
            "GET",
            "http://example.test/vary-cookie",
            "same-origin",
            FetchCacheMode::Default,
            Vec::new(),
            &[],
            r_cookie,
        );
        assert!(
            store
                .lookup_http_cache(
                    origin,
                    "GET",
                    "http://example.test/vary-cookie",
                    None,
                    "same-origin",
                    FetchCacheMode::Default,
                    &[]
                )
                .is_none()
        );
    }

    #[test]
    fn page_conditional_headers_bypass_cache_and_return_304() {
        let mut store = FetchCacheStore::default();
        let origin = "http://example.test";
        let r1 = resp_with_headers(200, "en-body", vec![("ETag", "\"v1\"")]);
        store.apply_http_response(
            origin,
            "GET",
            "http://example.test/r",
            "same-origin",
            FetchCacheMode::Default,
            Vec::new(),
            &[],
            r1,
        );
        let pending = store
            .resolve_or_build_pending(
                Some("http://example.test/page"),
                "http://example.test",
                "/r",
                "GET",
                vec![("If-None-Match".to_owned(), "\"v1\"".to_owned())],
                None,
                WireCredentialsMode::SameOrigin,
                None,
                FetchCacheMode::Default,
            )
            .expect_err("page conditional header must bypass cache");
        assert_eq!(pending.cache_mode, FetchCacheMode::NoStore);
        assert!(pending.revalidation_etag.is_none());
        let raw_304 = store.apply_http_response(
            origin,
            "GET",
            "http://example.test/r",
            "same-origin",
            pending.cache_mode,
            pending.headers,
            &[],
            resp_with_headers(304, "", vec![("ETag", "\"v1\"")]),
        );
        assert_eq!(raw_304.status, 304);
        assert!(raw_304.body_bytes.is_empty());

        let merged = store.apply_http_response(
            origin,
            "GET",
            "http://example.test/r",
            "same-origin",
            FetchCacheMode::NoCache,
            Vec::new(),
            &[],
            resp_with_headers(304, "", vec![("Cache-Control", "max-age=120")]),
        );
        assert_eq!(merged.status, 200);
        assert_eq!(&*merged.body_bytes, b"en-body");
    }

    #[test]
    fn age_and_origin_partitioning() {
        let mut store = FetchCacheStore::default();
        let aged = resp_with_headers(
            200,
            "old",
            vec![("Cache-Control", "max-age=60"), ("Age", "3600")],
        );
        store.apply_http_response(
            "http://origin-a.test",
            "GET",
            "http://origin-a.test/aged",
            "same-origin",
            FetchCacheMode::Default,
            Vec::new(),
            &[],
            aged,
        );
        assert!(
            store
                .lookup_http_cache(
                    "http://origin-a.test",
                    "GET",
                    "http://origin-a.test/aged",
                    None,
                    "same-origin",
                    FetchCacheMode::Default,
                    &[]
                )
                .is_none()
        );
        let secret = resp_with_headers(200, "secret-a", vec![("Cache-Control", "max-age=60")]);
        store.apply_http_response(
            "http://origin-a.test",
            "GET",
            "http://api.test/only-a",
            "same-origin",
            FetchCacheMode::Default,
            Vec::new(),
            &[],
            secret,
        );
        assert!(
            store
                .lookup_http_cache(
                    "http://origin-a.test",
                    "GET",
                    "http://api.test/only-a",
                    None,
                    "same-origin",
                    FetchCacheMode::Default,
                    &[]
                )
                .is_some()
        );
        assert!(
            store
                .lookup_http_cache(
                    "http://origin-b.test",
                    "GET",
                    "http://api.test/only-a",
                    None,
                    "same-origin",
                    FetchCacheMode::Default,
                    &[]
                )
                .is_none()
        );
    }

    #[test]
    fn fifo_size_caps() {
        let mut store = FetchCacheStore::default();
        let huge = JsFetchResponse {
            status: 200,
            url: "http://origin-a.test/huge".to_owned(),
            headers: vec![("Cache-Control".to_owned(), "max-age=600".to_owned())],
            body_bytes: Arc::new(vec![b'h'; MAX_HTTP_CACHE_ENTRY_BYTES + 1]),
            timed_out: false,
        };
        store.apply_http_response(
            "http://origin-a.test",
            "GET",
            "http://origin-a.test/huge",
            "same-origin",
            FetchCacheMode::Default,
            Vec::new(),
            &[],
            huge,
        );
        assert!(
            store
                .lookup_http_cache(
                    "http://origin-a.test",
                    "GET",
                    "http://origin-a.test/huge",
                    None,
                    "same-origin",
                    FetchCacheMode::Default,
                    &[]
                )
                .is_none()
        );

        let chunk = Arc::new(vec![b'x'; 2 * 1024 * 1024]);
        for i in 0..20 {
            let url = format!("http://origin-a.test/chunk/{i}");
            let r = JsFetchResponse {
                status: 200,
                url: url.clone(),
                headers: vec![("Cache-Control".to_owned(), "max-age=600".to_owned())],
                body_bytes: Arc::clone(&chunk),
                timed_out: false,
            };
            store.apply_http_response(
                "http://origin-a.test",
                "GET",
                &url,
                "same-origin",
                FetchCacheMode::Default,
                Vec::new(),
                &[],
                r,
            );
        }
        assert!(store.http_cache.total_bytes() <= MAX_HTTP_CACHE_TOTAL_BYTES);
        assert!(
            store
                .lookup_http_cache(
                    "http://origin-a.test",
                    "GET",
                    "http://origin-a.test/chunk/0",
                    None,
                    "same-origin",
                    FetchCacheMode::Default,
                    &[]
                )
                .is_none()
        );
        assert!(
            store
                .lookup_http_cache(
                    "http://origin-a.test",
                    "GET",
                    "http://origin-a.test/chunk/19",
                    None,
                    "same-origin",
                    FetchCacheMode::Default,
                    &[]
                )
                .is_some()
        );
    }

    #[test]
    fn expires_http_date_controls_freshness() {
        let mut store = FetchCacheStore::default();
        let future = resp_with_headers(
            200,
            "fresh",
            vec![("Expires", "Wed, 21 Oct 2099 07:28:00 GMT")],
        );
        store.apply_http_response(
            "http://example.test",
            "GET",
            "http://example.test/exp",
            "same-origin",
            FetchCacheMode::Default,
            Vec::new(),
            &[],
            future,
        );
        assert!(
            store
                .lookup_http_cache(
                    "http://example.test",
                    "GET",
                    "http://example.test/exp",
                    None,
                    "same-origin",
                    FetchCacheMode::Default,
                    &[]
                )
                .is_some()
        );
        let past = resp_with_headers(
            200,
            "stale",
            vec![("Expires", "Sun, 06 Nov 1994 08:49:37 GMT")],
        );
        store.apply_http_response(
            "http://example.test",
            "GET",
            "http://example.test/old",
            "same-origin",
            FetchCacheMode::Default,
            Vec::new(),
            &[],
            past,
        );
        assert!(
            store
                .lookup_http_cache(
                    "http://example.test",
                    "GET",
                    "http://example.test/old",
                    None,
                    "same-origin",
                    FetchCacheMode::Default,
                    &[]
                )
                .is_none()
        );
    }
}
