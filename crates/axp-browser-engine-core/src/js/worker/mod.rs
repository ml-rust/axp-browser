//! Bounded Web `Worker` constructor backed by an isolated `boa_engine::Context`.

mod host;
mod runtime;

pub(crate) use host::install_worker_api;
