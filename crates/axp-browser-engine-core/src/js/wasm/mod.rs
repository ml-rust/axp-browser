//! Safe `WebAssembly` global API backed by `wasmtime` (zero `unsafe`).

#[cfg(feature = "wasm")]
mod export_index;
#[cfg(feature = "wasm")]
mod install;
#[cfg(feature = "wasm")]
mod instance;
#[cfg(feature = "wasm")]
mod memory;
#[cfg(not(feature = "wasm"))]
mod stub;
#[cfg(feature = "wasm")]
mod table;

#[cfg(feature = "wasm")]
pub(crate) use install::install_wasm_api;
#[cfg(not(feature = "wasm"))]
pub(crate) use stub::install_wasm_api;
