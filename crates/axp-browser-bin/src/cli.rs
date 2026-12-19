//! CLI argument parsing and command dispatch for `axp-browser`.

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};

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
    },
    /// Run the core renderer benchmark runner against a loopback portal fixture.
    BenchCore {
        /// Loopback portal base URL (e.g. `http://127.0.0.1:8080`).
        #[arg(long)]
        portal: String,
        /// Fixture identifier (`B01`, `B02`, or `B03`).
        #[arg(long)]
        fixture: String,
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
        Command::BenchCore { portal, fixture } => crate::bench::run_bench_core(&portal, &fixture),
        Command::Serve { socket } => {
            let target = socket.map_or_else(
                || "default local socket".to_owned(),
                |p| p.display().to_string(),
            );
            eprintln!(
                "axp-browser serve ({target}) is not yet active; engine runtime is on the roadmap"
            );
            ExitCode::from(1)
        }
    }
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
                socket: Some(PathBuf::from("/tmp/axp.sock"))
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
        Ok(())
    }
}
