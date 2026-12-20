//! Dual extension broker for `axp-browser`.
//!
//! Combines a safe Wasmtime runtime (fuel, epoch interruption, and `StoreLimits`)
//! with a Manifest V3 metadata and `declarativeNetRequest` compiler targeting
//! `axp-browser-net::FilterEngine`.

mod bridge;
mod broker;
mod error;
mod mv3;
mod wasm_runtime;

pub use bridge::{ExtHostCommand, ExtHostEvent};
pub use broker::{ExtensionBroker, MAX_EXT_STORAGE_BYTES};
pub use error::ExtError;
pub use mv3::{
    DnrAction, DnrActionType, DnrCondition, DnrRule, MAX_DNR_RULES, Mv3Manifest, compile_dnr_rules,
    parse_mv3_manifest,
};
pub use wasm_runtime::{
    CompiledWasmComponent, CompiledWasmModule, WasmExtensionRuntime, WasmLimits,
};
