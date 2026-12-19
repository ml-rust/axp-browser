//! Out-of-process renderer child entrypoint (`axp-browser renderer-child`).

use std::process::ExitCode;

/// Adopt the inherited IPC socket descriptor, optionally apply the Linux sandbox,
/// and serve `CoreRenderer` commands until the host closes the transport.
#[cfg(unix)]
pub fn run_renderer_child(ipc_fd: i32, sandbox: bool, parent_pid: Option<u32>) -> ExitCode {
    match run_renderer_child_inner(ipc_fd, sandbox, parent_pid) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("axp-browser renderer-child failed: {err}");
            ExitCode::from(1)
        }
    }
}

/// Reject `renderer-child` on non-Unix platforms.
#[cfg(not(unix))]
pub fn run_renderer_child(_ipc_fd: i32, _sandbox: bool, _parent_pid: Option<u32>) -> ExitCode {
    eprintln!("axp-browser renderer-child requires a Unix platform");
    ExitCode::from(1)
}

#[cfg(unix)]
fn run_renderer_child_inner(
    ipc_fd: i32,
    sandbox: bool,
    parent_pid: Option<u32>,
) -> Result<(), String> {
    use std::os::fd::AsRawFd as _;

    use axp_browser_engine_core::CoreRenderer;
    use axp_browser_host::DEFAULT_RENDERER_BUILD_ID;
    use axp_browser_ipc::{FramedTransport, adopt_inherited_stream};
    use axp_browser_sandbox::{SandboxApplyOptions, SandboxProfile, apply_renderer_sandbox};

    let stream = adopt_inherited_stream(ipc_fd)
        .map_err(|err| format!("failed to adopt inherited ipc fd {ipc_fd}: {err}"))?;
    stream
        .set_nonblocking(true)
        .map_err(|err| format!("failed to set ipc stream non-blocking: {err}"))?;

    if sandbox {
        let profile = SandboxProfile::default();
        let options = match parent_pid {
            Some(ppid) => SandboxApplyOptions::strict().with_expected_parent_pid(ppid),
            None => SandboxApplyOptions::strict(),
        };
        let raw_fd = u32::try_from(stream.as_raw_fd())
            .map_err(|_| "adopted ipc fd is negative".to_owned())?;
        let max_kept_fd = raw_fd.max(2);
        apply_renderer_sandbox(&profile, &options, max_kept_fd)
            .map_err(|err| format!("failed to apply renderer sandbox: {err}"))?;
    }

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|err| format!("failed to build renderer tokio runtime: {err}"))?;

    runtime.block_on(async move {
        let tokio_stream = tokio::net::UnixStream::from_std(stream)
            .map_err(|err| format!("failed to register ipc stream with tokio: {err}"))?;
        let mut renderer = CoreRenderer::new();
        renderer
            .serve_loop(
                FramedTransport::new(tokio_stream),
                DEFAULT_RENDERER_BUILD_ID,
            )
            .await
            .map_err(|err| err.to_string())
    })
}
