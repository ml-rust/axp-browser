//! Embedded pure-Rust JavaScript runtime (`ecmar`) with bounded DOM bridge.

mod actor;
mod actor_cmds;
mod actor_epoch;
mod actor_events;
mod actor_ops;
mod anchor_url;
mod autoplay;
mod backend;
mod blob;
mod class_list;
mod class_list_proxy;
mod cross_origin;
mod crypto;
mod css_api;
mod cssom_at_rules;
mod cssom_fonts;
mod cssom_media_list;
mod cssom_owner_sheet;
mod cssom_rule_style;
mod cssom_rules;
#[cfg(test)]
mod cssom_rules_tests;
mod cssom_sheet;
mod data_url;
mod doc_layout_cache;
mod dom_bridge;
mod dom_bridge_cookie;
pub(crate) mod dom_bridge_doc;
mod dom_bridge_doc_create;
mod dom_bridge_install;
mod dom_bridge_query;
mod dom_bridge_wrappers;
mod dom_constructors;
mod dom_exception;
mod dom_extras;
mod dom_html_insert;
mod dom_index;
mod dom_index_sync;
mod dom_insert_helpers;
mod dom_parser;
mod dom_ranges;
mod ecmar_backend;
mod ecmar_cache;
mod ecmar_dom;
mod ecmar_rt;
mod ecmar_rt_iter;
mod ecmar_tree_group;
mod ecmar_tree_group_store;
mod element;
mod element_match;
mod element_proto;
mod element_select;
mod event_ctors;
mod events;
mod events_dispatch;
mod events_plain;
mod exec_command;
mod exec_command_helpers;
mod fetch_api;
mod fetch_form_data;
mod fetch_response;
pub(crate) mod focus_forms;
mod form_proxy;
mod frame_promise;
pub(crate) mod gc_roots;
mod history;
pub(crate) mod http_cache;
mod idl_core_ctors;
mod idl_ctor_apply;
mod idl_ctor_meta;
mod iframe;
pub(crate) mod iframe_globals;
#[cfg(debug_assertions)]
pub(crate) mod iframe_leak_check;
mod iframe_lifecycle;
mod iframe_nav;
mod iframe_prototypes;
mod iframe_src;
mod iframe_store;
mod indexed_db;
mod internal_roots;
mod isolated_world;
mod live_collections;
pub(crate) mod location;
mod media_api;
mod media_mse;
mod media_probe;
mod media_ranges;
mod module_async;
mod module_imports;
mod modules;
mod observer;
mod observer_proto;
mod performance;
mod post_message;
mod realm;
mod realm_ops;
mod realm_turn;
mod realtime;
pub(crate) mod remote_window;
#[cfg(feature = "site-replay")]
pub(crate) mod replay_env;
mod runtime;
mod select_proxy;
mod shadow;
mod shadow_serialize;
mod stop_timer;
mod streams;
#[cfg(test)]
mod task_microtask_order_tests;
mod wasm;
mod web_apis;
mod web_modern;
mod web_std;
mod web_storage;
mod web_xr;
mod webaudio;
mod webaudio_dsp;
mod webaudio_nodes;
mod webrtc;
mod webrtc_dc;
mod webrtc_sdp;
mod webrtc_tracks;
mod webtransport;
mod worker;
mod xhr;
mod xhr_pending;
mod xhr_response;
mod xhr_upload;
mod xpath;

pub(crate) use actor::{JsRealmActor, TurnState};
pub(crate) use autoplay::monotonic_now_ms;
pub use autoplay::{
    AutoplayDecision, AutoplayState, MAX_BLOCKED_NOTICES, USER_ACTIVATION_WINDOW_MS,
    evaluate_autoplay, has_transient_user_activation,
};

pub use backend::{FarblingSeed, JsFetchResponse, JsLimits, JsRunOutcome, RafMode, WatchdogTimer};
pub(crate) use data_url::{decode_data_url, decode_data_url_script};
pub(crate) use dom_bridge::FetchCacheMap;
pub use dom_bridge::JsPendingFetch;
pub use ecmar_backend::{EcmarEvalReport, JsEngineKind, eval_with_ecmar};
pub use ecmar_dom::{
    EcmarDomOutcome, MAX_DOM_MUTATIONS, MAX_TEXT_BYTES, execute_dom_script_with_ecmar,
};
pub use http_cache::FetchCacheMode;
pub(crate) use iframe::{ChildFrameDoc, NESTED_DOC_ID_BASE, parse_iframe_sandbox_flags};
pub use isolated_world::{IsolatedWorldOutcome, execute_isolated_content_scripts};
pub(crate) use module_imports::{parse_dynamic_module_imports, parse_static_module_imports};
#[cfg(test)]
pub(crate) use modules::ImportMapModuleLoader;
pub use modules::{
    ImportMap, MAX_MODULES, MapModuleFetcher, ModuleFetchResponse, ModuleFetcher,
    same_origin_or_cors,
};
#[cfg(feature = "bench-cpu-clock")]
pub use performance::set_performance_cpu_clock_enabled;
pub use realm::FrameJsRealm;
#[cfg(feature = "site-replay")]
pub use replay_env::set_replay_env;
pub(crate) use runtime::collect_script_items;
#[cfg(test)]
pub(crate) use runtime::eval_script_on_dom_with_fetch;
#[allow(unused_imports)]
pub(crate) use runtime::execute_document_scripts_with_partial;
pub use runtime::{execute_document_scripts, execute_document_scripts_with_modules};
pub(crate) use web_apis::{has_body_onload_attr, parse_selector_cached};
pub use web_modern::MAX_GEOLOCATION_WATCHES;
pub(crate) use web_std::SerializedValue;
