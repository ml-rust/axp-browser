//! Desktop single-instance handoff and macOS `kAEGetURL` AppleEvent wiring.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};

use axp_browser_proto::{ShellControlCommand, ShellControlRequest};
use axp_browser_shell::ControlEndpoint;

use crate::desktop_transport::DesktopLaunchEndpoints;
use crate::single_instance::{
    HandoffCallback, InstanceOutcome, SingleInstanceGuard, acquire_or_handoff,
};

const MAX_PENDING_URLS: usize = 32;
const DISPATCH_QUEUE_CAPACITY: usize = 64;

/// Optional non-blocking wakeup callback invoked whenever a URL handoff is enqueued.
pub(crate) type WakeupCallback = Arc<dyn Fn() + Send + Sync>;

#[derive(Debug, Clone)]
enum ActiveControlTarget {
    #[cfg(unix)]
    Unix(PathBuf),
    Tcp(SocketAddr),
}

#[derive(Default)]
struct DispatcherState {
    tx: Option<mpsc::SyncSender<String>>,
    pending_urls: Vec<String>,
    on_wakeup: Option<WakeupCallback>,
}

/// Thread-safe, non-blocking URL dispatcher bridging single-instance handoffs and macOS
/// `kAEGetURL` AppleEvents into authoritative `ShellControlCommand::CreateTab` requests.
///
/// Dispatches over a single persistent background worker thread fed by a bounded channel
/// so macOS AppKit `handleGetURLEvent:withReplyEvent:` callbacks never block the main
/// runloop or stall idle `ControlFlow::Wait`.
pub(crate) struct DesktopUrlDispatcher {
    state: Mutex<DispatcherState>,
}

impl DesktopUrlDispatcher {
    fn new() -> Self {
        Self {
            state: Mutex::new(DispatcherState::default()),
        }
    }

    /// Attach an optional non-blocking wakeup callback (for example, an `EventLoopProxy`
    /// nudge or test observer) invoked when a URL is enqueued or dispatched.
    #[cfg(test)]
    pub(crate) fn set_wakeup(&self, wakeup: WakeupCallback) {
        if let Ok(mut guard) = self.state.lock() {
            guard.on_wakeup = Some(wakeup);
        }
    }

    /// Arm the dispatcher with the host's active control endpoint, start the persistent
    /// background dispatch worker, and flush any buffered startup URLs.
    pub(crate) fn arm(&self, endpoints: &DesktopLaunchEndpoints) {
        let Some(target) = resolve_control_target(endpoints) else {
            return;
        };
        let token = endpoints.control_token.clone();
        self.arm_target(target, token);
    }

    fn arm_target(&self, target: ActiveControlTarget, token: String) {
        let (tx, rx) = mpsc::sync_channel::<String>(DISPATCH_QUEUE_CAPACITY);
        let (drained, wakeup) = match self.state.lock() {
            Ok(mut guard) => {
                guard.tx = Some(tx.clone());
                let urls = std::mem::take(&mut guard.pending_urls);
                let cb = guard.on_wakeup.clone();
                (urls, cb)
            }
            Err(_) => return,
        };
        spawn_dispatch_worker(target, token, rx, wakeup.clone());
        for url in drained {
            if tx.try_send(url).is_ok()
                && let Some(ref cb) = wakeup
            {
                cb();
            }
        }
    }

    /// Enqueue or immediately hand off `CreateTab { url }` without blocking the caller.
    pub(crate) fn open_url(&self, url: String) {
        let trimmed = url.trim();
        if trimmed.is_empty() {
            return;
        }
        let owned = trimmed.to_owned();
        let dispatch = match self.state.lock() {
            Ok(mut guard) => {
                if let Some(ref sender) = guard.tx {
                    Some((sender.clone(), owned, guard.on_wakeup.clone()))
                } else {
                    if guard.pending_urls.len() < MAX_PENDING_URLS {
                        guard.pending_urls.push(owned);
                    }
                    None
                }
            }
            Err(_) => return,
        };
        if let Some((sender, url_to_send, wakeup)) = dispatch {
            if let Err(err) = sender.try_send(url_to_send) {
                eprintln!("axp-browser desktop: url handoff queue full or closed: {err}");
                return;
            }
            if let Some(cb) = wakeup {
                cb();
            }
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

fn spawn_dispatch_worker(
    target: ActiveControlTarget,
    token: String,
    rx: mpsc::Receiver<String>,
    wakeup: Option<WakeupCallback>,
) {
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
            while let Ok(url) = rx.recv() {
                let request = ShellControlRequest {
                    token: Some(token.clone()),
                    command: ShellControlCommand::CreateTab { url: Some(url) },
                };
                let target_clone = target.clone();
                let res = rt.block_on(async move {
                    match target_clone {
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
                } else if let Some(ref cb) = wakeup {
                    cb();
                }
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn dispatcher_buffers_until_armed_and_invokes_wakeup() {
        let dispatcher = DesktopUrlDispatcher::new();
        let wakeups = Arc::new(AtomicUsize::new(0));
        let wakeups_clone = Arc::clone(&wakeups);
        dispatcher.set_wakeup(Arc::new(move || {
            wakeups_clone.fetch_add(1, Ordering::Relaxed);
        }));

        dispatcher.open_url("   ".to_owned());
        dispatcher.open_url("https://example.com/startup".to_owned());

        let pending_count = dispatcher
            .state
            .lock()
            .expect("lock dispatcher")
            .pending_urls
            .len();
        assert_eq!(pending_count, 1);

        let dummy_addr: SocketAddr = "127.0.0.1:0".parse().expect("loopback addr");
        dispatcher.arm_target(ActiveControlTarget::Tcp(dummy_addr), "tok".to_owned());
        dispatcher.open_url("https://example.com/live".to_owned());

        let state = dispatcher.state.lock().expect("lock dispatcher");
        assert!(state.pending_urls.is_empty());
        assert!(state.tx.is_some());
        drop(state);
        assert!(wakeups.load(Ordering::Relaxed) >= 2);
    }
}
