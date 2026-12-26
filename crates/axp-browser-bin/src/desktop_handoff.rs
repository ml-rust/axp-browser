//! Desktop single-instance handoff and macOS `kAEGetURL` AppleEvent wiring.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axp_browser_proto::{ShellControlCommand, ShellControlRequest};
use axp_browser_shell::ControlEndpoint;

use crate::desktop_transport::DesktopLaunchEndpoints;
use crate::single_instance::{
    HandoffCallback, InstanceOutcome, SingleInstanceGuard, acquire_or_handoff,
};

#[derive(Debug, Clone)]
enum ActiveControlTarget {
    #[cfg(unix)]
    Unix(PathBuf),
    Tcp(SocketAddr),
}

#[derive(Default)]
struct DispatcherState {
    target: Option<(ActiveControlTarget, String)>,
    pending_urls: Vec<String>,
}

/// Thread-safe URL dispatcher bridging single-instance handoffs and macOS `kAEGetURL`
/// events into authoritative `ShellControlCommand::CreateTab` requests.
pub(crate) struct DesktopUrlDispatcher {
    state: Mutex<DispatcherState>,
}

impl DesktopUrlDispatcher {
    fn new() -> Self {
        Self {
            state: Mutex::new(DispatcherState::default()),
        }
    }

    /// Arm the dispatcher with the host's active control endpoint and flush buffered URLs.
    pub(crate) fn arm(&self, endpoints: &DesktopLaunchEndpoints) {
        let Some(target) = resolve_control_target(endpoints) else {
            return;
        };
        let token = endpoints.control_token.clone();
        let drained = match self.state.lock() {
            Ok(mut guard) => {
                guard.target = Some((target.clone(), token.clone()));
                std::mem::take(&mut guard.pending_urls)
            }
            Err(_) => return,
        };
        for url in drained {
            spawn_create_tab_dispatch(target.clone(), token.clone(), url);
        }
    }

    /// Enqueue or immediately dispatch `CreateTab { url }` to the active desktop host.
    pub(crate) fn open_url(&self, url: String) {
        let trimmed = url.trim();
        if trimmed.is_empty() {
            return;
        }
        let owned = trimmed.to_owned();
        let target = match self.state.lock() {
            Ok(mut guard) => {
                if let Some((ref target, ref token)) = guard.target {
                    Some((target.clone(), token.clone()))
                } else {
                    if guard.pending_urls.len() < 32 {
                        guard.pending_urls.push(owned.clone());
                    }
                    None
                }
            }
            Err(_) => None,
        };
        if let Some((target, token)) = target {
            spawn_create_tab_dispatch(target, token, owned);
        }
    }
}

/// Outcome of acquiring the profile single-instance lock before desktop startup.
pub(crate) enum DesktopInstanceState {
    /// Primary instance owns the lock and active URL dispatcher.
    Primary {
        _guard: SingleInstanceGuard,
        dispatcher: Arc<DesktopUrlDispatcher>,
    },
    /// Secondary instance forwarded its URLs to the running primary and should exit 0.
    HandedOff,
}

/// Acquire the per-profile single-instance lock (or hand off `initial_url` to an existing
/// instance) and install the macOS `kAEGetURL` AppleEvent handler on primary instances.
pub(crate) fn init_single_instance_and_macos_events(
    profile: &str,
    data_dir: Option<&Path>,
    initial_url: Option<&str>,
) -> Result<DesktopInstanceState, String> {
    let profile_data_dir = match data_dir {
        Some(dir) => dir.to_path_buf(),
        None => std::env::temp_dir()
            .join("axp-browser-profiles")
            .join(sanitize_profile_segment(profile)),
    };
    let runtime_dir = resolve_runtime_dir();

    let dispatcher = Arc::new(DesktopUrlDispatcher::new());
    let handoff_dispatcher = Arc::clone(&dispatcher);
    let on_handoff: HandoffCallback = Arc::new(move |urls, _activate_window| {
        for url in urls {
            handoff_dispatcher.open_url(url);
        }
    });

    let handoff_urls: Vec<String> = initial_url
        .map(str::trim)
        .filter(|u| !u.is_empty())
        .map(ToOwned::to_owned)
        .into_iter()
        .collect();

    match acquire_or_handoff(&profile_data_dir, &runtime_dir, handoff_urls, on_handoff) {
        Ok(InstanceOutcome::HandedOff) => Ok(DesktopInstanceState::HandedOff),
        Ok(InstanceOutcome::Primary(guard)) => {
            let macos_dispatcher = Arc::clone(&dispatcher);
            axp_browser_macos_events::install_open_url_handler(Arc::new(move |url| {
                macos_dispatcher.open_url(url);
            }));
            Ok(DesktopInstanceState::Primary {
                _guard: guard,
                dispatcher,
            })
        }
        Err(err) => Err(err.to_string()),
    }
}

fn resolve_control_target(endpoints: &DesktopLaunchEndpoints) -> Option<ActiveControlTarget> {
    if let Some(ref endpoint) = endpoints.control_endpoint {
        match endpoint {
            #[cfg(unix)]
            ControlEndpoint::Unix(path) => return Some(ActiveControlTarget::Unix(path.clone())),
            ControlEndpoint::Tcp(addr) => return Some(ActiveControlTarget::Tcp(*addr)),
        }
    }
    #[cfg(unix)]
    if let Some(ref path) = endpoints.control_socket {
        return Some(ActiveControlTarget::Unix(path.clone()));
    }
    None
}

fn spawn_create_tab_dispatch(target: ActiveControlTarget, token: String, url: String) {
    let _ = std::thread::Builder::new()
        .name("axp-url-handoff".to_owned())
        .spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_io()
                .enable_time()
                .build()
            else {
                return;
            };
            let request = ShellControlRequest {
                token: Some(token),
                command: ShellControlCommand::CreateTab { url: Some(url) },
            };
            let res = rt.block_on(async move {
                match target {
                    #[cfg(unix)]
                    ActiveControlTarget::Unix(path) => {
                        axp_browser_host::send_shell_control_request(&path, &request).await
                    }
                    ActiveControlTarget::Tcp(addr) => {
                        axp_browser_host::send_shell_control_request_tcp(addr, &request).await
                    }
                }
            });
            if let Err(err) = res {
                eprintln!("axp-browser desktop: url handoff CreateTab failed: {err}");
            }
        });
}

fn resolve_runtime_dir() -> PathBuf {
    #[cfg(unix)]
    if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(dir).join("axp-browser");
    }
    std::env::temp_dir().join("axp-browser-runtime")
}

fn sanitize_profile_segment(profile: &str) -> String {
    let cleaned: String = profile
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() {
        "default".to_owned()
    } else {
        cleaned
    }
}
