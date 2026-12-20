//! Thin command-line interface wiring for `axp-browser`.

mod bench_core;
mod cli;
mod profile_storage;
mod renderer_child;
mod serve;
mod viewer;

pub use bench_core::{BenchFixture, BenchSummary, parse_fixture, run_bench_core};
pub use cli::{Cli, Command, run, run_from};
pub use profile_storage::{ProfileStorageLayout, prepare_profile_storage};
pub use renderer_child::run_renderer_child;
pub use serve::{resolve_socket_path, run_serve};
pub use viewer::{
    MAX_VIEWER_FRAMES, ViewerSummary, encode_rgba_to_ppm, run_viewer, run_viewer_async,
};
