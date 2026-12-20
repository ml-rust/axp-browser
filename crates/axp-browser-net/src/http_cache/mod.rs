//! Double-keyed RFC 9111 HTTP disk cache and cache policy evaluation.

mod policy;
mod store;

pub use policy::{CacheControl, is_cacheable_status, parse_http_date, vary_matches};
pub use store::{CacheLookup, CachedResponse, HttpCache, HttpCacheKey, RevalidationHeaders};
