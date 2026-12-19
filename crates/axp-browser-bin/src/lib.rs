//! Thin command-line interface wiring for `axp-browser`.

mod bench_core;
mod cli;
mod renderer_child;
mod serve;

pub use bench_core::{BenchFixture, BenchSummary, parse_fixture, run_bench_core};
pub use cli::{Cli, Command, run, run_from};
pub use renderer_child::run_renderer_child;
pub use serve::{resolve_socket_path, run_serve};
