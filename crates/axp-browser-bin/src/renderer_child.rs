//! Out-of-process renderer child entrypoint (`axp-browser renderer-child`).

use std::process::ExitCode;

/// Adopt the inherited IPC socket descriptor, optionally apply the Linux sandbox,
/// and serve `CoreRenderer` commands until the host closes the transport.
#[cfg(unix)]
pub fn run_renderer_child(
    ipc_fd: u64,
    sandbox: bool,
    allow_degraded_sandbox: bool,
    allow_jit: bool,
    parent_pid: Option<u32>,
) -> ExitCode {
    match run_renderer_child_inner(
        ipc_fd,
        sandbox,
        allow_degraded_sandbox,
        allow_jit,
        parent_pid,
    ) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("axp-browser renderer-child failed: {err}");
            ExitCode::from(1)
        }
    }
}

/// Adopt the inherited Windows Named Pipe handle, optionally apply the cross-OS
/// Windows sandbox, and serve `CoreRenderer` commands until the host closes the transport.
#[cfg(windows)]
pub fn run_renderer_child(
    ipc_fd: u64,
    sandbox: bool,
    allow_degraded_sandbox: bool,
    allow_jit: bool,
    parent_pid: Option<u32>,
) -> ExitCode {
    match run_renderer_child_windows(
        ipc_fd,
        sandbox,
        allow_degraded_sandbox,
        allow_jit,
        parent_pid,
    ) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("axp-browser renderer-child failed: {err}");
            ExitCode::from(1)
        }
    }
}

/// Reject `renderer-child` on platforms without native IPC adoption support.
#[cfg(not(any(unix, windows)))]
pub fn run_renderer_child(
    _ipc_fd: u64,
    _sandbox: bool,
    _allow_degraded_sandbox: bool,
    _allow_jit: bool,
    _parent_pid: Option<u32>,
) -> ExitCode {
    eprintln!("axp-browser renderer-child is unsupported on this platform");
    ExitCode::from(1)
}

#[cfg(windows)]
fn run_renderer_child_windows(
    ipc_handle: u64,
    sandbox: bool,
    allow_degraded_sandbox: bool,
    allow_jit: bool,
    _parent_pid: Option<u32>,
) -> Result<(), String> {
    use axp_browser_engine_core::CoreRenderer;
    use axp_browser_host::DEFAULT_RENDERER_BUILD_ID;
    use axp_browser_ipc::{FramedTransport, adopt_inherited_pipe_handle};
    use axp_browser_sandbox::SandboxProfile;

    if allow_degraded_sandbox && !sandbox {
        return Err("--allow-degraded-sandbox requires --sandbox".to_owned());
    }
    let raw_handle = usize::try_from(ipc_handle)
        .map_err(|_| format!("invalid inherited Windows pipe handle {ipc_handle}"))?;
    if raw_handle == 0 {
        return Err("invalid null inherited Windows pipe handle".to_owned());
    }

    if sandbox {
        let profile = SandboxProfile {
            allow_jit,
            ..SandboxProfile::default()
        };
        let report = axp_browser_sandbox::apply_cross_os_sandbox(&profile)
            .map_err(|err| format!("failed to apply Windows renderer sandbox: {err}"))?;
        if !report.is_enforced() {
            return Err(format!(
                "Windows renderer sandbox did not report enforced status: {:?}",
                report.status
            ));
        }
    }

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()
        .map_err(|err| format!("failed to build renderer Tokio runtime: {err}"))?;

    rt.block_on(async move {
        let stream = adopt_inherited_pipe_handle(raw_handle)
            .map_err(|err| format!("failed to adopt inherited pipe handle {raw_handle}: {err}"))?;
        let mut renderer = CoreRenderer::new();
        renderer.set_allow_jit(if sandbox { allow_jit } else { true });
        renderer
            .serve_loop(FramedTransport::new(stream), DEFAULT_RENDERER_BUILD_ID)
            .await
            .map_err(|err| err.to_string())
    })
}

#[cfg(target_os = "linux")]
const MAX_PRELOADED_SYSTEM_FONTS: usize = 4;

#[cfg(target_os = "linux")]
const SYSTEM_FONT_CANDIDATES: &[(&str, u16, bool, &str)] = &[
    (
        "DejaVu Sans",
        400,
        false,
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    ),
    (
        "Liberation Sans",
        400,
        false,
        "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
    ),
    (
        "Noto Sans",
        400,
        false,
        "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
    ),
    (
        "DejaVu Sans",
        700,
        false,
        "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
    ),
];

