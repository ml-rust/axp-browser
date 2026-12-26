//! CLI argument parsing and command dispatch for `axp-browser`.

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand, ValueEnum};

/// Output format for semantic content extraction (`axp-browser extract`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ExtractFormat {
    /// Human- and LLM-readable Markdown.
    Markdown,
    /// Structured JSON observation nodes.
    Json,
    /// Plain line-oriented text.
    Text,
}

/// Surface target for `axp-browser screenshot`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, ValueEnum)]
pub enum ScreenshotTarget {
    /// Capture only the webpage viewport surface.
    #[default]
    Viewport,
    /// Capture only the composited browser chrome surface.
    Chrome,
    /// Capture the full composited browser window (chrome + webpage viewport).
    Window,
}

/// Standalone AXP-native browser CLI.
#[derive(Debug, Parser)]
#[command(
    name = "axp-browser",
    version,
    about = "Standalone Rust browser serving AXP 1.0 natively"
)]
pub struct Cli {
    /// Subcommand to execute (defaults to launching the desktop shell when built with `desktop`).
    #[command(subcommand)]
    pub command: Option<Command>,
}

/// Supported CLI subcommands.
#[derive(Debug, Subcommand, PartialEq, Eq)]
pub enum Command {
    /// Start the local AXP browser host service.
    Serve {
        /// Optional Unix socket path for the local AXP endpoint.
        #[arg(long)]
        socket: Option<PathBuf>,
        /// Optional Unix socket path for the authenticated viewer presentation sideband.
        #[arg(long)]
        sideband_socket: Option<PathBuf>,
        /// Run the renderer out-of-process under supervision.
        #[arg(long)]
        multiprocess: bool,
        /// Apply strict Linux renderer isolation (requires `--multiprocess`).
        #[arg(long)]
        sandbox: bool,
        /// Permit degraded sandbox mode if Landlock is unsupported (requires `--sandbox`).
        #[arg(long)]
        allow_degraded_sandbox: bool,
        /// Permit JIT compilation under strict W^X rules when `--sandbox` is enabled.
        #[arg(long)]
        allow_jit: bool,
        /// Allow host fetches to loopback `http://` targets for local fixtures or tests.
        #[arg(long)]
        allow_loopback: bool,
        /// Optional outbound HTTP proxy URL (`http://[user:pass@]host:port`).
        #[arg(long)]
        proxy: Option<String>,
        /// Emit standard browser `User-Agent`, `Accept`, `Accept-Language`, and `sec-ch-ua*` headers.
        #[arg(long)]
        browser_headers: bool,
        /// Optional directory for per-profile persistent storage (`profiles/<profile>/cookies.redb`, `receipts.redb`, `transfers/`).
        #[arg(long)]
        data_dir: Option<PathBuf>,
        /// Profile identifier for storage and site isolation.
        #[arg(long, default_value = "default")]
        profile: String,
        /// Enforce fail-closed agent capability grants (always enabled unless `--unsafe-disable-grants`; kept for compatibility).
        #[arg(long)]
        enforce_agent_grants: bool,
        /// Disable fail-closed agent capability grant enforcement (UNSAFE; local dev only).
        #[arg(long)]
        unsafe_disable_grants: bool,
        /// Enable the AXP-maintained MCP compatibility edge (requires `--mcp-bootstrap-token` or `AXP_BROWSER_MCP_TOKEN`).
        #[arg(long)]
        mcp: bool,
        /// Bearer bootstrap token required when `--mcp` is enabled (falls back to `AXP_BROWSER_MCP_TOKEN`).
        #[arg(long)]
        mcp_bootstrap_token: Option<String>,
    },
    /// Run the core renderer benchmark runner against a loopback portal fixture.
    BenchCore {
        /// Loopback portal base URL (e.g. `http://127.0.0.1:8080`).
        #[arg(long)]
        portal: String,
        /// Fixture identifier (`B01` through `B15`).
        #[arg(long)]
        fixture: String,
    },
    /// Drive an interactive benchmark URL end-to-end and emit a JSON result summary.
    BenchUrl {
        /// Target HTTP/HTTPS URL to benchmark.
        url: String,
        /// Optional CSS selector to wait for and click before polling.
        #[arg(long)]
        click: Option<String>,
        /// Optional CSS selector whose text is polled until ready.
        #[arg(long)]
        wait_for: Option<String>,
        /// Require the matched `--wait-for` text to parse as a finite number.
        #[arg(long)]
        numeric: bool,
        /// Timeout in seconds before reporting `timeout`.
        #[arg(long, default_value_t = 120)]
        timeout_secs: u64,
        /// Allow fetches to loopback `http://` targets for local fixtures or tests.
        #[arg(long)]
        allow_loopback: bool,
        /// Permit degraded sandbox mode for site processes if Landlock is unsupported.
        #[arg(long)]
        allow_degraded_sandbox: bool,
        /// Optional outbound HTTP proxy URL (`http://[user:pass@]host:port`).
        #[arg(long)]
        proxy: Option<String>,
        /// Emit standard browser `User-Agent`, `Accept`, `Accept-Language`, and `sec-ch-ua*` headers.
        #[arg(long)]
        browser_headers: bool,
        /// Measure `performance.now()` using the JS thread's CPU clock (`CLOCK_THREAD_CPUTIME_ID`).
        #[cfg(feature = "bench-cpu-clock")]
        #[arg(long)]
        cpu_clock: bool,
        /// Replay all HTTP/HTTPS requests strictly offline from a HAR 1.2 file.
        #[cfg(feature = "site-replay")]
        #[arg(long)]
        replay_har: Option<PathBuf>,
        /// Capture a 1280x720 PNG screenshot of the final page to this path.
        #[cfg(feature = "site-replay")]
        #[arg(long)]
        screenshot_out: Option<PathBuf>,
        /// Override the `User-Agent` HTTP header and `navigator.userAgent`.
        #[cfg(feature = "site-replay")]
        #[arg(long)]
        user_agent: Option<String>,
        /// Deterministic initial `Date.now()` / `new Date()` epoch in milliseconds.
        #[cfg(feature = "site-replay")]
        #[arg(long)]
        clock_start_ms: Option<u64>,
        /// Deterministic `Math.random()` PRNG seed (`xorshift64*`).
        #[cfg(feature = "site-replay")]
        #[arg(long)]
        random_seed: Option<u64>,
    },
    /// Run as an out-of-process renderer child bound to an inherited IPC descriptor.
    RendererChild {
        /// Inherited IPC descriptor (Unix socket FD `>= 3`, or Windows Named Pipe `HANDLE`).
        #[arg(long)]
        ipc_fd: u64,
        /// Apply the strict Linux renderer sandbox before serving IPC.
        #[arg(long)]
        sandbox: bool,
        /// Permit degraded sandbox mode if Landlock is unsupported (requires `--sandbox`).
        #[arg(long)]
        allow_degraded_sandbox: bool,
        /// Permit JIT compilation under strict W^X rules when `--sandbox` is enabled.
        #[arg(long)]
        allow_jit: bool,
        /// Expected host parent PID verified after `PR_SET_PDEATHSIG(SIGKILL)`.
        #[arg(long)]
        parent_pid: Option<u32>,
    },
    /// Connect to a live presentation sideband, receive sealed frames, and optionally dump PPM.
    Viewer {
        /// Path to the host-owned Unix domain sideband socket.
        #[arg(long)]
        sideband: PathBuf,
        /// Per-surface authentication token verified alongside `SO_PEERCRED`.
        #[arg(long)]
        token: String,
        /// Optional output path to write the last received frame as binary `P6` PPM.
        #[arg(long)]
        dump_ppm: Option<PathBuf>,
        /// Number of frames to receive and acknowledge (`1..=100`).
        #[arg(long, default_value_t = 1)]
        max_frames: u32,
        /// Optional JSON array or JSONL file of `ViewerInputEvent` values to replay after frame acks.
        #[arg(long)]
        input_events: Option<PathBuf>,
        /// Key names to send as `KeyDown` events after frame acks.
        #[arg(long)]
        send_key: Vec<String>,
        /// Text payloads to send as `TextInput` events after frame acks.
        #[arg(long)]
        send_text: Vec<String>,
        /// Pixel coordinates (`x,y`) to click (`PointerDown` + `PointerUp`) after frame acks.
        #[arg(long)]
        click: Vec<String>,
    },
    /// Extract semantic page content without triggering visual paint or capture.
    Extract {
        /// Target HTTP/HTTPS URL to extract.
        url: String,
        /// Output serialization format.
        #[arg(long, value_enum, default_value_t = ExtractFormat::Markdown)]
        format: ExtractFormat,
        /// Optional output file path (writes to stdout when omitted).
        #[arg(short, long)]
        output: Option<PathBuf>,
        /// Allow fetches to loopback `http://` targets for local fixtures or tests.
        #[arg(long)]
        allow_loopback: bool,
        /// Maximum number of semantic nodes to observe.
        #[arg(long, default_value_t = 512)]
        max_nodes: u32,
        /// Optional outbound HTTP proxy URL (`http://[user:pass@]host:port`).
        #[arg(long)]
        proxy: Option<String>,
        /// Emit standard browser headers (enabled by default on `extract`; disable with `--no-browser-headers`).
        #[arg(long, overrides_with = "no_browser_headers")]
        browser_headers: bool,
        /// Disable default browser headers on `extract`.
        #[arg(long, overrides_with = "browser_headers")]
        no_browser_headers: bool,
    },
    /// Capture a redacted headless screenshot of a URL to `.png` or `.ppm`.
    Screenshot {
        /// Target HTTP/HTTPS URL to capture.
        url: String,
        /// Surface to capture (`viewport`, `chrome`, or `window`).
        #[arg(long, value_enum, default_value_t = ScreenshotTarget::Viewport)]
        target: ScreenshotTarget,
        /// Capture full-page extent (mutually exclusive with `--selector`).
        #[arg(long, conflicts_with = "selector")]
        full_page: bool,
        /// Crop capture to a CSS selector (mutually exclusive with `--full-page`).
        #[arg(long, conflicts_with = "full_page")]
        selector: Option<String>,
        /// Capture width in physical pixels.
        #[arg(long, default_value_t = 1280)]
        width: u32,
        /// Capture height in physical pixels.
        #[arg(long, default_value_t = 720)]
        height: u32,
        /// Destination image path (`.png` or `.ppm`).
        #[arg(short, long)]
        output: PathBuf,
        /// Allow fetches to loopback `http://` targets for local fixtures or tests.
        #[arg(long)]
        allow_loopback: bool,
        /// Permit degraded sandbox mode for site processes if Landlock is unsupported.
        #[arg(long)]
        allow_degraded_sandbox: bool,
        /// Optional outbound HTTP proxy URL (`http://[user:pass@]host:port`).
        #[arg(long)]
        proxy: Option<String>,
        /// Emit standard browser `User-Agent`, `Accept`, `Accept-Language`, and `sec-ch-ua*` headers.
        #[arg(long)]
        browser_headers: bool,
    },
    /// Attach to a live presentation sideband session by identifier.
    Attach {
        /// Session identifier (`[a-zA-Z0-9_-]{1,64}`).
        #[arg(long)]
        session: String,
        /// Explicit Unix domain socket path overriding the default session path.
        #[arg(long)]
        socket: Option<PathBuf>,
        /// Per-surface authentication token verified alongside `SO_PEERCRED`.
        #[arg(long)]
        token: String,
        /// Number of frames to receive and acknowledge (`1..=100`).
        #[arg(long, default_value_t = 1)]
        max_frames: u32,
        /// Optional output path to write the last received frame as binary `P6` PPM.
        #[arg(long)]
        dump_ppm: Option<PathBuf>,
        /// Launch the graphical desktop shell viewer attached to the sideband socket.
        #[arg(long)]
        gui: bool,
    },
    /// Launch the optional cross-OS desktop shell window (requires `--features desktop`).
    Desktop {
        /// Profile identifier to activate on startup.
        #[arg(long, default_value = "default")]
        profile: String,
        /// Optional initial URL to open in the first tab.
        #[arg(long)]
        url: Option<String>,
        /// Initial window width in logical CSS pixels.
        #[arg(long, default_value_t = 1280)]
        width: u32,
        /// Initial window height in logical CSS pixels.
        #[arg(long, default_value_t = 720)]
        height: u32,
        /// Allow host fetches to loopback `http://` targets for local fixtures or tests.
        #[arg(long)]
        allow_loopback: bool,
        /// Permit degraded sandbox mode for site processes if Landlock is unsupported.
        #[arg(long)]
        allow_degraded_sandbox: bool,
        /// Presentation sideband and control transport override (`auto`, `unix`, or `loopback-tcp`; falls back to `AXP_DESKTOP_TRANSPORT`).
        #[arg(long)]
        transport: Option<String>,
    },
    /// Export a redacted single-page PDF 1.4 capture of a URL.
    Pdf {
        /// Target HTTP/HTTPS URL to export.
        url: String,
        /// Capture width in physical pixels.
        #[arg(long, default_value_t = 1280)]
        width: u32,
        /// Capture height in physical pixels.
        #[arg(long, default_value_t = 720)]
        height: u32,
        /// Destination PDF path.
        #[arg(short, long)]
        output: PathBuf,
        /// Allow fetches to loopback `http://` targets for local fixtures or tests.
        #[arg(long)]
        allow_loopback: bool,
        /// Optional outbound HTTP proxy URL (`http://[user:pass@]host:port`).
        #[arg(long)]
        proxy: Option<String>,
        /// Emit standard browser `User-Agent`, `Accept`, `Accept-Language`, and `sec-ch-ua*` headers.
        #[arg(long)]
        browser_headers: bool,
    },
    /// Record a redacted `YUV4MPEG2` (`.y4m`) video capture of a URL.
    Record {
        /// Target HTTP/HTTPS URL to record.
        url: String,
        /// Recording duration in seconds (`1..=60`).
        #[arg(long, default_value_t = 1)]
        duration_secs: u32,
        /// Frames per second (`1..=60`).
        #[arg(long, default_value_t = 5)]
        fps: u32,
        /// Capture width in physical pixels (even, `>= 2`).
        #[arg(long, default_value_t = 640)]
        width: u32,
        /// Capture height in physical pixels (even, `>= 2`).
        #[arg(long, default_value_t = 360)]
        height: u32,
        /// Destination `.y4m` file path.
        #[arg(short, long)]
        output: PathBuf,
        /// Allow fetches to loopback `http://` targets for local fixtures or tests.
        #[arg(long)]
        allow_loopback: bool,
        /// Optional outbound HTTP proxy URL (`http://[user:pass@]host:port`).
        #[arg(long)]
        proxy: Option<String>,
        /// Emit standard browser `User-Agent`, `Accept`, `Accept-Language`, and `sec-ch-ua*` headers.
        #[arg(long)]
        browser_headers: bool,
    },
    /// Capture an isolated tab audio mix to a RIFF/WAVE `.wav` file.
    Audio {
        /// Target HTTP/HTTPS URL to open.
        url: String,
        /// Audio duration in seconds (`1..=60`).
        #[arg(long, default_value_t = 1)]
        duration_secs: u32,
        /// Sample rate in Hz (`8000..=192000`).
        #[arg(long, default_value_t = 48_000)]
        sample_rate: u32,
        /// Destination `.wav` file path.
        #[arg(short, long)]
        output: PathBuf,
        /// Allow fetches to loopback `http://` targets for local fixtures or tests.
        #[arg(long)]
        allow_loopback: bool,
    },
    /// Negotiate a multimodal loopback stream and emit a JSON summary.
    Stream {
        /// Target HTTP/HTTPS URL to stream.
        url: String,
        /// Enable video track negotiation and redacted frame transmission.
        #[arg(long)]
        video: bool,
        /// Enable audio track negotiation.
        #[arg(long)]
        audio: bool,
        /// Maximum number of frames to transmit over loopback (`1..=100`).
        #[arg(long, default_value_t = 1)]
        max_frames: u32,
        /// Maximum frames per second (`1..=60`).
        #[arg(long, default_value_t = 15)]
        fps: u32,
        /// Allow fetches to loopback `http://` targets for local fixtures or tests.
        #[arg(long)]
        allow_loopback: bool,
    },
    /// Manage account-free encrypted profile sync.
    #[cfg(feature = "sync")]
    Sync(crate::sync_cli::SyncArgs),
    /// Manage installed MV3 extensions and evaluate DNR/content-script rules.
    #[cfg(feature = "ext")]
    Ext(crate::ext_cli::ExtArgs),
    /// Inspect opt-in AI posture or frame untrusted web content.
    #[cfg(feature = "ai")]
    Ai(crate::ai_cli::AiArgs),
    /// Print browser and AXP protocol version details.
    Version,
}

