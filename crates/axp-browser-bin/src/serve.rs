//! Native AXP v1.0 Unix-socket server command (`axp-browser serve`).

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use axp_browser_engine_core::CoreRenderer;
#[cfg(unix)]
use axp_browser_host::serve_browser_unix_with_shutdown;
use axp_browser_host::{
    BrowserServerOptions, BrowserStore, ProfileContext, ProfileKind, ProfileRegistry,
    ReceiptLedger, SocketPairAdapter, build_browser_app_state_and_state_with_options,
    validate_profile_id,
};
use axp_browser_ipc::FramedTransport;
use axp_browser_net::{CookieJar, PartitionedStorage, TransferBroker, TransferLimits};

use crate::profile_storage::{ProfileStorageLayout, prepare_profile_storage};

#[path = "offscreen.rs"]
mod offscreen;

const SERVE_BUILD_ID: &str = concat!("axp-browser-", env!("CARGO_PKG_VERSION"));
const RENDERER_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(2);
#[cfg(unix)]
const MULTIPROCESS_OPEN_TIMEOUT: Duration = Duration::from_secs(10);

/// Run the native AXP v1.0 Unix-socket browser host until interrupted.
#[allow(clippy::too_many_arguments)]
pub fn run_serve(
    socket: Option<PathBuf>,
    multiprocess: bool,
    sandbox: bool,
    allow_degraded_sandbox: bool,
    allow_jit: bool,
    allow_loopback: bool,
    proxy: Option<String>,
    browser_headers: bool,
    data_dir: Option<PathBuf>,
    profile: String,
    enforce_agent_grants: bool,
    mcp_edge: bool,
    mcp_bootstrap_token: Option<String>,
) -> ExitCode {
    run_serve_with_sideband(
        socket,
        None,
        multiprocess,
        sandbox,
        allow_degraded_sandbox,
        allow_jit,
        allow_loopback,
        proxy,
        browser_headers,
        data_dir,
        profile,
        enforce_agent_grants,
        mcp_edge,
        mcp_bootstrap_token,
    )
}

/// Run the native AXP v1.0 Unix-socket browser host with an optional viewer sideband socket.
#[allow(clippy::too_many_arguments)]
pub fn run_serve_with_sideband(
    socket: Option<PathBuf>,
    sideband_socket: Option<PathBuf>,
    multiprocess: bool,
    sandbox: bool,
    allow_degraded_sandbox: bool,
    allow_jit: bool,
    allow_loopback: bool,
    proxy: Option<String>,
    browser_headers: bool,
    data_dir: Option<PathBuf>,
    profile: String,
    enforce_agent_grants: bool,
    mcp_edge: bool,
    mcp_bootstrap_token: Option<String>,
) -> ExitCode {
    crate::panic_hook::install_host_panic_hook(crate::panic_hook::default_crashes_dir(
        data_dir.as_deref(),
    ));
    if sandbox && !multiprocess {
        eprintln!(
            "axp-browser serve: --sandbox requires --multiprocess (in-process mode cannot isolate the host)"
        );
        return ExitCode::from(2);
    }
    if allow_degraded_sandbox && multiprocess && !sandbox {
        eprintln!("axp-browser serve: --allow-degraded-sandbox requires --sandbox");
        return ExitCode::from(2);
    }
    let resolved_mcp_token = if mcp_edge {
        let tok = mcp_bootstrap_token
            .or_else(|| std::env::var("AXP_BROWSER_MCP_TOKEN").ok())
            .map(|t| t.trim().to_owned())
            .filter(|t| !t.is_empty());
        let Some(tok) = tok else {
            eprintln!(
                "axp-browser serve: --mcp requires a non-empty --mcp-bootstrap-token or AXP_BROWSER_MCP_TOKEN"
            );
            return ExitCode::from(2);
        };
        Some(tok)
    } else {
        None
    };
    let effective_grants = enforce_agent_grants || mcp_edge;
    if allow_degraded_sandbox {
        eprintln!(
            "WARNING: event=sandbox_degraded_enabled component=serve reason=allow_degraded_sandbox"
        );
    }
    if let Err(err) = validate_profile_id(&profile) {
        eprintln!("axp-browser serve: {err}");
        return ExitCode::from(2);
    }

    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("failed to build tokio runtime: {err}");
            return ExitCode::from(1);
        }
    };

    let socket_path = resolve_socket_path(socket);
    match runtime.block_on(serve_until_ctrl_c(
        socket_path,
        sideband_socket,
        multiprocess,
        sandbox,
        allow_degraded_sandbox,
        allow_jit,
        allow_loopback,
        proxy,
        browser_headers,
        data_dir,
        profile,
        effective_grants,
        mcp_edge,
        resolved_mcp_token,
    )) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("axp-browser serve failed: {err}");
            ExitCode::from(1)
        }
    }
}

