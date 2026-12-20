//! Attach viewer command (`axp-browser attach`) for live sideband sessions.

use std::path::PathBuf;
use std::process::ExitCode;

use crate::viewer::run_viewer_async;

/// Validate a session identifier against `[a-zA-Z0-9_-]{1,64}`.
pub fn validate_session_id(session: &str) -> Result<(), String> {
    if session.is_empty() || session.len() > 64 {
        return Err("session id must be 1..=64 characters".to_owned());
    }
    if !session
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err("session id may only contain ASCII letters, digits, '_', or '-'".to_owned());
    }
    Ok(())
}

/// Resolve the sideband socket path for `session` from `--socket`,
/// `XDG_RUNTIME_DIR`, or `/tmp`.
#[must_use]
pub fn resolve_attach_socket_path(session: &str, socket: Option<PathBuf>) -> PathBuf {
    if let Some(path) = socket {
        return path;
    }
    if let Some(runtime_dir) = std::env::var_os("XDG_RUNTIME_DIR")
        && !runtime_dir.is_empty()
    {
        return PathBuf::from(runtime_dir)
            .join("axp-browser")
            .join(format!("{session}.sock"));
    }
    PathBuf::from("/tmp")
        .join("axp-browser")
        .join(format!("{session}.sock"))
}

/// Run the `axp-browser attach` CLI command.
pub fn run_attach(
    session: String,
    socket: Option<PathBuf>,
    token: String,
    max_frames: u32,
    dump_ppm: Option<PathBuf>,
) -> ExitCode {
    if let Err(err) = validate_session_id(&session) {
        eprintln!("axp-browser attach: {err}");
        return ExitCode::from(2);
    }
    if token.is_empty() {
        eprintln!("axp-browser attach: --token must not be empty");
        return ExitCode::from(2);
    }
    if max_frames == 0 {
        eprintln!("axp-browser attach: --max-frames must be >= 1");
        return ExitCode::from(2);
    }

    let explicit_socket = socket.is_some();
    let socket_path = resolve_attach_socket_path(&session, socket);
    #[cfg(unix)]
    if !explicit_socket
        && let Some(parent) = socket_path.parent()
        && let Err(err) = axp_browser_present::validate_sideband_dir(parent)
    {
        eprintln!(
            "axp-browser attach: unsafe sideband directory {}: {err}",
            parent.display()
        );
        return ExitCode::from(2);
    }
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("failed to build tokio runtime: {err}");
            return ExitCode::from(1);
        }
    };

    match runtime.block_on(run_viewer_async(
        &socket_path,
        &token,
        dump_ppm.as_deref(),
        max_frames,
    )) {
        Ok(summary) => match serde_json::to_string(&summary) {
            Ok(json) => {
                println!("{json}");
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("axp-browser attach failed to serialize summary: {err}");
                ExitCode::from(1)
            }
        },
        Err(err) => {
            eprintln!("axp-browser attach failed: {err}");
            ExitCode::from(1)
        }
    }
}