/// Run the CLI using process arguments.
pub fn run() -> ExitCode {
    axp_browser_sandbox::configure_process_allocator();
    run_from(std::env::args_os())
}

/// Run the CLI from an explicit argument iterator (testable entry point).
pub fn run_from<I, T>(args: I) -> ExitCode
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    let filtered = filter_launch_args(args);
    let cli = match Cli::try_parse_from(filtered) {
        Ok(parsed) => parsed,
        Err(err) => {
            let _ = err.print();
            return if err.exit_code() == 0 {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(2)
            };
        }
    };
    match cli.command {
        Some(cmd) => dispatch_command(cmd),
        #[cfg(feature = "desktop")]
        None => crate::desktop::run_desktop("default".to_owned(), None, 1280, 800, false, false),
        #[cfg(not(feature = "desktop"))]
        None => {
            let _ = <Cli as clap::CommandFactory>::command().print_help();
            println!();
            ExitCode::from(2)
        }
    }
}

fn filter_launch_args<I, T>(args: I) -> Vec<OsString>
where
    I: IntoIterator<Item = T>,
    T: Into<OsString>,
{
    args.into_iter()
        .enumerate()
        .filter_map(|(i, a)| {
            let os = a.into();
            (i == 0 || !os.to_str().is_some_and(|s| s.starts_with("-psn_"))).then_some(os)
        })
        .collect()
}