/// Resolve the Unix socket path from `--socket`, `XDG_RUNTIME_DIR`, or `/tmp`.
#[must_use]
pub fn resolve_socket_path(socket: Option<PathBuf>) -> PathBuf {
    if let Some(path) = socket {
        return path;
    }
    if let Some(runtime_dir) = std::env::var_os("XDG_RUNTIME_DIR")
        && !runtime_dir.is_empty()
    {
        return PathBuf::from(runtime_dir)
            .join("axp-browser")
            .join("axp.sock");
    }
    let uid = current_uid().unwrap_or(0);
    PathBuf::from(format!("/tmp/axp-browser-{uid}")).join("axp.sock")
}

fn open_profile_storage(
    data_dir: Option<&Path>,
    profile: &str,
    enforce_agent_grants: bool,
    mcp_edge: bool,
    mcp_bootstrap_token: Option<String>,
) -> Result<(Option<ProfileStorageLayout>, BrowserServerOptions), String> {
    validate_profile_id(profile).map_err(|err| err.to_string())?;
    #[cfg(feature = "desktop")]
    let chrome_frame_renderer = Some(crate::shell_chrome_renderer::shell_chrome_frame_renderer());
    #[cfg(not(feature = "desktop"))]
    let chrome_frame_renderer = None;

    let Some(dir) = data_dir else {
        return Ok((
            None,
            BrowserServerOptions {
                default_profile_id: profile.to_owned(),
                enforce_agent_grants,
                mcp_edge,
                mcp_bootstrap_token,
                chrome_frame_renderer,
                ..BrowserServerOptions::production()
            },
        ));
    };
    let layout = prepare_profile_storage(dir, profile)?;
    let ledger = ReceiptLedger::open(&layout.receipts_path).map_err(|err| {
        format!(
            "failed to open persistent receipt ledger at {}: {err}",
            layout.receipts_path.display()
        )
    })?;
    let recovered = ledger.recover_in_flight().map_err(|err| {
        format!(
            "failed to recover in-flight receipts at {}: {err}",
            layout.receipts_path.display()
        )
    })?;
    if !recovered.is_empty() {
        eprintln!(
            "recovered {} in-flight action receipt(s) as outcome_unknown",
            recovered.len()
        );
    }
    let session_store_path = layout.profile_dir.join("session.redb");
    let durable_store = BrowserStore::open(&session_store_path).map_err(|err| {
        format!(
            "failed to open durable session store at {}: {err}",
            session_store_path.display()
        )
    })?;
    let options = BrowserServerOptions {
        receipts: Some(Arc::new(ledger)),
        durable_store: Some(Arc::new(durable_store)),
        artifact_dir: Some(layout.profile_dir.join("artifacts")),
        transfer_root: Some(layout.transfers_dir.clone()),
        state_dir: Some(layout.profile_dir.join("axp-state")),
        default_profile_id: profile.to_owned(),
        enforce_agent_grants,
        mcp_edge,
        mcp_bootstrap_token,
        chrome_frame_renderer,
        ..BrowserServerOptions::production()
    };
    Ok((Some(layout), options))
}

type ProfileRegistryAndJar = (
    Arc<ProfileRegistry>,
    Option<Arc<std::sync::Mutex<CookieJar>>>,
    Option<Arc<PartitionedStorage>>,
);

