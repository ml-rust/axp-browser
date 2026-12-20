//! Origin-partitioned cookie jar with CRLF, public-suffix, prefix, and capacity checks.

mod codec;
mod jar;
mod parse;
mod policy;

pub use jar::{CookieJar, MAX_COOKIES_PER_ORIGIN, is_public_suffix};
pub(crate) use parse::schemeful_site;
pub use parse::{Cookie, MAX_COOKIE_BYTES, SameSite};
pub use policy::{
    ClearSiteDataDirective, CookieRetentionConfig, DEFAULT_FIRST_PARTY_COOKIE_MAX_AGE_SECS,
    DEFAULT_JS_COOKIE_MAX_AGE_SECS, parse_clear_site_data,
};