fn dispatch_command(command: Command) -> ExitCode {
    match command {
        Command::Version => {
            println!(
                "axp-browser {} (axp {})",
                env!("CARGO_PKG_VERSION"),
                axp_browser_host::host_protocol_version()
            );
            ExitCode::SUCCESS
        }
        Command::BenchCore { portal, fixture } => {
            crate::bench_core::run_bench_core(&portal, &fixture)
        }
        Command::RendererChild {
            ipc_fd,
            sandbox,
            allow_degraded_sandbox,
            allow_jit,
            parent_pid,
        } => crate::renderer_child::run_renderer_child(
            ipc_fd,
            sandbox,
            allow_degraded_sandbox,
            allow_jit,
            parent_pid,
        ),
        Command::Serve {
            socket,
            sideband_socket,
            multiprocess,
            sandbox,
            allow_degraded_sandbox,
            allow_jit,
            allow_loopback,
            proxy,
            browser_headers,
            data_dir,
            profile,
            enforce_agent_grants: _,
            unsafe_disable_grants,
            mcp,
            mcp_bootstrap_token,
        } => crate::serve::run_serve_with_sideband(
            socket,
            sideband_socket,
            multiprocess,
            sandbox,
            allow_degraded_sandbox,
            allow_jit,
            allow_loopback,
            proxy,
            browser_headers,
            data_dir,
            profile,
            !unsafe_disable_grants,
            mcp,
            mcp_bootstrap_token,
        ),
        other => dispatch_capture(other),
    }
}

