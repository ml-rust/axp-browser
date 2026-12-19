//! Thin command-line interface wiring for `axp-browser`.

mod bench;
mod cli;

pub use bench::run_bench_core;
pub use cli::{Cli, Command, run, run_from};