fn open_profile_registry_and_jar(
    data_dir: Option<&Path>,
    layout: Option<&ProfileStorageLayout>,
    profile: &str,
    receipts: Option<&Arc<ReceiptLedger>>,
) -> Result<ProfileRegistryAndJar, String> {
    let (Some(dir), Some(profile_layout)) = (data_dir, layout) else {
        let registry = ProfileRegistry::in_memory(profile).map_err(|err| err.to_string())?;
        return Ok((Arc::new(registry), None, None));
    };
    let jar = CookieJar::open_persistent(&profile_layout.cookies_path, profile).map_err(|err| {
        format!(
            "failed to open persistent cookie store at {}: {err}",
            profile_layout.cookies_path.display()
        )
    })?;
    let web_storage = PartitionedStorage::open(&profile_layout.webstorage_path).map_err(|err| {
        format!(
            "failed to open persistent web storage at {}: {err}",
            profile_layout.webstorage_path.display()
        )
    })?;
    let receipts = receipts
        .cloned()
        .ok_or_else(|| "missing persistent receipt ledger".to_owned())?;
    let transfer_broker = TransferBroker::new(
        profile_layout.transfers_dir.clone(),
        TransferLimits::default(),
    )
    .map_err(|err| format!("failed to open transfer broker: {err}"))?;
    let jar = Arc::new(std::sync::Mutex::new(jar));
    let web_storage = Arc::new(web_storage);
    let upload_root = profile_layout.transfers_dir.join("uploads");
    let ctx = Arc::new(ProfileContext::from_parts(
        profile.to_owned(),
        ProfileKind::Persistent,
        Arc::clone(&jar),
        Some(Arc::clone(&web_storage)),
        receipts,
        Arc::new(tokio::sync::Mutex::new(transfer_broker)),
        upload_root,
        Some(profile_layout.profile_dir.clone()),
    ));
    let registry = Arc::new(ProfileRegistry::with_default_context(
        Some(dir.to_path_buf()),
        ctx,
    ));
    Ok((registry, Some(jar), Some(web_storage)))
}

#[allow(clippy::too_many_arguments)]
async fn serve_until_ctrl_c(
    socket_path: PathBuf,
    sideband_socket: Option<PathBuf>,
    multiprocess: bool,
    sandbox: bool,
    allow_degraded_sandbox: bool,
    allow_jit: bool,
    allow_loopback: bool,
    proxy: Option<String>,
    browser_headers: bool,
    data_dir: Option<PathBuf>,
    profile: String,
    enforce_agent_grants: bool,
    mcp_edge: bool,
    mcp_bootstrap_token: Option<String>,
) -> Result<(), String> {
    if multiprocess {
        serve_multiprocess(
            socket_path,
            sideband_socket,
            sandbox,
            allow_degraded_sandbox,
            allow_jit,
            allow_loopback,
            proxy,
            browser_headers,
            data_dir,
            profile,
            enforce_agent_grants,
            mcp_edge,
            mcp_bootstrap_token,
        )
        .await
    } else {
        serve_in_process(
            socket_path,
            sideband_socket,
            allow_degraded_sandbox,
            allow_loopback,
            proxy,
            browser_headers,
            data_dir,
            profile,
            enforce_agent_grants,
            mcp_edge,
            mcp_bootstrap_token,
        )
        .await
    }
}

#[allow(clippy::too_many_arguments)]
async fn connect_in_process_adapter(
    host_tx: FramedTransport,
    profile_id: &str,
    cookie_jar: Option<Arc<std::sync::Mutex<CookieJar>>>,
    web_storage: Option<Arc<PartitionedStorage>>,
    allow_loopback: bool,
    allow_degraded_sandbox: bool,
    proxy: Option<&str>,
    browser_headers: bool,
) -> Result<SocketPairAdapter, String> {
    let shared_jar =
        cookie_jar.unwrap_or_else(|| Arc::new(std::sync::Mutex::new(CookieJar::new())));
    let mut adapter = SocketPairAdapter::connect_with_cookie_jar_and_options(
        host_tx,
        SERVE_BUILD_ID,
        allow_loopback,
        Arc::clone(&shared_jar),
        proxy,
        browser_headers,
    )
    .await
    .map_err(|err| err.to_string())?
    .with_profile_id(profile_id);
    if let Some(storage) = web_storage.clone() {
        adapter = adapter.with_web_storage(storage);
    }
    #[cfg(unix)]
    {
        let bridge = crate::oopif_setup::default_oopif_bridge(
            profile_id,
            shared_jar,
            web_storage,
            allow_loopback,
            allow_degraded_sandbox,
            proxy.map(str::to_owned),
            browser_headers,
        );
        adapter = adapter.with_oopif_bridge(bridge);
    }
    #[cfg(not(unix))]
    let _ = allow_degraded_sandbox;
    Ok(adapter)
}