fn dispatch_capture(command: Command) -> ExitCode {
    match command {
        Command::Extract {
            url,
            format,
            output,
            allow_loopback,
            max_nodes,
            proxy,
            browser_headers,
            no_browser_headers,
        } => {
            let use_browser_headers = browser_headers || !no_browser_headers;
            crate::extract::run_extract(
                url,
                format,
                output,
                allow_loopback,
                max_nodes,
                proxy,
                use_browser_headers,
            )
        }
        Command::Attach {
            session,
            socket,
            token,
            max_frames,
            dump_ppm,
            gui,
        } => crate::attach::run_attach(session, socket, token, max_frames, dump_ppm, gui),
        #[cfg(feature = "desktop")]
        Command::Desktop {
            profile,
            url,
            width,
            height,
            allow_loopback,
            allow_degraded_sandbox,
            transport,
        } => crate::desktop::run_desktop_with_transport_override(
            profile,
            url,
            width,
            height,
            allow_loopback,
            allow_degraded_sandbox,
            transport,
        ),
        #[cfg(not(feature = "desktop"))]
        Command::Desktop { .. } => disabled_feature("desktop"),
        Command::Viewer {
            sideband,
            token,
            dump_ppm,
            max_frames,
            input_events,
            send_key,
            send_text,
            click,
        } => dispatch_viewer(
            sideband,
            token,
            dump_ppm,
            max_frames,
            input_events,
            send_key,
            send_text,
            click,
        ),
        Command::Screenshot { .. } | Command::BenchUrl { .. } => dispatch_render_cmd(command),
        other => dispatch_media(other),
    }
}

