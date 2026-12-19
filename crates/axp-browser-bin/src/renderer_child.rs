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
fn load_system_font_slab() -> Option<axp_browser_ipc::SharedFontSlab> {
    use axp_browser_ipc::{SharedFontSlab, SharedFontSlabBuilder};

    let mut builder = SharedFontSlabBuilder::new();
    let mut loaded = 0usize;
    for &(family, weight, italic, path) in SYSTEM_FONT_CANDIDATES {
        if loaded >= MAX_PRELOADED_SYSTEM_FONTS {
            break;
        }
        let Ok(bytes) = std::fs::read(path) else {
            continue;
        };
        if bytes.is_empty() {
            continue;
        }
        if builder.add_font(family, weight, italic, &bytes).is_ok() {
            loaded += 1;
        }
    }
    if loaded == 0 {
        return None;
    }
    let fd = builder.seal_to_memfd().ok()?;
    // `SharedFontSlab::from_fd` drops `fd` after `mmap`, leaving zero extra open FDs.
    SharedFontSlab::from_fd(fd).ok()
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

    // Pack and map standard system fonts into one sealed `SharedFontSlab` before
    // `apply_renderer_sandbox` / `close_extra_fds` hides `/usr/share/fonts` via `pivot_root`.
    #[cfg(target_os = "linux")]
    let font_slab = load_system_font_slab();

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
        #[cfg(target_os = "linux")]
        if let Some(slab) = font_slab {
            renderer.set_font_slab(slab);
        }
        renderer
            .serve_loop(
                FramedTransport::new(tokio_stream),
                DEFAULT_RENDERER_BUILD_ID,
            )
            .await
            .map_err(|err| err.to_string())
    })
}
