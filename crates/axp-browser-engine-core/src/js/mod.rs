//! Embedded pure-Rust JavaScript runtime (`boa_engine`) with bounded DOM bridge.

mod backend;
mod crypto_api;
mod dom_bridge;
mod element;
mod events;
mod fetch_api;
mod fetch_response;
mod modules;
mod observer;
mod realm;
mod runtime;
mod shadow;
mod web_apis;
mod web_std;
mod web_storage;
mod xhr;

pub use backend::{FarblingSeed, JsFetchResponse, JsLimits, JsRunOutcome, RafMode, WatchdogTimer};
pub use dom_bridge::JsPendingFetch;
pub use modules::ImportMap;
pub use realm::FrameJsRealm;
#[cfg(test)]
pub(crate) use runtime::eval_script_on_dom_with_fetch;
pub use runtime::execute_document_scripts;
pub(crate) use runtime::execute_document_scripts_with_partial;