fn dispatch_render_cmd(command: Command) -> ExitCode {
    match command {
        Command::Screenshot {
            url,
            target,
            full_page,
            selector,
            width,
            height,
            output,
            allow_loopback,
            allow_degraded_sandbox,
            proxy,
            browser_headers,
        } => crate::screenshot::run_screenshot(
            url,
            target,
            full_page,
            selector,
            width,
            height,
            output,
            allow_loopback,
            allow_degraded_sandbox,
            proxy,
            browser_headers,
        ),
        Command::BenchUrl {
            url,
            click,
            wait_for,
            numeric,
            timeout_secs,
            allow_loopback,
            allow_degraded_sandbox,
            proxy,
            browser_headers,
            #[cfg(feature = "bench-cpu-clock")]
            cpu_clock,
            #[cfg(feature = "site-replay")]
            replay_har,
            #[cfg(feature = "site-replay")]
            screenshot_out,
            #[cfg(feature = "site-replay")]
            user_agent,
            #[cfg(feature = "site-replay")]
            clock_start_ms,
            #[cfg(feature = "site-replay")]
            random_seed,
        } => crate::bench_url::run_bench_url(crate::bench_url::BenchUrlOptions {
            url,
            click,
            wait_for,
            numeric,
            timeout_secs,
            allow_loopback,
            allow_degraded_sandbox,
            proxy,
            browser_headers,
            #[cfg(feature = "bench-cpu-clock")]
            cpu_clock,
            #[cfg(feature = "site-replay")]
            replay_har,
            #[cfg(feature = "site-replay")]
            screenshot_out,
            #[cfg(feature = "site-replay")]
            user_agent,
            #[cfg(feature = "site-replay")]
            clock_start_ms,
            #[cfg(feature = "site-replay")]
            random_seed,
        }),
        other => dispatch_media(other),
    }
}

#[allow(clippy::too_many_arguments)]
fn dispatch_viewer(
    sideband: PathBuf,
    token: String,
    dump_ppm: Option<PathBuf>,
    max_frames: u32,
    input_events: Option<PathBuf>,
    send_key: Vec<String>,
    send_text: Vec<String>,
    click: Vec<String>,
) -> ExitCode {
    let mut events = Vec::new();
    if let Some(path) = input_events {
        match crate::viewer::parse_viewer_input_file(&path) {
            Ok(parsed) => events.extend(parsed),
            Err(err) => {
                eprintln!("axp-browser viewer: {err}");
                return ExitCode::from(2);
            }
        }
    }
    for coord in click {
        match crate::viewer::parse_click_coords(&coord) {
            Ok((x, y)) => {
                events.push(axp_browser_present::ViewerInputEvent::PointerDown { x, y, button: 0 });
                events.push(axp_browser_present::ViewerInputEvent::PointerUp { x, y, button: 0 });
            }
            Err(err) => {
                eprintln!("axp-browser viewer: {err}");
                return ExitCode::from(2);
            }
        }
    }
    for key in send_key {
        events.push(axp_browser_present::ViewerInputEvent::KeyDown { key });
    }
    for text in send_text {
        events.push(axp_browser_present::ViewerInputEvent::TextInput { text });
    }
    crate::viewer::run_viewer_with_input(sideband, token, dump_ppm, max_frames, events)
}

fn dispatch_media(command: Command) -> ExitCode {
    match command {
        #[cfg(feature = "media")]
        Command::Pdf {
            url,
            width,
            height,
            output,
            allow_loopback,
            proxy,
            browser_headers,
        } => crate::media_cli::run_pdf(
            url,
            width,
            height,
            output,
            allow_loopback,
            proxy,
            browser_headers,
        ),
        #[cfg(not(feature = "media"))]
        Command::Pdf { .. } => disabled_feature("media"),
        #[cfg(feature = "media")]
        Command::Record {
            url,
            duration_secs,
            fps,
            width,
            height,
            output,
            allow_loopback,
            proxy,
            browser_headers,
        } => crate::media_cli::run_record(
            url,
            duration_secs,
            fps,
            width,
            height,
            output,
            allow_loopback,
            proxy,
            browser_headers,
        ),
        #[cfg(not(feature = "media"))]
        Command::Record { .. } => disabled_feature("media"),
        #[cfg(feature = "media")]
        Command::Audio {
            url,
            duration_secs,
            sample_rate,
            output,
            allow_loopback,
        } => crate::media_cli::run_audio(url, duration_secs, sample_rate, output, allow_loopback),
        #[cfg(not(feature = "media"))]
        Command::Audio { .. } => disabled_feature("media"),
        #[cfg(feature = "media")]
        Command::Stream {
            url,
            video,
            audio,
            max_frames,
            fps,
            allow_loopback,
        } => crate::media_cli::run_stream(url, video, audio, max_frames, fps, allow_loopback),
        #[cfg(not(feature = "media"))]
        Command::Stream { .. } => disabled_feature("media"),
        #[cfg(feature = "sync")]
        Command::Sync(args) => crate::sync_cli::run_sync(args),
        #[cfg(feature = "ext")]
        Command::Ext(args) => crate::ext_cli::run_ext(args),
        #[cfg(feature = "ai")]
        Command::Ai(args) => crate::ai_cli::run_ai(args),
        _ => ExitCode::from(2),
    }
}

