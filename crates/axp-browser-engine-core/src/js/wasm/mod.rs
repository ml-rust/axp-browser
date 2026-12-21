//! Safe `WebAssembly` global API backed by `wasmtime` (zero `unsafe`).

mod install;
mod instance;
mod memory;

pub(crate) use install::install_wasm_api;
