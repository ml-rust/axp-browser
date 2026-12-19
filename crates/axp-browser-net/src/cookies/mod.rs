//! Origin-partitioned cookie jar with CRLF, public-suffix, prefix, and capacity checks.

mod codec;
mod jar;
mod parse;

pub use jar::{CookieJar, MAX_COOKIES_PER_ORIGIN, is_public_suffix};
pub use parse::{Cookie, MAX_COOKIE_BYTES, SameSite};
