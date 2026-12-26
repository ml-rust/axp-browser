//! Modern Web Platform APIs (`Request`, `URLPattern`, `File`, `FileReader`,
//! `TextEncoder`/`TextDecoder`, `cookieStore`, Storage Access API, `ReportingObserver`,
//! `BroadcastChannel`, OPFS `navigator.storage.getDirectory()`, `crossOriginIsolated`).

mod credentials;
mod files_codec;
mod geolocation;
mod install;
mod platform;
mod request;
mod response;
mod service_worker;
mod url_pattern;

#[allow(unused_imports)]
pub(crate) use files_codec::{InputFileRecord, build_file_list, set_input_files};
pub use geolocation::MAX_GEOLOCATION_WATCHES;
#[allow(unused_imports)]
pub(crate) use geolocation::{clear_geolocation_watches, resolve_geo_response};
pub(crate) use install::install_modern_web_apis;
pub(crate) use request::extract_request_body_bytes;
pub(crate) use response::{install_response_ctor, response_proto};
