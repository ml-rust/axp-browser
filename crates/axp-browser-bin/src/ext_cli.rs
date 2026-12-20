//! CLI subcommand definitions and execution for `axp-browser ext`.

use std::path::PathBuf;
use std::process::ExitCode;

use axp_browser_host::{ext_check_url, ext_install_mv3, ext_list, ext_uninstall};
use clap::{Args, ValueEnum};

/// Action verbs accepted by `axp-browser ext`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ExtAction {
    /// List installed extensions in the registry.
    List,
    /// Validate and install a Manifest V3 package and optional DNR rules.
    InstallMv3,
    /// Remove an installed extension by identifier.
    Uninstall,
    /// Evaluate DNR rules and content script matches for a URL.
    CheckUrl,
}

/// Arguments accepted by `axp-browser ext`.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct ExtArgs {
    /// Extension management operation to execute.
    #[arg(value_enum)]
    pub action: ExtAction,
    /// Base data directory holding `extensions/registry.json`.
    #[arg(long, default_value = ".axp-browser")]
    pub data_dir: PathBuf,
    /// Path to the Manifest V3 `manifest.json` file (required for `install-mv3`).
    #[arg(long)]
    pub manifest: Option<PathBuf>,
    /// Optional path to a JSON array of MV3 `declarativeNetRequest` rules.
    #[arg(long)]
    pub rules: Option<PathBuf>,
    /// Extension identifier (required for `uninstall`).
    #[arg(long)]
    pub id: Option<String>,
    /// Target URL to evaluate (required for `check-url`).
    #[arg(long)]
    pub url: Option<String>,
}

/// Execute `axp-browser ext` and print structured JSON output to stdout.
pub fn run_ext(args: ExtArgs) -> ExitCode {
    match execute_ext(&args) {
        Ok(output) => {
            println!("{output}");
            ExitCode::SUCCESS
        }
        Err((code, msg)) => {
            eprintln!("ext error: {msg}");
            ExitCode::from(code)
        }
    }
}

fn execute_ext(args: &ExtArgs) -> Result<String, (u8, String)> {
    match args.action {
        ExtAction::List => {
            let list = ext_list(&args.data_dir).map_err(|err| (1, err.to_string()))?;
            serde_json::to_string_pretty(&list).map_err(|err| (1, err.to_string()))
        }
        ExtAction::InstallMv3 => {
            let manifest = args
                .manifest
                .as_deref()
                .ok_or_else(|| (2, "--manifest is required for ext install-mv3".to_owned()))?;
            let summary = ext_install_mv3(&args.data_dir, manifest, args.rules.as_deref())
                .map_err(|err| (1, err.to_string()))?;
            serde_json::to_string_pretty(&summary).map_err(|err| (1, err.to_string()))
        }
        ExtAction::Uninstall => {
            let id = args
                .id
                .as_deref()
                .ok_or_else(|| (2, "--id is required for ext uninstall".to_owned()))?;
            let removed = ext_uninstall(&args.data_dir, id).map_err(|err| (1, err.to_string()))?;
            let payload = serde_json::json!({
                "id": id,
                "removed": removed,
            });
            serde_json::to_string_pretty(&payload).map_err(|err| (1, err.to_string()))
        }
        ExtAction::CheckUrl => {
            let url = args
                .url
                .as_deref()
                .ok_or_else(|| (2, "--url is required for ext check-url".to_owned()))?;
            let report = ext_check_url(&args.data_dir, url).map_err(|err| (1, err.to_string()))?;
            serde_json::to_string_pretty(&report).map_err(|err| (1, err.to_string()))
        }
    }
}