#[allow(clippy::too_many_arguments)]
async fn serve_in_process(
    socket_path: PathBuf,
    sideband_socket: Option<PathBuf>,
    allow_degraded_sandbox: bool,
    allow_loopback: bool,
    proxy: Option<String>,
    browser_headers: bool,
    data_dir: Option<PathBuf>,
    profile: String,
    enforce_agent_grants: bool,
    mcp_edge: bool,
    mcp_bootstrap_token: Option<String>,
) -> Result<(), String> {
    let (layout, mut server_options) = open_profile_storage(
        data_dir.as_deref(),
        &profile,
        enforce_agent_grants,
        mcp_edge,
        mcp_bootstrap_token,
    )?;
    let (registry, cookie_jar, web_storage) = open_profile_registry_and_jar(
        data_dir.as_deref(),
        layout.as_ref(),
        &profile,
        server_options.receipts.as_ref(),
    )?;
    server_options.profile_registry = Some(registry);
    let offscreen_ctx = Arc::new(offscreen::HeadlessPresentationContext::default_headless());
    server_options.capture_permit_gate = Some(offscreen_ctx);
    let (host_tx, renderer_tx) = FramedTransport::pair().map_err(|err| err.to_string())?;
    let mut renderer = CoreRenderer::new();
    let mut renderer_task = tokio::spawn(async move {
        let _ = renderer.serve_loop(renderer_tx, SERVE_BUILD_ID).await;
    });

    let adapter = match connect_in_process_adapter(
        host_tx,
        &profile,
        cookie_jar,
        web_storage,
        allow_loopback,
        allow_degraded_sandbox,
        proxy.as_deref(),
        browser_headers,
    )
    .await
    {
        Ok(adapter) => adapter,
        Err(err) => {
            renderer_task.abort();
            let _ = renderer_task.await;
            return Err(err);
        }
    };
    let (app_state, server_state) =
        match build_browser_app_state_and_state_with_options(Arc::new(adapter), server_options) {
            Ok(pair) => pair,
            Err(err) => {
                renderer_task.abort();
                let _ = renderer_task.await;
                return Err(err.to_string());
            }
        };
    if let Err(err) = attach_credential_vault(&server_state, layout.as_ref(), &profile)
        .and_then(|()| attach_sync_engine(&server_state, layout.as_ref(), &profile))
    {
        renderer_task.abort();
        let _ = renderer_task.await;
        return Err(err);
    }

    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let live_loop =
        axp_browser_host::spawn_headless_live_loop(Arc::clone(&server_state), shutdown_rx.clone());
    let sideband = match start_sideband_server(
        sideband_socket.as_deref(),
        server_state,
        shutdown_rx.clone(),
    ) {
        Ok(handle) => handle,
        Err(err) => {
            let _ = shutdown_tx.send(true);
            let _ = live_loop.await;
            renderer_task.abort();
            let _ = renderer_task.await;
            return Err(err);
        }
    };
    let shutdown = wait_for_shutdown(shutdown_rx);
    eprintln!("axp-browser serving AXP 1.0 on {}", socket_path.display());
    #[cfg(unix)]
    let serve_result = serve_browser_unix_with_shutdown(&socket_path, app_state, shutdown).await;
    #[cfg(not(unix))]
    let serve_result: std::io::Result<()> = {
        let _ = (app_state, shutdown);
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "Unix domain socket serving is only supported on Unix platforms",
        ))
    };
    let _ = shutdown_tx.send(true);
    let _ = live_loop.await;
    stop_sideband_server(sideband).await;

    if tokio::time::timeout(RENDERER_SHUTDOWN_TIMEOUT, &mut renderer_task)
        .await
        .is_err()
    {
        renderer_task.abort();
        let _ = renderer_task.await;
    }
    serve_result.map_err(|err| err.to_string())
}

#[cfg(unix)]
fn probe_multiprocess_sandbox(
    sandbox: bool,
    allow_degraded_sandbox: bool,
) -> Option<axp_browser_sandbox::SandboxReport> {
    sandbox.then(|| {
        let probe_options = axp_browser_sandbox::SandboxApplyOptions::strict()
            .with_allow_degraded(allow_degraded_sandbox);
        let report = axp_browser_sandbox::probe_sandbox_report(&probe_options);
        let (granted_tier, enforced_by) = axp_browser_sandbox::sandbox_enforcement_tier(&report);
        eprintln!(
            "axp-browser sandbox granted_tier={granted_tier} enforced_by={enforced_by} degraded={}",
            report.degraded
        );
        report
    })
}

