//! Thin command-line interface wiring for `axp-browser`.

#[cfg(feature = "ai")]
mod ai_cli;
mod attach;
mod bench_core;
mod bench_url;
mod bench_url_diag;
mod cli;
mod cli_dispatch;
#[cfg(feature = "desktop")]
mod desktop;
#[cfg(feature = "desktop")]
mod desktop_control;
#[cfg(feature = "desktop")]
mod desktop_downloads;
#[cfg(feature = "desktop")]
mod desktop_frame;
#[cfg(feature = "desktop")]
mod desktop_handoff;
#[cfg(feature = "desktop")]
mod desktop_permissions;
#[cfg(feature = "desktop")]
mod desktop_settings;
#[cfg(feature = "desktop")]
mod desktop_tab_titles;
#[cfg(feature = "desktop")]
mod desktop_transport;
#[cfg(feature = "desktop")]
mod desktop_view_source;
#[cfg(feature = "ext")]
mod ext_cli;
mod extract;
mod host_cli;
#[cfg(feature = "media")]
mod media_cli;
mod oopif_setup;
mod panic_hook;
mod profile_storage;
mod renderer_child;
mod screenshot;
mod serve;
#[cfg(feature = "desktop")]
mod shell_chrome_renderer;
pub mod single_instance;
#[cfg(feature = "sync")]
mod sync_cli;
mod viewer;

#[cfg(feature = "ai")]
pub use ai_cli::{AiAction, AiArgs, AiProviderCli, run_ai};
pub use attach::{resolve_attach_socket_path, run_attach, validate_session_id};
pub use bench_core::{BenchFixture, BenchSummary, parse_fixture, run_bench_core};
pub use bench_url::{BenchUrlOptions, BenchUrlReport, bench_url_async, run_bench_url};
pub use bench_url_diag::FrameTimeoutDiagnostic;
pub use cli::{
    Cli, Command, ExtractFormat, ScreenshotSidebar, ScreenshotTarget, ScreenshotTheme, run,
    run_from,
};
#[cfg(feature = "desktop")]
pub use desktop::run_desktop;
#[cfg(feature = "desktop")]
pub use desktop_downloads::{DesktopDownloads, maybe_intercept_navigation_download};
#[cfg(feature = "desktop")]
pub use desktop_permissions::handle_permission_control;
#[cfg(feature = "desktop")]
pub use desktop_transport::{
    DESKTOP_TRANSPORT_ENV, DesktopLaunchEndpoints, DesktopTransportConfig,
};
#[cfg(feature = "ext")]
pub use ext_cli::{ExtAction, ExtArgs, run_ext};
pub use extract::{extract_async, extract_async_with_options, format_observation, run_extract};
#[cfg(feature = "media")]
pub use media_cli::{
    AudioSummary, PdfSummary, RecordSummary, StreamSummary, audio_async, pdf_async,
    pdf_async_with_options, record_async, record_async_with_options, run_audio, run_pdf,
    run_record, run_stream, stream_async,
};
pub use panic_hook::{default_crashes_dir, format_panic_json_stack, install_host_panic_hook};
pub use profile_storage::{ProfileStorageLayout, prepare_profile_storage};
pub use renderer_child::run_renderer_child;
pub use screenshot::{
    ScreenshotFormat, ScreenshotOptions, ScreenshotSummary, detect_screenshot_format,
    run_screenshot, run_screenshot_with_options, screenshot_async, screenshot_async_configured,
    screenshot_async_with_options,
};
pub use serve::{resolve_socket_path, run_serve};
#[cfg(feature = "sync")]
pub use sync_cli::{SyncAction, SyncArgs, SyncBackendKind, run_sync};
pub use viewer::{
    MAX_VIEWER_FRAMES, MAX_VIEWER_INPUT_EVENTS, MAX_VIEWER_INPUT_FILE_BYTES, ViewerSummary,
    encode_rgba_to_ppm, parse_click_coords, parse_viewer_input_file, parse_viewer_input_str,
    run_viewer, run_viewer_async, run_viewer_async_with_input, run_viewer_with_input,
};
