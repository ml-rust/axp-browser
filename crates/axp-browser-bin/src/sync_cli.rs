//! CLI subcommand definitions and execution for `axp-browser sync`.

use std::fmt;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use axp_browser_host::{SyncBackendChoice, sync_init, sync_pull, sync_push, sync_status};
use clap::{Args, ValueEnum};

/// Supported sync storage backend selectors for the CLI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum SyncBackendKind {
    /// Local filesystem directory backend.
    Local,
    /// Remote WebDAV collection backend.
    Webdav,
    /// Self-hosted HTTP(S) REST sync backend.
    Http,
    /// Authenticated LAN peer-to-peer pairing backend.
    Lan,
}

/// Action verbs accepted by `axp-browser sync`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum SyncAction {
    /// Print persisted initialization and cursor state for the profile.
    Status,
    /// Initialize per-profile encryption key and checkpoint metadata.
    Init,
    /// Encrypt and push a new delta segment to the selected backend.
    Push,
    /// Pull, decrypt, and merge unseen segments from the selected backend.
    Pull,
}

/// Arguments accepted by `axp-browser sync`.
#[derive(Clone, PartialEq, Eq, Args)]
pub struct SyncArgs {
    /// Sync operation to execute.
    #[arg(value_enum)]
    pub action: SyncAction,
    /// Base data directory holding `profiles/<profile>/sync/`.
    #[arg(long, default_value = ".axp-browser")]
    pub data_dir: PathBuf,
    /// Profile identifier to operate on.
    #[arg(long, default_value = "default")]
    pub profile: String,
    /// Local device identifier (used by `init`).
    #[arg(long, default_value = "cli-device")]
    pub device: String,
    /// Sync backend type (`local`, `webdav`, `http`, or `lan`).
    #[arg(long, value_enum)]
    pub backend: Option<SyncBackendKind>,
    /// Segment directory path for `--backend local`.
    #[arg(long)]
    pub dir: Option<PathBuf>,
    /// Base URL for `--backend webdav` or `--backend http`.
    #[arg(long)]
    pub url: Option<String>,
    /// Optional bearer token for `--backend webdav` or `--backend http`.
    #[arg(long)]
    pub token: Option<String>,
    /// Peer socket address (`ip:port`) for `--backend lan`.
    #[arg(long)]
    pub pair_addr: Option<String>,
    /// 32-character hex pairing code for `--backend lan`.
    #[arg(long)]
    pub pair_code: Option<String>,
    /// Allow plaintext `http://` only for loopback hosts.
    #[arg(long)]
    pub allow_loopback_http: bool,
}

impl fmt::Debug for SyncArgs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SyncArgs")
            .field("action", &self.action)
            .field("data_dir", &self.data_dir)
            .field("profile", &self.profile)
            .field("device", &self.device)
            .field("backend", &self.backend)
            .field("dir", &self.dir)
            .field("url", &self.url)
            .field("token", &self.token.as_ref().map(|_| "[REDACTED]"))
            .field("pair_addr", &self.pair_addr)
            .field("pair_code", &self.pair_code.as_ref().map(|_| "[REDACTED]"))
            .field("allow_loopback_http", &self.allow_loopback_http)
            .finish()
    }
}

/// Execute `axp-browser sync` and print structured JSON output to stdout.
pub fn run_sync(args: SyncArgs) -> ExitCode {
    match execute_sync(&args) {
        Ok(output) => {
            println!("{output}");
            ExitCode::SUCCESS
        }
        Err((code, msg)) => {
            eprintln!("sync error: {msg}");
            ExitCode::from(code)
        }
    }
}

fn execute_sync(args: &SyncArgs) -> Result<String, (u8, String)> {
    match args.action {
        SyncAction::Status => {
            let report =
                sync_status(&args.data_dir, &args.profile).map_err(|err| (1, err.to_string()))?;
            serde_json::to_string_pretty(&report).map_err(|err| (1, err.to_string()))
        }
        SyncAction::Init => {
            let report = sync_init(&args.data_dir, &args.profile, &args.device)
                .map_err(|err| (1, err.to_string()))?;
            serde_json::to_string_pretty(&report).map_err(|err| (1, err.to_string()))
        }
        SyncAction::Push => {
            let backend = resolve_backend(args)?;
            let now_ms = current_time_ms();
            let report = sync_push(&args.data_dir, &args.profile, backend, now_ms)
                .map_err(|err| (1, err.to_string()))?;
            serde_json::to_string_pretty(&report).map_err(|err| (1, err.to_string()))
        }
        SyncAction::Pull => {
            let backend = resolve_backend(args)?;
            let now_ms = current_time_ms();
            let report = sync_pull(&args.data_dir, &args.profile, backend, now_ms)
                .map_err(|err| (1, err.to_string()))?;
            serde_json::to_string_pretty(&report).map_err(|err| (1, err.to_string()))
        }
    }
}

fn resolve_backend(args: &SyncArgs) -> Result<SyncBackendChoice, (u8, String)> {
    let kind = args
        .backend
        .ok_or_else(|| (2, "--backend is required for sync push/pull".to_owned()))?;
    match kind {
        SyncBackendKind::Local => {
            let dir = args
                .dir
                .clone()
                .ok_or_else(|| (2, "--dir is required for --backend local".to_owned()))?;
            Ok(SyncBackendChoice::Local { dir })
        }
        SyncBackendKind::Webdav => {
            let url = args
                .url
                .clone()
                .ok_or_else(|| (2, "--url is required for --backend webdav".to_owned()))?;
            Ok(SyncBackendChoice::WebDav {
                url,
                token: args.token.clone(),
                allow_loopback_http: args.allow_loopback_http,
            })
        }
        SyncBackendKind::Http => {
            let url = args
                .url
                .clone()
                .ok_or_else(|| (2, "--url is required for --backend http".to_owned()))?;
            Ok(SyncBackendChoice::Http {
                url,
                token: args.token.clone(),
                allow_loopback_http: args.allow_loopback_http,
            })
        }
        SyncBackendKind::Lan => {
            let addr = args
                .pair_addr
                .clone()
                .ok_or_else(|| (2, "--pair-addr is required for --backend lan".to_owned()))?;
            let pairing_code = args
                .pair_code
                .clone()
                .ok_or_else(|| (2, "--pair-code is required for --backend lan".to_owned()))?;
            Ok(SyncBackendChoice::Lan { addr, pairing_code })
        }
    }
}

fn current_time_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|dur| u64::try_from(dur.as_millis()).ok())
        .unwrap_or(0)
}