#[cfg(unix)]
#[allow(clippy::too_many_arguments)]
async fn serve_multiprocess(
    socket_path: PathBuf,
    sideband_socket: Option<PathBuf>,
    sandbox: bool,
    allow_degraded_sandbox: bool,
    allow_jit: bool,
    allow_loopback: bool,
    proxy: Option<String>,
    browser_headers: bool,
    data_dir: Option<PathBuf>,
    profile: String,
    enforce_agent_grants: bool,
    mcp_edge: bool,
    mcp_bootstrap_token: Option<String>,
) -> Result<(), String> {
    use axp_browser_host::{ChildRendererConfig, MultiProcessEngine};

    let binary = std::env::current_exe()
        .map_err(|err| format!("failed to resolve current executable: {err}"))?;
    let config = ChildRendererConfig {
        binary,
        sandbox,
        allow_degraded_sandbox,
        allow_jit,
        open_timeout: MULTIPROCESS_OPEN_TIMEOUT,
        allow_loopback,
        proxy_url: proxy,
        browser_headers,
    };
    let (layout, mut server_options) = open_profile_storage(
        data_dir.as_deref(),
        &profile,
        enforce_agent_grants,
        mcp_edge,
        mcp_bootstrap_token,
    )?;
    let (registry, _jar, _storage) = open_profile_registry_and_jar(
        data_dir.as_deref(),
        layout.as_ref(),
        &profile,
        server_options.receipts.as_ref(),
    )?;
    server_options.profile_registry = Some(Arc::clone(&registry));
    server_options.sandbox_report = probe_multiprocess_sandbox(sandbox, allow_degraded_sandbox);
    let offscreen_ctx = Arc::new(offscreen::HeadlessPresentationContext::default_headless());
    server_options.capture_permit_gate = Some(offscreen_ctx);
    let engine = Arc::new(MultiProcessEngine::with_profile_registry(config, registry));
    let (app_state, server_state) =
        build_browser_app_state_and_state_with_options(Arc::clone(&engine), server_options)
            .map_err(|err| err.to_string())?;
    attach_credential_vault(&server_state, layout.as_ref(), &profile)?;
    attach_sync_engine(&server_state, layout.as_ref(), &profile)?;

    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let live_loop =
        axp_browser_host::spawn_headless_live_loop(Arc::clone(&server_state), shutdown_rx.clone());
    let sideband = start_sideband_server(
        sideband_socket.as_deref(),
        server_state,
        shutdown_rx.clone(),
    )?;
    let shutdown = wait_for_shutdown(shutdown_rx);
    eprintln!(
        "axp-browser serving AXP 1.0 (multiprocess) on {}",
        socket_path.display()
    );
    let serve_result = serve_browser_unix_with_shutdown(&socket_path, app_state, shutdown).await;
    let _ = shutdown_tx.send(true);
    let _ = live_loop.await;
    stop_sideband_server(sideband).await;
    drop(engine);
    serve_result.map_err(|err| err.to_string())
}

#[cfg(not(unix))]
#[allow(clippy::too_many_arguments)]
async fn serve_multiprocess(
    _socket_path: PathBuf,
    _sideband_socket: Option<PathBuf>,
    _sandbox: bool,
    _allow_degraded_sandbox: bool,
    _allow_jit: bool,
    _allow_loopback: bool,
    _proxy: Option<String>,
    _browser_headers: bool,
    _data_dir: Option<PathBuf>,
    _profile: String,
    _enforce_agent_grants: bool,
    _mcp_edge: bool,
    _mcp_bootstrap_token: Option<String>,
) -> Result<(), String> {
    Err("--multiprocess is only supported on Unix platforms".to_owned())
}

fn attach_credential_vault<A: axp_browser_host::EngineAdapter + 'static>(
    server_state: &axp_browser_host::BrowserServerState<A>,
    layout: Option<&ProfileStorageLayout>,
    profile: &str,
) -> Result<(), String> {
    let vault_path = layout.map(|l| l.profile_dir.join("vault.redb"));
    let vault = server_state
        .subsystems()
        .open_or_create_vault(vault_path.as_deref(), profile)
        .map_err(|err| format!("failed to open credential vault: {err}"))?;
    server_state
        .subsystems()
        .set_vault(Some(vault))
        .map_err(|err| format!("failed to attach credential vault: {err}"))
}

