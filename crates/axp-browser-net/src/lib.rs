//! Brokered network and transfer security primitives for `axp-browser`.
//!
//! Enforces SSRF IP filtering, CORS evaluation, origin-partitioned cookies,
//! quota-bounded persistent storage, transfer byte caps, `Content-Disposition`
//! filename sanitization, and content-addressed SHA-256 verification without
//! parsing untrusted page payloads.

mod broker;
mod client;
mod client_privacy;
mod cookies;
mod cors;
mod error;
mod filter;
mod hsts;
mod loopback;
mod singleflight;
mod ssrf;
mod storage;
mod tls_info;
mod tracking;
mod transfer;

pub use broker::{
    MAX_TRANSFER_ID_BYTES, TransferBroker, TransferReceipt, sanitize_redirect_headers,
    validate_transfer_id,
};
pub use client::{
    DEFAULT_USER_AGENT, NetworkClient, NetworkClientConfig, NetworkRequest, NetworkResponse,
};
pub use cookies::{
    ClearSiteDataDirective, Cookie, CookieJar, CookieRetentionConfig,
    DEFAULT_FIRST_PARTY_COOKIE_MAX_AGE_SECS, DEFAULT_JS_COOKIE_MAX_AGE_SECS, MAX_COOKIE_BYTES,
    MAX_COOKIES_PER_ORIGIN, SameSite, is_public_suffix, parse_clear_site_data,
};
pub use cors::{CorsDecision, CorsRequest, CorsResponseHeaders, evaluate_cors};
pub use error::NetError;
pub use filter::{
    CosmeticRuleIndex, FilterDecision, FilterEngine, FilterRequest, FilterResourceType,
};
pub use hsts::HstsStore;
pub use loopback::{HttpResponse, LoopbackHttpClient, MAX_HTTP_BODY_BYTES};
pub use singleflight::{SingleFlight, SingleFlightKey};
pub use ssrf::{IpFilterPolicy, check_ip_allowed, resolve_and_filter_host};
pub use storage::{
    MAX_ORIGIN_STORAGE_BYTES, MAX_PROFILE_STORAGE_BYTES, MAX_TOP_SITE_STORAGE_BYTES,
    PartitionedStorage, StorageQuotas,
};
pub use tls_info::{extract_tls_summary, parse_x509_der};
pub use tracking::strip_tracking_params;
pub use transfer::{
    DEFAULT_MAX_DOWNLOAD_BYTES, DEFAULT_MAX_UPLOAD_BYTES, MAX_FILENAME_BYTES, TransferLimits,
    sanitize_filename, sha256_hex,
};
