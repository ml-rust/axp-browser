//! CLI subcommand definitions and execution for `axp-browser ext`.

use std::path::PathBuf;
use std::process::ExitCode;

use axp_browser_proto::BROWSER_EXTENSIONS;
use clap::{Args, ValueEnum};
use serde_json::{Value, json};

use crate::host_cli::EphemeralHost;

const EXT_BUILD_ID: &str = concat!("axp-browser-", env!("CARGO_PKG_VERSION"));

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
    let params = build_ext_params(args)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|err| (1, format!("failed to build tokio runtime: {err}")))?;
    let response = runtime
        .block_on(async {
            let host = EphemeralHost::spawn(EXT_BUILD_ID, false, false, None, false).await?;
            let res = host.call(BROWSER_EXTENSIONS, &params).await;
            host.shutdown().await;
            res
        })
        .map_err(|err| (1, err))?;
    let output = match args.action {
        ExtAction::List => response.get("extensions").cloned().unwrap_or(response),
        ExtAction::InstallMv3 => response.get("extension").cloned().unwrap_or(response),
        ExtAction::Uninstall => json!({
            "id": response.get("id").cloned().unwrap_or(Value::Null),
            "removed": response.get("removed").cloned().unwrap_or(Value::Bool(false)),
        }),
        ExtAction::CheckUrl => response,
    };
    serde_json::to_string_pretty(&output).map_err(|err| (1, err.to_string()))
}

fn build_ext_params(args: &ExtArgs) -> Result<Value, (u8, String)> {
    let data_dir = args.data_dir.display().to_string();
    match args.action {
        ExtAction::List => Ok(json!({
            "action": "list",
            "data_dir": data_dir,
        })),
        ExtAction::InstallMv3 => {
            let manifest = args
                .manifest
                .as_deref()
                .ok_or_else(|| (2, "--manifest is required for ext install-mv3".to_owned()))?;
            let mut params = json!({
                "action": "install_mv3",
                "data_dir": data_dir,
                "manifest_path": manifest.display().to_string(),
            });
            if let Some(rules) = args.rules.as_deref() {
                params["rules_path"] = Value::String(rules.display().to_string());
            }
            Ok(params)
        }
        ExtAction::Uninstall => {
            let id = args
                .id
                .as_deref()
                .ok_or_else(|| (2, "--id is required for ext uninstall".to_owned()))?;
            Ok(json!({
                "action": "uninstall",
                "data_dir": data_dir,
                "id": id,
            }))
        }
        ExtAction::CheckUrl => {
            let url = args
                .url
                .as_deref()
                .ok_or_else(|| (2, "--url is required for ext check-url".to_owned()))?;
            Ok(json!({
                "action": "check_url",
                "data_dir": data_dir,
                "url": url,
            }))
        }
    }
}
