//! Modern Web Platform APIs (`Request`, `URLPattern`, `File`, `FileReader`,
//! `TextEncoder`/`TextDecoder`, `cookieStore`, Storage Access API, `ReportingObserver`,
//! `BroadcastChannel`, OPFS `navigator.storage.getDirectory()`, `crossOriginIsolated`).

mod files_codec;
mod geolocation;
mod install;
mod platform;
mod request;
mod url_pattern;

pub use geolocation::MAX_GEOLOCATION_WATCHES;
pub(crate) use install::install_modern_web_apis;
