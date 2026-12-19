//! Thin command-line interface wiring for `axp-browser`.

mod bench;
mod cli;
mod serve;

pub use bench::run_bench_core;
pub use cli::{Cli, Command, run, run_from};
pub use serve::{resolve_socket_path, run_serve};
