//! Shared helper to construct a host-owned [`OopifProcessPoolBridge`] for CLI commands.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axp_browser_host::{ChildRendererConfig, OopifProcessPoolBridge};
use axp_browser_net::CookieJar;

const DEFAULT_OOPIF_OPEN_TIMEOUT: Duration = Duration::from_secs(15);

/// Resolve the `axp-browser` executable path suitable for spawning `renderer-child`.
///
/// When invoked from a `cargo test` harness binary under `target/<profile>/deps/`,
/// falls back to the sibling `axp-browser` binary in `target/<profile>/`.
#[cfg(unix)]
pub(crate) fn resolve_renderer_child_binary() -> Option<PathBuf> {
    if let Some(env_bin) = std::env::var_os("CARGO_BIN_EXE_axp-browser") {
        let path = PathBuf::from(env_bin);
        if path.is_file() {
            return Some(path);
        }
    }
    let exe = std::env::current_exe().ok()?;
    let file_name = exe.file_name().and_then(|n| n.to_str()).unwrap_or("");
    if file_name == "axp-browser" || file_name == "axp-browser.exe" {
        return Some(exe);
    }
    if let Some(deps_dir) = exe.parent()
        && deps_dir.file_name().and_then(|n| n.to_str()) == Some("deps")
        && let Some(profile_dir) = deps_dir.parent()
    {
        let sibling = profile_dir.join("axp-browser");
        if sibling.is_file() {
            return Some(sibling);
        }
    }
    None
}

/// Construct a default [`OopifProcessPoolBridge`] sharing `cookie_jar` and matching
/// the parent command's loopback, sandbox, proxy, and header settings.
#[cfg(unix)]
pub(crate) fn default_oopif_bridge(
    profile_id: &str,
    cookie_jar: Arc<Mutex<CookieJar>>,
    allow_loopback: bool,
    enable_sandbox: bool,
    proxy_url: Option<String>,
    browser_headers: bool,
) -> Option<Arc<OopifProcessPoolBridge>> {
    let binary = resolve_renderer_child_binary()?;
    let config = ChildRendererConfig {
        binary,
        sandbox: enable_sandbox,
        allow_degraded_sandbox: !enable_sandbox,
        allow_jit: true,
        open_timeout: DEFAULT_OOPIF_OPEN_TIMEOUT,
        allow_loopback,
        proxy_url,
        browser_headers,
    };
    Some(Arc::new(OopifProcessPoolBridge::new(
        profile_id, config, cookie_jar, None,
    )))
}
