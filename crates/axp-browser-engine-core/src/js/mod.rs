//! Embedded pure-Rust JavaScript runtime (`boa_engine`) with bounded DOM bridge.

mod dom_bridge;
mod element;
mod fetch_response;
mod observer;
mod runtime;
mod shadow;
mod web_apis;
mod web_std;
mod web_storage;
mod xhr;

pub use runtime::{
    JsFetchResponse, JsLimits, JsPendingFetch, JsRunOutcome, execute_document_scripts,
};
pub(crate) use runtime::{eval_script_on_dom_with_fetch, execute_document_scripts_with_partial};
