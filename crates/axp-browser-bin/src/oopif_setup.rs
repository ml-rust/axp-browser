//! Shared helper to construct a host-owned [`OopifProcessPoolBridge`] for CLI commands.

#[cfg(unix)]
use std::path::PathBuf;
#[cfg(unix)]
use std::sync::{Arc, Mutex};
#[cfg(unix)]
use std::time::Duration;

#[cfg(unix)]
use axp_browser_host::{ChildRendererConfig, OopifProcessPoolBridge};
#[cfg(unix)]
use axp_browser_net::{CookieJar, PartitionedStorage};

#[cfg(unix)]
const DEFAULT_OOPIF_OPEN_TIMEOUT: Duration = Duration::from_secs(15);

/// Resolve the executable path used to spawn `renderer-child` site processes.
///
/// Uses `CARGO_BIN_EXE_axp-browser` under `cargo test`, falls back to the sibling
/// `axp-browser` binary when `current_exe()` is a test harness under `deps/`, and
/// otherwise returns `current_exe()` directly regardless of the binary's filename.
#[cfg(unix)]
pub(crate) fn resolve_renderer_child_binary() -> PathBuf {
    resolve_renderer_child_binary_from(
        std::env::var_os("CARGO_BIN_EXE_axp-browser").map(PathBuf::from),
        std::env::current_exe().ok(),
    )
}

#[cfg(unix)]
fn resolve_renderer_child_binary_from(
    env_bin: Option<PathBuf>,
    current_exe: Option<PathBuf>,
) -> PathBuf {
    if let Some(path) = env_bin
        && path.is_file()
    {
        return path;
    }
    let Some(exe) = current_exe else {
        return PathBuf::from("axp-browser");
    };
    let bin_name = format!("axp-browser{}", std::env::consts::EXE_SUFFIX);
    if let Some(deps_dir) = exe.parent()
        && deps_dir.file_name().and_then(|n| n.to_str()) == Some("deps")
        && let Some(profile_dir) = deps_dir.parent()
    {
        let sibling = profile_dir.join(&bin_name);
        if sibling.is_file() {
            return sibling;
        }
    }
    // Cargo 1.95+ build-dir layout places test harnesses under
    // `<profile>/build/<crate>/<hash>/out/<test-bin>`.
    if let Some(out_dir) = exe.parent()
        && out_dir.file_name().and_then(|n| n.to_str()) == Some("out")
        && let Some(profile_dir) = out_dir
            .parent()
            .and_then(|hash_dir| hash_dir.parent())
            .and_then(|crate_dir| crate_dir.parent())
            .filter(|build_dir| build_dir.file_name().and_then(|n| n.to_str()) == Some("build"))
            .and_then(|build_dir| build_dir.parent())
    {
        let sibling = profile_dir.join(&bin_name);
        if sibling.is_file() {
            return sibling;
        }
    }
    exe
}

/// Construct a default [`OopifProcessPoolBridge`] sharing `cookie_jar` and matching
/// the parent command's loopback, degraded-sandbox, proxy, and header settings.
///
/// Enables the Linux renderer sandbox by default (`sandbox: cfg!(target_os = "linux")`).
/// When `allow_degraded_sandbox` is `false`, a child site process refuses to start if
/// the sandbox cannot be applied.
///
/// Never returns `None`: if spawning a child site process fails, the host renders
/// an error document in that iframe rather than falling back to the parent process.
#[cfg(unix)]
pub(crate) fn default_oopif_bridge(
    profile_id: &str,
    cookie_jar: Arc<Mutex<CookieJar>>,
    web_storage: Option<Arc<PartitionedStorage>>,
    allow_loopback: bool,
    allow_degraded_sandbox: bool,
    proxy_url: Option<String>,
    browser_headers: bool,
) -> Arc<OopifProcessPoolBridge> {
    let binary = resolve_renderer_child_binary();
    let config = ChildRendererConfig {
        binary,
        sandbox: cfg!(target_os = "linux"),
        allow_degraded_sandbox,
        allow_jit: true,
        open_timeout: DEFAULT_OOPIF_OPEN_TIMEOUT,
        allow_loopback,
        proxy_url,
        browser_headers,
    };
    Arc::new(OopifProcessPoolBridge::new(
        profile_id,
        config,
        cookie_jar,
        web_storage,
    ))
}

/// Construct an [`OopifProcessPoolBridge`] configured with optional offline HAR replay
/// and `User-Agent` override for every spawned site process.
#[cfg(all(unix, feature = "site-replay"))]
#[allow(clippy::too_many_arguments)]
pub(crate) fn default_oopif_bridge_with_replay(
    profile_id: &str,
    cookie_jar: Arc<Mutex<CookieJar>>,
    web_storage: Option<Arc<PartitionedStorage>>,
    allow_loopback: bool,
    allow_degraded_sandbox: bool,
    proxy_url: Option<String>,
    browser_headers: bool,
    har_replay: Option<Arc<axp_browser_net::HarReplayStore>>,
    user_agent: Option<String>,
) -> Arc<OopifProcessPoolBridge> {
    let binary = resolve_renderer_child_binary();
    let config = ChildRendererConfig {
        binary,
        sandbox: cfg!(target_os = "linux"),
        allow_degraded_sandbox,
        allow_jit: true,
        open_timeout: DEFAULT_OOPIF_OPEN_TIMEOUT,
        allow_loopback,
        proxy_url,
        browser_headers,
    };
    let mut bridge = OopifProcessPoolBridge::new(profile_id, config, cookie_jar, web_storage);
    if let Some(store) = har_replay {
        bridge = bridge.with_har_replay(store);
    }
    if let Some(ua) = user_agent {
        bridge = bridge.with_user_agent(ua);
    }
    Arc::new(bridge)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn resolve_renderer_child_binary_uses_current_exe_under_any_name() {
        let custom = PathBuf::from("/usr/local/bin/custom-named-browser");
        let resolved = resolve_renderer_child_binary_from(None, Some(custom.clone()));
        assert_eq!(resolved, custom);
    }

    #[test]
    fn resolve_renderer_child_binary_finds_sibling_under_cargo_new_build_layout() {
        let root = std::env::temp_dir().join(format!("axp-oopif-layout-{}", std::process::id()));
        let out_dir = root.join("debug/build/axp-browser-bin/deadbeef/out");
        std::fs::create_dir_all(&out_dir).expect("create build layout");
        let expected = root
            .join("debug")
            .join(format!("axp-browser{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&expected, b"stub").expect("write sibling binary");
        let harness = out_dir.join("axp_browser_bin-deadbeef");

        let resolved = resolve_renderer_child_binary_from(None, Some(harness));
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(resolved, expected);
    }
}