#[cfg(target_os = "linux")]
fn load_renderer_font_slab() -> Option<axp_browser_ipc::SharedFontSlab> {
    use axp_browser_engine_core::BUNDLED_ORLO_FONTS;
    use axp_browser_ipc::{SharedFontSlab, SharedFontSlabBuilder};

    let mut builder = SharedFontSlabBuilder::new();
    let mut total_loaded = 0usize;
    for face in BUNDLED_ORLO_FONTS {
        if face.bytes.is_empty() {
            continue;
        }
        if builder
            .add_font(face.family, face.weight, face.italic, face.bytes)
            .is_ok()
        {
            total_loaded += 1;
        }
    }

    let mut system_loaded = 0usize;
    for &(family, weight, italic, path) in SYSTEM_FONT_CANDIDATES {
        if system_loaded >= MAX_PRELOADED_SYSTEM_FONTS {
            break;
        }
        let Ok(bytes) = std::fs::read(path) else {
            continue;
        };
        if bytes.is_empty() {
            continue;
        }
        if builder.add_font(family, weight, italic, &bytes).is_ok() {
            system_loaded += 1;
            total_loaded += 1;
        }
    }
    if total_loaded == 0 {
        return None;
    }
    let fd = builder.seal_to_memfd().ok()?;
    // `SharedFontSlab::from_fd` drops `fd` after `mmap`, leaving zero extra open FDs.
    SharedFontSlab::from_fd(fd).ok()
}

#[cfg(unix)]
fn run_renderer_child_inner(
    ipc_fd: u64,
    sandbox: bool,
    allow_degraded_sandbox: bool,
    allow_jit: bool,
    parent_pid: Option<u32>,
) -> Result<(), String> {
    use std::os::fd::AsRawFd as _;

    use axp_browser_engine_core::CoreRenderer;
    use axp_browser_host::DEFAULT_RENDERER_BUILD_ID;
    use axp_browser_ipc::{SyncFramedTransport, adopt_inherited_stream};
    #[cfg(not(target_os = "linux"))]
    use axp_browser_sandbox::SandboxProfile;
    #[cfg(target_os = "linux")]
    use axp_browser_sandbox::{SandboxApplyOptions, SandboxProfile, apply_renderer_sandbox};

    if allow_degraded_sandbox && !sandbox {
        return Err("--allow-degraded-sandbox requires --sandbox".to_owned());
    }
    let raw_fd =
        i32::try_from(ipc_fd).map_err(|_| format!("invalid inherited Unix ipc fd {ipc_fd}"))?;

    let stream = adopt_inherited_stream(raw_fd)
        .map_err(|err| format!("failed to adopt inherited ipc fd {raw_fd}: {err}"))?;
    stream
        .set_nonblocking(false)
        .map_err(|err| format!("failed to set ipc stream blocking: {err}"))?;

    // Pack and map bundled Orlo fonts plus optional host system fonts into one sealed
    // `SharedFontSlab` before `apply_renderer_sandbox` / `close_extra_fds` hides
    // `/usr/share/fonts` via `pivot_root`.
    #[cfg(target_os = "linux")]
    let font_slab = load_renderer_font_slab();

    if sandbox {
        let profile = SandboxProfile {
            allow_jit,
            ..SandboxProfile::default()
        };
        #[cfg(target_os = "linux")]
        {
            let base_options =
                SandboxApplyOptions::strict().with_allow_degraded(allow_degraded_sandbox);
            let options = match parent_pid {
                Some(ppid) => base_options.with_expected_parent_pid(ppid),
                None => base_options,
            };
            let raw_fd = u32::try_from(stream.as_raw_fd())
                .map_err(|_| "adopted ipc fd is negative".to_owned())?;
            let max_kept_fd = raw_fd.max(2);
            let report = apply_renderer_sandbox(&profile, &options, max_kept_fd)
                .map_err(|err| format!("failed to apply renderer sandbox: {err}"))?;
            if report.degraded {
                eprintln!(
                    "WARNING: event=sandbox_degraded_active backend={} landlock_status={:?}",
                    report.backend.as_str(),
                    report.landlock_status
                );
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (allow_degraded_sandbox, parent_pid, stream.as_raw_fd());
            let report = axp_browser_sandbox::apply_cross_os_sandbox(&profile)
                .map_err(|err| format!("failed to apply cross-OS renderer sandbox: {err}"))?;
            if !report.is_enforced() {
                return Err(format!(
                    "cross-OS renderer sandbox did not report enforced status: backend={} status={:?}",
                    report.backend, report.status
                ));
            }
        }
    }

    let mut renderer = CoreRenderer::new();
    renderer.set_allow_jit(if sandbox { allow_jit } else { true });
    #[cfg(target_os = "linux")]
    if let Some(slab) = font_slab {
        renderer.set_font_slab(slab);
    }
    renderer
        .serve_loop_sync(SyncFramedTransport::new(stream), DEFAULT_RENDERER_BUILD_ID)
        .map_err(|err| err.to_string())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn rejects_allow_degraded_sandbox_without_sandbox() {
        let err = run_renderer_child_inner(0, false, true, false, None)
            .expect_err("degraded sandbox without --sandbox must fail");
        assert!(err.contains("--allow-degraded-sandbox requires --sandbox"));
    }

    #[test]
    fn rejects_out_of_range_unix_fd() {
        let err = run_renderer_child_inner(u64::MAX, false, false, false, None)
            .expect_err("out-of-range unix fd must fail");
        assert!(err.contains("invalid inherited Unix ipc fd"));
    }
}
