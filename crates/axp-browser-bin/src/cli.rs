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

/// Standalone AXP-native browser CLI.
#[derive(Debug, Parser)]
#[command(
    name = "axp-browser",
    version,
    about = "Standalone Rust browser serving AXP 1.0 natively"
)]
pub struct Cli {
    /// Subcommand to execute.
    #[command(subcommand)]
    pub command: Command,
}

/// Supported CLI subcommands.
#[derive(Debug, Subcommand, PartialEq, Eq)]
pub enum Command {
    /// Start the local AXP browser host service.
    Serve {
        /// Optional Unix socket path for the local AXP endpoint.
        #[arg(long)]
        socket: Option<PathBuf>,
        /// Run the renderer out-of-process under supervision.
        #[arg(long)]
        multiprocess: bool,
        /// Apply strict Linux renderer isolation (requires `--multiprocess`).
        #[arg(long)]
        sandbox: bool,
        /// Permit degraded sandbox mode if Landlock is unsupported (requires `--sandbox`).
        #[arg(long)]
        allow_degraded_sandbox: bool,
        /// Allow host fetches to loopback `http://` targets for local fixtures or tests.
        #[arg(long)]
        allow_loopback: bool,
        /// Optional directory for per-profile persistent storage (`profiles/<profile>/cookies.redb`, `receipts.redb`, `transfers/`).
        #[arg(long)]
        data_dir: Option<PathBuf>,
        /// Profile identifier for storage and site isolation.
        #[arg(long, default_value = "default")]
        profile: String,
    },
    /// Run the core renderer benchmark runner against a loopback portal fixture.
    BenchCore {
        /// Loopback portal base URL (e.g. `http://127.0.0.1:8080`).
        #[arg(long)]
        portal: String,
        /// Fixture identifier (`B01` through `B12`).
        #[arg(long)]
        fixture: String,
    },
    /// Run as an out-of-process renderer child bound to an inherited IPC descriptor.
    RendererChild {
        /// Inherited Unix domain socket file descriptor (`>= 3`).
        #[arg(long)]
        ipc_fd: i32,
        /// Apply the strict Linux renderer sandbox before serving IPC.
        #[arg(long)]
        sandbox: bool,
        /// Permit degraded sandbox mode if Landlock is unsupported (requires `--sandbox`).
        #[arg(long)]
        allow_degraded_sandbox: bool,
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
    },
    /// Capture a redacted headless screenshot of a URL to `.png` or `.ppm`.
    Screenshot {
        /// Target HTTP/HTTPS URL to capture.
        url: String,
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
    },
    /// Print browser and AXP protocol version details.
    Version,
}

/// Run the CLI using process arguments.
pub fn run() -> ExitCode {
    run_from(std::env::args_os())
}

/// Run the CLI from an explicit argument iterator (testable entry point).
pub fn run_from<I, T>(args: I) -> ExitCode
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    let cli = match Cli::try_parse_from(args) {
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
            parent_pid,
        } => crate::renderer_child::run_renderer_child(
            ipc_fd,
            sandbox,
            allow_degraded_sandbox,
            parent_pid,
        ),
        Command::Serve {
            socket,
            multiprocess,
            sandbox,
            allow_degraded_sandbox,
            allow_loopback,
            data_dir,
            profile,
        } => crate::serve::run_serve(
            socket,
            multiprocess,
            sandbox,
            allow_degraded_sandbox,
            allow_loopback,
            data_dir,
            profile,
        ),
        Command::Viewer {
            sideband,
            token,
            dump_ppm,
            max_frames,
        } => crate::viewer::run_viewer(sideband, token, dump_ppm, max_frames),
        Command::Extract {
            url,
            format,
            output,
            allow_loopback,
            max_nodes,
        } => crate::extract::run_extract(url, format, output, allow_loopback, max_nodes),
        Command::Screenshot {
            url,
            full_page,
            selector,
            width,
            height,
            output,
            allow_loopback,
        } => crate::screenshot::run_screenshot(
            url,
            full_page,
            selector,
            width,
            height,
            output,
            allow_loopback,
        ),
        Command::Attach {
            session,
            socket,
            token,
            max_frames,
            dump_ppm,
        } => crate::attach::run_attach(session, socket, token, max_frames, dump_ppm),
        Command::Desktop {
            profile,
            url,
            width,
            height,
            allow_loopback,
        } => run_desktop(profile, url, width, height, allow_loopback),
    }
}

#[cfg(feature = "desktop")]
fn run_desktop(
    profile: String,
    url: Option<String>,
    width: u32,
    height: u32,
    allow_loopback: bool,
) -> ExitCode {
    crate::desktop::run_desktop(profile, url, width, height, allow_loopback)
}