#[cfg(any(not(feature = "media"), not(feature = "desktop")))]
fn disabled_feature(feature: &str) -> ExitCode {
    eprintln!("{feature} is disabled in this headless build; rebuild with --features {feature}");
    ExitCode::from(2)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_bare_invocation_and_filters_psn_args() -> Result<(), clap::Error> {
        let bare = Cli::try_parse_from(["axp-browser"])?;
        assert_eq!(bare.command, None);

        let filtered = filter_launch_args(["axp-browser", "-psn_0_12345"]);
        assert_eq!(filtered, vec![OsString::from("axp-browser")]);
        let psn = Cli::try_parse_from(filtered)?;
        assert_eq!(psn.command, None);

        let kept = filter_launch_args(["axp-browser", "-psn_0_99", "version"]);
        let version = Cli::try_parse_from(kept)?;
        assert_eq!(version.command, Some(Command::Version));

        // argv[0] itself is never stripped even if it begins with "-psn_".
        let argv0 = filter_launch_args(["-psn_0_1"]);
        assert_eq!(argv0, vec![OsString::from("-psn_0_1")]);
        Ok(())
    }

    #[test]
    fn parses_version_and_serve_subcommands() -> Result<(), clap::Error> {
        let cli = Cli::try_parse_from(["axp-browser", "version"])?;
        assert_eq!(cli.command, Some(Command::Version));

        let serve = Cli::try_parse_from(["axp-browser", "serve", "--socket", "/tmp/axp.sock"])?;
        assert_eq!(
            serve.command,
            Some(Command::Serve {
                socket: Some(PathBuf::from("/tmp/axp.sock")),
                sideband_socket: None,
                multiprocess: false,
                sandbox: false,
                allow_degraded_sandbox: false,
                allow_jit: false,
                allow_loopback: false,
                proxy: None,
                browser_headers: false,
                data_dir: None,
                profile: "default".to_owned(),
                enforce_agent_grants: false,
                unsafe_disable_grants: false,
                mcp: false,
                mcp_bootstrap_token: None,
            })
        );
        let serve_mp = Cli::try_parse_from([
            "axp-browser",
            "serve",
            "--socket",
            "/tmp/axp.sock",
            "--multiprocess",
            "--sandbox",
            "--allow-degraded-sandbox",
            "--allow-loopback",
            "--data-dir",
            "/tmp/axp-data",
            "--profile",
            "work",
            "--enforce-agent-grants",
        ])?;
        assert_eq!(
            serve_mp.command,
            Some(Command::Serve {
                socket: Some(PathBuf::from("/tmp/axp.sock")),
                sideband_socket: None,
                multiprocess: true,
                sandbox: true,
                allow_degraded_sandbox: true,
                allow_jit: false,
                allow_loopback: true,
                proxy: None,
                browser_headers: false,
                data_dir: Some(PathBuf::from("/tmp/axp-data")),
                profile: "work".to_owned(),
                enforce_agent_grants: true,
                unsafe_disable_grants: false,
                mcp: false,
                mcp_bootstrap_token: None,
            })
        );
        let bench = Cli::try_parse_from([
            "axp-browser",
            "bench-core",
            "--portal",
            "http://127.0.0.1:9999",
            "--fixture",
            "B01",
        ])?;
        assert_eq!(
            bench.command,
            Some(Command::BenchCore {
                portal: "http://127.0.0.1:9999".to_owned(),
                fixture: "B01".to_owned(),
            })
        );
        Ok(())
    }

    #[test]
    fn parses_serve_proxy_subcommand() -> Result<(), clap::Error> {
        let serve_proxy = Cli::try_parse_from([
            "axp-browser",
            "serve",
            "--proxy",
            "http://127.0.0.1:8080",
            "--browser-headers",
        ])?;
        assert_eq!(
            serve_proxy.command,
            Some(Command::Serve {
                socket: None,
                sideband_socket: None,
                multiprocess: false,
                sandbox: false,
                allow_degraded_sandbox: false,
                allow_jit: false,
                allow_loopback: false,
                proxy: Some("http://127.0.0.1:8080".to_owned()),
                browser_headers: true,
                data_dir: None,
                profile: "default".to_owned(),
                enforce_agent_grants: false,
                unsafe_disable_grants: false,
                mcp: false,
                mcp_bootstrap_token: None,
            })
        );
        Ok(())
    }

    #[test]
    fn parses_viewer_subcommand() -> Result<(), clap::Error> {
        let viewer_default = Cli::try_parse_from([
            "axp-browser",
            "viewer",
            "--sideband",
            "/tmp/sideband.sock",
            "--token",
            "tok-123",
        ])?;
        assert_eq!(
            viewer_default.command,
            Some(Command::Viewer {
                sideband: PathBuf::from("/tmp/sideband.sock"),
                token: "tok-123".to_owned(),
                dump_ppm: None,
                max_frames: 1,
                input_events: None,
                send_key: Vec::new(),
                send_text: Vec::new(),
                click: Vec::new(),
            })
        );
        let viewer_full = Cli::try_parse_from([
            "axp-browser",
            "viewer",
            "--sideband",
            "/tmp/sideband.sock",
            "--token",
            "tok-123",
            "--dump-ppm",
            "/tmp/frame.ppm",
            "--max-frames",
            "5",
            "--input-events",
            "/tmp/events.jsonl",
            "--send-key",
            "Enter",
            "--send-text",
            "hi",
            "--click",
            "10,20",
        ])?;
        assert_eq!(
            viewer_full.command,
            Some(Command::Viewer {
                sideband: PathBuf::from("/tmp/sideband.sock"),
                token: "tok-123".to_owned(),
                dump_ppm: Some(PathBuf::from("/tmp/frame.ppm")),
                max_frames: 5,
                input_events: Some(PathBuf::from("/tmp/events.jsonl")),
                send_key: vec!["Enter".to_owned()],
                send_text: vec!["hi".to_owned()],
                click: vec!["10,20".to_owned()],
            })
        );
        Ok(())
    }

    #[test]
    fn parses_renderer_child_with_optional_parent_pid() -> Result<(), clap::Error> {
        let minimal = Cli::try_parse_from(["axp-browser", "renderer-child", "--ipc-fd", "3"])?;
        assert_eq!(
            minimal.command,
            Some(Command::RendererChild {
                ipc_fd: 3,
                sandbox: false,
                allow_degraded_sandbox: false,
                allow_jit: false,
                parent_pid: None,
            })
        );

        let full = Cli::try_parse_from([
            "axp-browser",
            "renderer-child",
            "--ipc-fd",
            "3",
            "--sandbox",
            "--allow-degraded-sandbox",
            "--allow-jit",
            "--parent-pid",
            "4242",
        ])?;
        assert_eq!(
            full.command,
            Some(Command::RendererChild {
                ipc_fd: 3,
                sandbox: true,
                allow_degraded_sandbox: true,
                allow_jit: true,
                parent_pid: Some(4242),
            })
        );

        let wide_handle: u64 = 0x0000_0001_0000_0040;
        let win64 = Cli::try_parse_from([
            "axp-browser",
            "renderer-child",
            "--ipc-fd",
            &wide_handle.to_string(),
        ])?;
        assert_eq!(
            win64.command,
            Some(Command::RendererChild {
                ipc_fd: wide_handle,
                sandbox: false,
                allow_degraded_sandbox: false,
                allow_jit: false,
                parent_pid: None,
            })
        );
        Ok(())
    }

    #[test]
    fn parses_allow_jit_flags() -> Result<(), clap::Error> {
        let serve = Cli::try_parse_from([
            "axp-browser",
            "serve",
            "--multiprocess",
            "--sandbox",
            "--allow-jit",
        ])?;
        assert!(matches!(
            serve.command,
            Some(Command::Serve {
                allow_jit: true,
                ..
            })
        ));
        let child = Cli::try_parse_from([
            "axp-browser",
            "renderer-child",
            "--ipc-fd",
            "3",
            "--sandbox",
            "--allow-jit",
        ])?;
        assert!(matches!(
            child.command,
            Some(Command::RendererChild {
                allow_jit: true,
                ..
            })
        ));
        Ok(())
    }

    #[test]
    fn parses_mcp_flags() -> Result<(), clap::Error> {
        let cli = Cli::try_parse_from([
            "axp-browser",
            "serve",
            "--mcp",
            "--mcp-bootstrap-token",
            "tok-secret-123",
        ])?;
        assert!(matches!(
            cli.command,
            Some(Command::Serve {
                mcp: true,
                mcp_bootstrap_token: Some(ref t),
                ..
            }) if t == "tok-secret-123"
        ));
        Ok(())
    }

    #[test]
    fn parses_extract_screenshot_and_attach_subcommands() -> Result<(), clap::Error> {
        let extract = Cli::try_parse_from([
            "axp-browser",
            "extract",
            "http://127.0.0.1:8080/page",
            "--format",
            "json",
            "-o",
            "/tmp/out.json",
            "--allow-loopback",
            "--max-nodes",
            "128",
        ])?;
        assert_eq!(
            extract.command,
            Some(Command::Extract {
                url: "http://127.0.0.1:8080/page".to_owned(),
                format: ExtractFormat::Json,
                output: Some(PathBuf::from("/tmp/out.json")),
                allow_loopback: true,
                max_nodes: 128,
                proxy: None,
                browser_headers: false,
                no_browser_headers: false,
            })
        );

        let extract_opts = Cli::try_parse_from([
            "axp-browser",
            "extract",
            "https://example.com",
            "--proxy",
            "http://127.0.0.1:8888",
            "--no-browser-headers",
        ])?;
        assert_eq!(
            extract_opts.command,
            Some(Command::Extract {
                url: "https://example.com".to_owned(),
                format: ExtractFormat::Markdown,
                output: None,
                allow_loopback: false,
                max_nodes: 512,
                proxy: Some("http://127.0.0.1:8888".to_owned()),
                browser_headers: false,
                no_browser_headers: true,
            })
        );
        Ok(())
    }

    #[test]
    fn parses_screenshot_and_attach_subcommands() -> Result<(), clap::Error> {
        let shot = Cli::try_parse_from([
            "axp-browser",
            "screenshot",
            "http://127.0.0.1:8080/page",
            "--full-page",
            "--width",
            "800",
            "--height",
            "600",
            "-o",
            "/tmp/shot.png",
            "--allow-loopback",
            "--proxy",
            "http://127.0.0.1:8888",
            "--browser-headers",
        ])?;
        assert_eq!(
            shot.command,
            Some(Command::Screenshot {
                url: "http://127.0.0.1:8080/page".to_owned(),
                target: ScreenshotTarget::Viewport,
                full_page: true,
                selector: None,
                width: 800,
                height: 600,
                output: PathBuf::from("/tmp/shot.png"),
                allow_loopback: true,
                allow_degraded_sandbox: false,
                proxy: Some("http://127.0.0.1:8888".to_owned()),
                browser_headers: true,
            })
        );

        // --full-page and --selector are mutually exclusive.
        assert!(
            Cli::try_parse_from([
                "axp-browser",
                "screenshot",
                "http://127.0.0.1:8080/page",
                "--full-page",
                "--selector",
                "#main",
                "-o",
                "/tmp/shot.png",
            ])
            .is_err()
        );

        let attach = Cli::try_parse_from([
            "axp-browser",
            "attach",
            "--session",
            "sess_01-a",
            "--socket",
            "/tmp/sess.sock",
            "--token",
            "tok",
            "--max-frames",
            "3",
            "--dump-ppm",
            "/tmp/frame.ppm",
        ])?;
        assert_eq!(
            attach.command,
            Some(Command::Attach {
                session: "sess_01-a".to_owned(),
                socket: Some(PathBuf::from("/tmp/sess.sock")),
                token: "tok".to_owned(),
                max_frames: 3,
                dump_ppm: Some(PathBuf::from("/tmp/frame.ppm")),
                gui: false,
            })
        );
        Ok(())
    }

    #[test]
    fn parses_screenshot_target_flag() -> Result<(), clap::Error> {
        let chrome_shot = Cli::try_parse_from([
            "axp-browser",
            "screenshot",
            "http://127.0.0.1:8080/page",
            "--target",
            "chrome",
            "-o",
            "/tmp/chrome.png",
        ])?;
        assert!(matches!(
            chrome_shot.command,
            Some(Command::Screenshot {
                target: ScreenshotTarget::Chrome,
                ..
            })
        ));

        let window_shot = Cli::try_parse_from([
            "axp-browser",
            "screenshot",
            "http://127.0.0.1:8080/page",
            "--target",
            "window",
            "-o",
            "/tmp/window.png",
        ])?;
        assert!(matches!(
            window_shot.command,
            Some(Command::Screenshot {
                target: ScreenshotTarget::Window,
                ..
            })
        ));
        Ok(())
    }

    #[test]
    fn parses_desktop_subcommand() -> Result<(), clap::Error> {
        let default_desktop = Cli::try_parse_from(["axp-browser", "desktop"])?;
        assert_eq!(
            default_desktop.command,
            Some(Command::Desktop {
                profile: "default".to_owned(),
                url: None,
                width: 1280,
                height: 720,
                allow_loopback: false,
                allow_degraded_sandbox: false,
                transport: None,
            })
        );

        let custom = Cli::try_parse_from([
            "axp-browser",
            "desktop",
            "--profile",
            "work",
            "--url",
            "https://example.com",
            "--width",
            "1440",
            "--height",
            "900",
            "--allow-loopback",
            "--transport",
            "loopback-tcp",
        ])?;
        assert_eq!(
            custom.command,
            Some(Command::Desktop {
                profile: "work".to_owned(),
                url: Some("https://example.com".to_owned()),
                width: 1440,
                height: 900,
                allow_loopback: true,
                allow_degraded_sandbox: false,
                transport: Some("loopback-tcp".to_owned()),
            })
        );
        Ok(())
    }

    #[test]
    fn parses_media_subcommands() -> Result<(), clap::Error> {
        let pdf = Cli::try_parse_from([
            "axp-browser",
            "pdf",
            "http://127.0.0.1:8080/page",
            "--width",
            "800",
            "--height",
            "600",
            "-o",
            "/tmp/out.pdf",
            "--allow-loopback",
            "--proxy",
            "http://127.0.0.1:8888",
            "--browser-headers",
        ])?;
        assert_eq!(
            pdf.command,
            Some(Command::Pdf {
                url: "http://127.0.0.1:8080/page".to_owned(),
                width: 800,
                height: 600,
                output: PathBuf::from("/tmp/out.pdf"),
                allow_loopback: true,
                proxy: Some("http://127.0.0.1:8888".to_owned()),
                browser_headers: true,
            })
        );

        let record = Cli::try_parse_from([
            "axp-browser",
            "record",
            "http://127.0.0.1:8080/page",
            "--duration-secs",
            "2",
            "--fps",
            "10",
            "--width",
            "320",
            "--height",
            "240",
            "-o",
            "/tmp/out.y4m",
            "--allow-loopback",
            "--proxy",
            "http://127.0.0.1:8888",
            "--browser-headers",
        ])?;
        assert_eq!(
            record.command,
            Some(Command::Record {
                url: "http://127.0.0.1:8080/page".to_owned(),
                duration_secs: 2,
                fps: 10,
                width: 320,
                height: 240,
                output: PathBuf::from("/tmp/out.y4m"),
                allow_loopback: true,
                proxy: Some("http://127.0.0.1:8888".to_owned()),
                browser_headers: true,
            })
        );
        Ok(())
    }

    #[test]
    fn parses_bench_url_audio_and_stream_subcommands() -> Result<(), clap::Error> {
        let bench_url = Cli::try_parse_from([
            "axp-browser",
            "bench-url",
            "https://example.com/bench",
            "--proxy",
            "http://127.0.0.1:8888",
            "--browser-headers",
        ])?;
        assert_eq!(
            bench_url.command,
            Some(Command::BenchUrl {
                url: "https://example.com/bench".to_owned(),
                click: None,
                wait_for: None,
                numeric: false,
                timeout_secs: 120,
                allow_loopback: false,
                allow_degraded_sandbox: false,
                proxy: Some("http://127.0.0.1:8888".to_owned()),
                browser_headers: true,
                #[cfg(feature = "bench-cpu-clock")]
                cpu_clock: false,
                #[cfg(feature = "site-replay")]
                replay_har: None,
                #[cfg(feature = "site-replay")]
                screenshot_out: None,
                #[cfg(feature = "site-replay")]
                user_agent: None,
                #[cfg(feature = "site-replay")]
                clock_start_ms: None,
                #[cfg(feature = "site-replay")]
                random_seed: None,
            })
        );

        let audio = Cli::try_parse_from([
            "axp-browser",
            "audio",
            "http://127.0.0.1:8080/page",
            "--duration-secs",
            "3",
            "--sample-rate",
            "16000",
            "-o",
            "/tmp/out.wav",
            "--allow-loopback",
        ])?;
        assert_eq!(
            audio.command,
            Some(Command::Audio {
                url: "http://127.0.0.1:8080/page".to_owned(),
                duration_secs: 3,
                sample_rate: 16_000,
                output: PathBuf::from("/tmp/out.wav"),
                allow_loopback: true,
            })
        );

        let stream = Cli::try_parse_from([
            "axp-browser",
            "stream",
            "http://127.0.0.1:8080/page",
            "--video",
            "--audio",
            "--max-frames",
            "4",
            "--fps",
            "30",
            "--allow-loopback",
        ])?;
        assert_eq!(
            stream.command,
            Some(Command::Stream {
                url: "http://127.0.0.1:8080/page".to_owned(),
                video: true,
                audio: true,
                max_frames: 4,
                fps: 30,
                allow_loopback: true,
            })
        );
        Ok(())
    }
}
