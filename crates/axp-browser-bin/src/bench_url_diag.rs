//! Per-frame timeout diagnostics collection and formatting for `axp-browser bench-url`.

use axp_browser_host::SocketPairAdapter;
use serde::Serialize;

/// Per-frame diagnostic snapshot emitted when `bench-url` times out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FrameTimeoutDiagnostic {
    /// Frame URL (document URL or `about:blank`).
    pub url: String,
    /// Current `document.readyState` value (`"loading"`, `"interactive"`, or `"complete"`).
    pub ready_state: String,
    /// First JavaScript error recorded on this frame, if any.
    pub first_script_error: Option<String>,
    /// Most recent JavaScript error recorded on this frame, if any.
    pub last_script_error: Option<String>,
    /// Unhandled promise rejection reasons recorded on this frame.
    pub unhandled_rejections: Vec<String>,
    /// `console.error(...)` messages recorded on this frame.
    pub console_errors: Vec<String>,
    /// Open/in-flight request URLs known to this frame.
    pub open_requests: Vec<String>,
}

/// Collect per-frame diagnostics from the renderer and host when `bench-url` times out.
pub(crate) async fn collect_timeout_diagnostics(
    adapter: &SocketPairAdapter,
    frame_id: u64,
    first_script_error: Option<&str>,
    last_script_error: Option<&str>,
) -> Vec<FrameTimeoutDiagnostic> {
    let raw = adapter
        .query_frame_diagnostics(frame_id)
        .await
        .unwrap_or_default();
    let mut out: Vec<FrameTimeoutDiagnostic> = raw
        .into_iter()
        .enumerate()
        .map(|(idx, f)| FrameTimeoutDiagnostic {
            url: f.url,
            ready_state: f.ready_state,
            first_script_error: f.first_script_error.or_else(|| {
                if idx == 0 {
                    first_script_error.map(str::to_owned)
                } else {
                    None
                }
            }),
            last_script_error: f.last_script_error.or_else(|| {
                if idx == 0 {
                    last_script_error.map(str::to_owned)
                } else {
                    None
                }
            }),
            unhandled_rejections: f.unhandled_rejections,
            console_errors: f.console_errors,
            open_requests: f.open_requests,
        })
        .collect();
    let host_in_flight = adapter.in_flight_fetch_count(frame_id);
    if let Some(top) = out.first_mut()
        && host_in_flight > 0
        && top.open_requests.is_empty()
    {
        top.open_requests
            .push(format!("{host_in_flight} in-flight host request(s)"));
    }
    out
}

/// Emit a concise per-frame timeout diagnostic summary to `stderr`.
pub(crate) fn print_timeout_diagnostics(diags: &[FrameTimeoutDiagnostic]) {
    eprintln!(
        "axp-browser bench-url: timeout diagnostics ({} frame(s)):",
        diags.len()
    );
    for (idx, f) in diags.iter().enumerate() {
        eprintln!(
            "  frame[{idx}] url={} readyState={} open_requests={}",
            f.url,
            f.ready_state,
            f.open_requests.len()
        );
        if let Some(ref err) = f.first_script_error {
            eprintln!("    first_script_error: {err}");
        }
        if let Some(ref err) = f.last_script_error {
            eprintln!("    last_script_error: {err}");
        }
        for rej in &f.unhandled_rejections {
            eprintln!("    unhandled_rejection: {rej}");
        }
        for ce in &f.console_errors {
            eprintln!("    console_error: {ce}");
        }
        for req in &f.open_requests {
            eprintln!("    open_request: {req}");
        }
    }
}