#[cfg(not(feature = "desktop"))]
fn run_desktop(
    _profile: String,
    _url: Option<String>,
    _width: u32,
    _height: u32,
    _allow_loopback: bool,
) -> ExitCode {
    eprintln!("desktop shell is disabled in this headless build; rebuild with --features desktop");
    ExitCode::from(2)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_version_and_serve_subcommands() -> Result<(), clap::Error> {
        let cli = Cli::try_parse_from(["axp-browser", "version"])?;
        assert_eq!(cli.command, Command::Version);

        let serve = Cli::try_parse_from(["axp-browser", "serve", "--socket", "/tmp/axp.sock"])?;
        assert_eq!(
            serve.command,
            Command::Serve {
                socket: Some(PathBuf::from("/tmp/axp.sock")),
                multiprocess: false,
                sandbox: false,
                allow_degraded_sandbox: false,
                allow_loopback: false,
                data_dir: None,
                profile: "default".to_owned(),
            }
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
        ])?;
        assert_eq!(
            serve_mp.command,
            Command::Serve {
                socket: Some(PathBuf::from("/tmp/axp.sock")),
                multiprocess: true,
                sandbox: true,
                allow_degraded_sandbox: true,
                allow_loopback: true,
                data_dir: Some(PathBuf::from("/tmp/axp-data")),
                profile: "work".to_owned(),
            }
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
            Command::BenchCore {
                portal: "http://127.0.0.1:9999".to_owned(),
                fixture: "B01".to_owned(),
            }
        );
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
            Command::Viewer {
                sideband: PathBuf::from("/tmp/sideband.sock"),
                token: "tok-123".to_owned(),
                dump_ppm: None,
                max_frames: 1,
            }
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
        ])?;
        assert_eq!(
            viewer_full.command,
            Command::Viewer {
                sideband: PathBuf::from("/tmp/sideband.sock"),
                token: "tok-123".to_owned(),
                dump_ppm: Some(PathBuf::from("/tmp/frame.ppm")),
                max_frames: 5,
            }
        );
        Ok(())
    }

    #[test]
    fn parses_renderer_child_with_optional_parent_pid() -> Result<(), clap::Error> {
        let minimal = Cli::try_parse_from(["axp-browser", "renderer-child", "--ipc-fd", "3"])?;
        assert_eq!(
            minimal.command,
            Command::RendererChild {
                ipc_fd: 3,
                sandbox: false,
                allow_degraded_sandbox: false,
                parent_pid: None,
            }
        );

        let full = Cli::try_parse_from([
            "axp-browser",
            "renderer-child",
            "--ipc-fd",
            "3",
            "--sandbox",
            "--allow-degraded-sandbox",
            "--parent-pid",
            "4242",
        ])?;
        assert_eq!(
            full.command,
            Command::RendererChild {
                ipc_fd: 3,
                sandbox: true,
                allow_degraded_sandbox: true,
                parent_pid: Some(4242),
            }
        );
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
            Command::Extract {
                url: "http://127.0.0.1:8080/page".to_owned(),
                format: ExtractFormat::Json,
                output: Some(PathBuf::from("/tmp/out.json")),
                allow_loopback: true,
                max_nodes: 128,
            }
        );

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
        ])?;
        assert_eq!(
            shot.command,
            Command::Screenshot {
                url: "http://127.0.0.1:8080/page".to_owned(),
                full_page: true,
                selector: None,
                width: 800,
                height: 600,
                output: PathBuf::from("/tmp/shot.png"),
                allow_loopback: true,
            }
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
            Command::Attach {
                session: "sess_01-a".to_owned(),
                socket: Some(PathBuf::from("/tmp/sess.sock")),
                token: "tok".to_owned(),
                max_frames: 3,
                dump_ppm: Some(PathBuf::from("/tmp/frame.ppm")),
            }
        );
        Ok(())
    }

    #[test]
    fn parses_desktop_subcommand() -> Result<(), clap::Error> {
        let default_desktop = Cli::try_parse_from(["axp-browser", "desktop"])?;
        assert_eq!(
            default_desktop.command,
            Command::Desktop {
                profile: "default".to_owned(),
                url: None,
                width: 1280,
                height: 720,
                allow_loopback: false,
            }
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
        ])?;
        assert_eq!(
            custom.command,
            Command::Desktop {
                profile: "work".to_owned(),
                url: Some("https://example.com".to_owned()),
                width: 1440,
                height: 900,
                allow_loopback: true,
            }
        );
        Ok(())
    }
}
