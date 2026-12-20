//! Thin command-line interface wiring for `axp-browser`.

mod attach;
mod bench_core;
mod cli;
#[cfg(feature = "desktop")]
mod desktop;
mod extract;
mod profile_storage;
mod renderer_child;
mod screenshot;
mod serve;
mod viewer;

pub use attach::{resolve_attach_socket_path, run_attach, validate_session_id};
pub use bench_core::{BenchFixture, BenchSummary, parse_fixture, run_bench_core};
pub use cli::{Cli, Command, ExtractFormat, run, run_from};
#[cfg(feature = "desktop")]
pub use desktop::run_desktop;
pub use extract::{extract_async, format_observation, run_extract};
pub use profile_storage::{ProfileStorageLayout, prepare_profile_storage};
pub use renderer_child::run_renderer_child;
pub use screenshot::{
    ScreenshotFormat, ScreenshotSummary, detect_screenshot_format, run_screenshot, screenshot_async,
};
pub use serve::{resolve_socket_path, run_serve};
pub use viewer::{
    MAX_VIEWER_FRAMES, ViewerSummary, encode_rgba_to_ppm, run_viewer, run_viewer_async,
};
