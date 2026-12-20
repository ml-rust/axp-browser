//! CLI subcommand definitions and execution for `axp-browser ai`.

use std::process::ExitCode;

use axp_browser_host::{ai_frame_content, ai_status};
use clap::{Args, ValueEnum};

/// Action verbs accepted by `axp-browser ai`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum AiAction {
    /// Print default opt-in AI posture and supported execution modes.
    Status,
    /// Wrap untrusted page text in a prompt-injection isolation boundary.
    Frame,
}

/// Arguments accepted by `axp-browser ai`.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct AiArgs {
    /// AI operation to execute.
    #[arg(value_enum)]
    pub action: AiAction,
    /// Page origin or URL string (used by `frame`).
    #[arg(long, default_value = "")]
    pub origin: String,
    /// Page title string (used by `frame`).
    #[arg(long, default_value = "")]
    pub title: String,
    /// Untrusted page text body (used by `frame`).
    #[arg(long, default_value = "")]
    pub text: String,
}

/// Execute `axp-browser ai` and print status JSON or framed prompt output.
pub fn run_ai(args: AiArgs) -> ExitCode {
    match args.action {
        AiAction::Status => {
            let report = ai_status();
            match serde_json::to_string_pretty(&report) {
                Ok(json) => {
                    println!("{json}");
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    eprintln!("ai error: {err}");
                    ExitCode::from(1)
                }
            }
        }
        AiAction::Frame => {
            let framed = ai_frame_content(&args.origin, &args.title, &args.text);
            println!("{framed}");
            ExitCode::SUCCESS
        }
    }
}