#[cfg(feature = "sync")]
fn attach_sync_engine<A: axp_browser_host::EngineAdapter + 'static>(
    server_state: &axp_browser_host::BrowserServerState<A>,
    layout: Option<&ProfileStorageLayout>,
    profile: &str,
) -> Result<(), String> {
    let Some(profile_layout) = layout else {
        return Ok(());
    };
    let sync_dir = profile_layout.profile_dir.join("sync-local");
    server_state
        .subsystems()
        .attach_local_dir_sync(&sync_dir, profile, "host")
        .map_err(|err| format!("failed to attach local-dir sync engine: {err}"))
}

#[cfg(not(feature = "sync"))]
fn attach_sync_engine<A: axp_browser_host::EngineAdapter + 'static>(
    _server_state: &axp_browser_host::BrowserServerState<A>,
    _layout: Option<&ProfileStorageLayout>,
    _profile: &str,
) -> Result<(), String> {
    Ok(())
}

async fn wait_for_shutdown(mut shutdown_rx: tokio::sync::watch::Receiver<bool>) {
    tokio::select! {
        biased;
        _ = tokio::signal::ctrl_c() => {}
        () = terminate_signal() => {}
        _ = shutdown_rx.changed() => {}
    }
}

/// Resolve on `SIGTERM`, which service managers and parent processes send to stop a server.
async fn terminate_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};

        if let Ok(mut terminate) = signal(SignalKind::terminate()) {
            terminate.recv().await;
            return;
        }
    }
    std::future::pending::<()>().await;
}

#[cfg(target_os = "linux")]
fn start_sideband_server<A: axp_browser_host::EngineAdapter + 'static>(
    sideband_socket: Option<&Path>,
    state: Arc<axp_browser_host::BrowserServerState<A>>,
    shutdown_rx: tokio::sync::watch::Receiver<bool>,
) -> Result<Option<(PathBuf, tokio::task::JoinHandle<()>)>, String> {
    use std::os::unix::fs::PermissionsExt as _;

    let Some(path) = sideband_socket else {
        return Ok(None);
    };
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)
            .map_err(|err| format!("failed to create sideband dir {}: {err}", parent.display()))?;
        let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
    }
    let listener = axp_browser_present::bind_validated_listener(path)
        .map_err(|err| format!("failed to bind sideband {}: {err}", path.display()))?;
    let uid = current_uid().ok_or_else(|| "failed to determine effective uid".to_owned())?;
    eprintln!("axp-browser sideband listening on {}", path.display());
    let handle = tokio::spawn(axp_browser_host::run_sideband_accept_loop(
        listener,
        state,
        uid,
        shutdown_rx,
    ));
    Ok(Some((path.to_path_buf(), handle)))
}

#[cfg(not(target_os = "linux"))]
fn start_sideband_server<A: axp_browser_host::EngineAdapter + 'static>(
    sideband_socket: Option<&Path>,
    _state: Arc<axp_browser_host::BrowserServerState<A>>,
    _shutdown_rx: tokio::sync::watch::Receiver<bool>,
) -> Result<Option<(PathBuf, tokio::task::JoinHandle<()>)>, String> {
    if sideband_socket.is_some() {
        return Err("--sideband-socket is only supported on Linux".to_owned());
    }
    Ok(None)
}

async fn stop_sideband_server(sideband: Option<(PathBuf, tokio::task::JoinHandle<()>)>) {
    let Some((path, mut handle)) = sideband else {
        return;
    };
    if tokio::time::timeout(RENDERER_SHUTDOWN_TIMEOUT, &mut handle)
        .await
        .is_err()
    {
        handle.abort();
        let _ = handle.await;
    }
    let _ = std::fs::remove_file(path);
}

#[cfg(unix)]
fn current_uid() -> Option<u32> {
    use std::os::unix::fs::MetadataExt as _;
    std::fs::metadata("/proc/self").ok().map(|meta| meta.uid())
}

#[cfg(not(unix))]
fn current_uid() -> Option<u32> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_allow_degraded_sandbox_without_sandbox() {
        let code = run_serve(
            Some(PathBuf::from("/tmp/unused-axp.sock")),
            true,
            false,
            true,
            false,
            false,
            None,
            false,
            None,
            "default".to_owned(),
            true,
            false,
            None,
        );
        assert_eq!(code, ExitCode::from(2));
    }

    #[test]
    fn rejects_mcp_without_bootstrap_token() {
        let code = run_serve(
            Some(PathBuf::from("/tmp/unused-axp.sock")),
            false,
            false,
            false,
            false,
            false,
            None,
            false,
            None,
            "default".to_owned(),
            true,
            true,
            None,
        );
        assert_eq!(code, ExitCode::from(2));
    }
}
