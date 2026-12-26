//! Brokered network and transfer security primitives for `axp-browser`.
//!
//! Enforces SSRF IP filtering, CORS evaluation, origin-partitioned cookies,
//! quota-bounded persistent storage, transfer byte caps, `Content-Disposition`
//! filename sanitization, and content-addressed SHA-256 verification without
//! parsing untrusted page payloads.

mod broker;
mod byte_range;
mod client;
mod client_cache;
mod client_cookies;
mod client_http;
mod client_pool;
mod client_privacy;
mod client_proxy;
mod client_stream;
mod client_tls;
mod client_types;
mod content_encoding;
mod cookies;
mod cors;
mod download;
mod error;
mod filter;
#[cfg(feature = "site-replay")]
mod har_replay;
mod hsts;
mod http3;
mod http_cache;
mod indexed_db;
mod loopback;
mod singleflight;
mod sse;
mod ssrf;
mod storage;
mod tls_info;
mod tracking;
mod transfer;
mod transport_hints;
mod websocket;

pub use broker::{
    MAX_TRANSFER_ID_BYTES, TransferBroker, TransferReceipt, sanitize_redirect_headers,
    validate_transfer_id,
};
pub use byte_range::{
    ByteRangeSpec, ContentRange, format_if_range_header, has_range_header, is_partial_content,
    parse_response_content_range,
};
pub use client::NetworkClient;
pub use client_stream::StreamingResponse;
pub use client_types::{DEFAULT_USER_AGENT, NetworkClientConfig, NetworkRequest, NetworkResponse};
pub use content_encoding::{
    ContentEncoding, DEFAULT_ACCEPT_ENCODING, decode_response_headers_and_body, decompress_body,
    parse_content_encoding,
};
pub use cookies::{
    ClearSiteDataDirective, Cookie, CookieJar, CookieRetentionConfig,
    DEFAULT_FIRST_PARTY_COOKIE_MAX_AGE_SECS, DEFAULT_JS_COOKIE_MAX_AGE_SECS, MAX_COOKIE_BYTES,
    MAX_COOKIES_PER_ORIGIN, SameSite, is_public_suffix, parse_clear_site_data,
};
pub use cors::{CorsDecision, CorsRequest, CorsResponseHeaders, evaluate_cors};
pub use download::{extract_download_filename, should_trigger_download};
pub use error::NetError;
pub use filter::{
    CosmeticRuleIndex, FilterDecision, FilterEngine, FilterRequest, FilterResourceType,
};
#[cfg(feature = "site-replay")]
pub use har_replay::{HarReplayResponse, HarReplayStore};
pub use hsts::HstsStore;
pub use http_cache::{
    CacheControl, CacheLookup, CachedResponse, HttpCache, HttpCacheKey, RevalidationHeaders,
    is_cacheable_status, parse_http_date, vary_matches,
};
pub use http3::{
    AltSvcStore, DEFAULT_H3_FALLBACK_DELAY, H3Client, MAX_ALT_SVC_MAX_AGE_SECS, race_h3_and_tcp,
};
pub use indexed_db::{IdbExportedDb, IndexedDbStore};
pub use loopback::{HttpResponse, LoopbackHttpClient, MAX_HTTP_BODY_BYTES};
pub use singleflight::{SingleFlight, SingleFlightKey};
pub use sse::{SseEvent, SseParser};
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
pub use transport_hints::{
    CoepPolicy, EarlyHintLink, EarlyHintRel, IpAddressSpace, classify_address_space,
    normalize_origin_host, parse_coep_header, parse_early_hints_links, requires_pna_preflight,
    validate_pna_preflight,
};
pub use websocket::{
    WebSocketBroker, WsClientStream, WsConnectionId, WsConnectionTicket, WsFrame, WsOpcode,
    base64_decode, base64_encode, build_upgrade_request, compute_accept_key, decode_server_frame,
    encode_client_frame, encode_client_frame_random, generate_client_key, generate_mask_key, sha1,
    validate_upgrade_response,
};
