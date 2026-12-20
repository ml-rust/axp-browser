//! Thin command-line interface wiring for `axp-browser`.

mod ai_cli;
mod attach;
mod bench_core;
mod bench_url;
mod cli;
#[cfg(feature = "desktop")]
mod desktop;
#[cfg(feature = "desktop")]
mod desktop_transport;
mod ext_cli;
mod extract;
mod media_cli;
mod profile_storage;
mod renderer_child;
mod screenshot;
mod serve;
mod sync_cli;
mod viewer;

pub use ai_cli::{AiAction, AiArgs, AiProviderCli, run_ai};
pub use attach::{resolve_attach_socket_path, run_attach, validate_session_id};
pub use bench_core::{BenchFixture, BenchSummary, parse_fixture, run_bench_core};
pub use bench_url::{BenchUrlOptions, BenchUrlReport, bench_url_async, run_bench_url};
pub use cli::{Cli, Command, ExtractFormat, run, run_from};
#[cfg(feature = "desktop")]
pub use desktop::run_desktop;
#[cfg(feature = "desktop")]
pub use desktop_transport::{DesktopLaunchEndpoints, DesktopTransportConfig};
pub use ext_cli::{ExtAction, ExtArgs, run_ext};
pub use extract::{extract_async, format_observation, run_extract};
pub use media_cli::{
    AudioSummary, PdfSummary, RecordSummary, StreamSummary, audio_async, pdf_async, record_async,
    run_audio, run_pdf, run_record, run_stream, stream_async,
};
pub use profile_storage::{ProfileStorageLayout, prepare_profile_storage};
pub use renderer_child::run_renderer_child;
pub use screenshot::{
    ScreenshotFormat, ScreenshotSummary, detect_screenshot_format, run_screenshot, screenshot_async,
};
pub use serve::{resolve_socket_path, run_serve};
pub use sync_cli::{SyncAction, SyncArgs, SyncBackendKind, run_sync};
pub use viewer::{
    MAX_VIEWER_FRAMES, ViewerSummary, encode_rgba_to_ppm, run_viewer, run_viewer_async,
};
