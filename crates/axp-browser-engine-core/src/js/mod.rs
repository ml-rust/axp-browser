//! Embedded pure-Rust JavaScript runtime (`boa_engine`) with bounded DOM bridge.

mod actor;
mod backend;
mod crypto;
mod dom_bridge;
mod ecmar_backend;
mod ecmar_dom;
mod element;
mod events;
mod fetch_api;
mod fetch_response;
mod history;
mod indexed_db;
mod isolated_world;
mod media_api;
mod media_mse;
mod modules;
mod observer;
mod realm;
mod realtime;
mod runtime;
mod shadow;
mod web_apis;
mod web_std;
mod web_storage;
mod xhr;

pub(crate) use actor::{JsRealmActor, TurnState};
pub use backend::{FarblingSeed, JsFetchResponse, JsLimits, JsRunOutcome, RafMode, WatchdogTimer};
pub use dom_bridge::JsPendingFetch;
pub use ecmar_backend::{EcmarEvalReport, JsEngineKind, eval_with_ecmar};
pub use ecmar_dom::{
    EcmarDomOutcome, MAX_DOM_MUTATIONS, MAX_TEXT_BYTES, execute_dom_script_with_ecmar,
};
pub use isolated_world::{IsolatedWorldOutcome, execute_isolated_content_scripts};
pub use modules::{
    ImportMap, MAX_MODULES, MapModuleFetcher, ModuleFetchResponse, ModuleFetcher,
    same_origin_or_cors,
};
pub use realm::FrameJsRealm;
pub(crate) use runtime::collect_script_items;
#[cfg(test)]
pub(crate) use runtime::eval_script_on_dom_with_fetch;
#[allow(unused_imports)]
pub(crate) use runtime::execute_document_scripts_with_partial;
pub use runtime::{execute_document_scripts, execute_document_scripts_with_modules};
