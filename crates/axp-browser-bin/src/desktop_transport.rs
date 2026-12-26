//! Cross-OS transport abstraction for the desktop host sideband and shell control channel.

use std::path::PathBuf;

#[cfg(unix)]
use axp_browser_host::ShellControlServer;
use axp_browser_host::{CrossOsShellControlServer, TcpShellControlServer, mint_surface_token};
#[cfg(unix)]
use axp_browser_ipc::current_euid;
use axp_browser_present::{
    PresentError, SidebandFrameMeta, TcpSidebandServer, TcpSidebandSession, ViewerInputEvent,
};
#[cfg(target_os = "linux")]
use axp_browser_present::{SidebandServer, bind_validated_listener};
use axp_browser_proto::{ControlPrivilege, HostEvent, ShellControlAuth, ShellControlCommand};
use axp_browser_shell::{ControlEndpoint, SidebandEndpoint};

/// Environment variable overriding the desktop presentation and control transport.
pub const DESKTOP_TRANSPORT_ENV: &str = "AXP_DESKTOP_TRANSPORT";

/// Transport backend selected for desktop host-to-shell sideband and control IPC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesktopTransportConfig {
    /// Unix domain socket + `memfd` presentation sideband and Unix control socket (Linux).
    #[cfg(target_os = "linux")]
    Unix,
    /// Unix domain socket control server paired with loopback TCP frame sideband (macOS / Unix).
    #[cfg(all(unix, not(target_os = "linux")))]
    UnixControlLoopbackSideband,
    /// Loopback-only TCP presentation sideband and control channel (Linux, macOS, Windows).
    LoopbackTcp,
}

impl DesktopTransportConfig {
    /// Return the default transport for the current operating system.
    #[must_use]
    pub const fn platform_default() -> Self {
        #[cfg(target_os = "linux")]
        {
            Self::Unix
        }
        #[cfg(all(unix, not(target_os = "linux")))]
        {
            Self::UnixControlLoopbackSideband
        }
        #[cfg(not(unix))]
        {
            Self::LoopbackTcp
        }
    }

    /// Force the cross-OS loopback TCP transport even on Unix.
    #[must_use]
    pub const fn loopback_tcp() -> Self {
        Self::LoopbackTcp
    }

    /// Parse a transport override value (`auto`, `unix`, or `loopback-tcp`).
    pub fn parse_override(value: &str) -> Result<Self, String> {
        match value.trim().to_ascii_lowercase().as_str() {
            "" | "auto" => Ok(Self::platform_default()),
            "loopback-tcp" | "loopback_tcp" | "tcp" => Ok(Self::LoopbackTcp),
            "unix" => {
                #[cfg(target_os = "linux")]
                {
                    Ok(Self::Unix)
                }
                #[cfg(all(unix, not(target_os = "linux")))]
                {
                    Ok(Self::UnixControlLoopbackSideband)
                }
                #[cfg(not(unix))]
                {
                    Err("unix desktop transport is not supported on this platform".to_owned())
                }
            }
            other => Err(format!(
                "invalid desktop transport `{other}`; expected auto, unix, or loopback-tcp"
            )),
        }
    }

    /// Resolve transport config from an optional CLI `--transport` value, falling back to
    /// `AXP_DESKTOP_TRANSPORT` and then [`Self::platform_default`].
    pub fn resolve(cli_override: Option<&str>) -> Result<Self, String> {
        if let Some(raw) = cli_override {
            return Self::parse_override(raw);
        }
        if let Ok(env_val) = std::env::var(DESKTOP_TRANSPORT_ENV)
            && !env_val.trim().is_empty()
        {
            return Self::parse_override(&env_val);
        }
        Ok(Self::platform_default())
    }
}

/// Prepared shell-facing endpoint addresses and auth tokens returned by the host on startup.
#[derive(Debug, Clone)]
pub struct DesktopLaunchEndpoints {
    /// Optional Unix socket path for sideband frames (Linux `Unix` mode).
    pub sideband_socket: Option<PathBuf>,
    /// Typed sideband endpoint (`Tcp` in loopback frame mode).
    pub sideband_endpoint: Option<SidebandEndpoint>,
    /// Constant-time authenticated surface token.
    pub surface_token: String,
    /// Optional Unix socket path for shell control requests (Linux & macOS).
    pub control_socket: Option<PathBuf>,
    /// Typed control endpoint (`Tcp` in `LoopbackTcp` mode).
    pub control_endpoint: Option<ControlEndpoint>,
    /// Constant-time authenticated privileged control token.
    pub control_token: String,
    /// Temporary directory to clean up when the host session exits.
    pub temp_dir: Option<PathBuf>,
}

/// Bound host-side sideband listener awaiting one authenticated viewer connection.
pub(crate) enum BoundSidebandListener {
    #[cfg(target_os = "linux")]
    Unix {
        listener: tokio::net::UnixListener,
        expected_uid: u32,
    },
    Tcp(TcpSidebandServer),
}

/// Active authenticated host-side sideband session.
pub(crate) enum DesktopSidebandSession {
    #[cfg(target_os = "linux")]
    Unix(SidebandServer),
    Tcp(TcpSidebandSession),
}

impl DesktopSidebandSession {
    pub(crate) async fn send_frame(
        &mut self,
        meta: &SidebandFrameMeta,
        rgba: &[u8],
    ) -> Result<(), String> {
        match self {
            #[cfg(target_os = "linux")]
            Self::Unix(server) => server
                .send_frame(meta, rgba)
                .await
                .map_err(|err| format!("sideband send_frame failed: {err}")),
            Self::Tcp(session) => session
                .send_frame(meta, rgba)
                .await
                .map_err(|err| format!("tcp sideband send_frame failed: {err}")),
        }
    }

    pub(crate) async fn send_event(&mut self, event: &HostEvent) -> Result<(), PresentError> {
        match self {
            #[cfg(target_os = "linux")]
            Self::Unix(server) => server.send_event(event).await,
            Self::Tcp(session) => session.send_event(event).await,
        }
    }

    pub(crate) async fn recv_input(&mut self) -> Result<ViewerInputEvent, String> {
        match self {
            #[cfg(target_os = "linux")]
            Self::Unix(server) => server
                .recv_input()
                .await
                .map_err(|err| format!("sideband recv_input failed: {err}")),
            Self::Tcp(session) => session
                .recv_input()
                .await
                .map_err(|err| format!("tcp sideband recv_input failed: {err}")),
        }
    }
}

/// Bound host-side shell control server delegating to [`CrossOsShellControlServer`].
pub(crate) struct BoundControlServer {
    inner: CrossOsShellControlServer,
}

impl BoundControlServer {
    pub(crate) async fn accept_one<F>(&self, dispatch: F) -> Result<(), String>
    where
        F: FnMut(ControlPrivilege, ShellControlCommand) -> Result<(), String>,
    {
        self.inner
            .accept_one(dispatch)
            .await
            .map_err(|err| err.to_string())
    }
}

pub(crate) fn spawn_control_accept_task(
    control_server: BoundControlServer,
    ctrl_tx: tokio::sync::mpsc::Sender<ShellControlCommand>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            if ctrl_tx.is_closed() {
                break;
            }
            let res = control_server
                .accept_one(|privilege, command| {
                    if privilege != ControlPrivilege::PrivilegedShell
                        && command.requires_privileged_shell()
                    {
                        return Err("privileged shell token required".to_owned());
                    }
                    if crate::desktop_settings::is_allowed_desktop_control_command(&command) {
                        ctrl_tx
                            .try_send(command)
                            .map_err(|err| format!("control channel unavailable: {err}"))
                    } else {
                        Err(format!(
                            "unsupported desktop control command: {}",
                            command.kind_name()
                        ))
                    }
                })
                .await;
            if let Err(err) = res {
                eprintln!("axp-browser desktop control error: {err}");
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
        }
    })
}

pub(crate) async fn bind_desktop_endpoints(
    transport: DesktopTransportConfig,
) -> Result<
    (
        BoundSidebandListener,
        BoundControlServer,
        DesktopLaunchEndpoints,
    ),
    String,
> {
    let surface_token =
        mint_surface_token().map_err(|err| format!("failed to mint surface token: {err}"))?;
    let control_token =
        mint_surface_token().map_err(|err| format!("failed to mint control token: {err}"))?;
    let control_auth =
        ShellControlAuth::new(control_token.as_bytes().to_vec()).map_err(|err| err.to_string())?;

    match transport {
        #[cfg(target_os = "linux")]
        DesktopTransportConfig::Unix => {
            bind_linux_unix_endpoints(surface_token, control_token, control_auth)
        }
        #[cfg(all(unix, not(target_os = "linux")))]
        DesktopTransportConfig::UnixControlLoopbackSideband => {
            bind_unix_control_loopback_sideband(surface_token, control_token, control_auth).await
        }
        DesktopTransportConfig::LoopbackTcp => {
            bind_loopback_tcp_endpoints(surface_token, control_token, control_auth).await
        }
    }
}

async fn bind_loopback_tcp_endpoints(
    surface_token: String,
    control_token: String,
    control_auth: ShellControlAuth,
) -> Result<
    (
        BoundSidebandListener,
        BoundControlServer,
        DesktopLaunchEndpoints,
    ),
    String,
> {
    let sideband_server = TcpSidebandServer::bind_loopback()
        .await
        .map_err(|err| err.to_string())?;
    let sideband_addr = sideband_server.local_addr();
    let control_server = TcpShellControlServer::bind_loopback(control_auth)
        .await
        .map_err(|err| err.to_string())?;
    let control_addr = control_server.local_addr();
    Ok((
        BoundSidebandListener::Tcp(sideband_server),
        BoundControlServer {
            inner: CrossOsShellControlServer::Tcp(control_server),
        },
        DesktopLaunchEndpoints {
            sideband_socket: None,
            sideband_endpoint: Some(SidebandEndpoint::Tcp(sideband_addr)),
            surface_token,
            control_socket: None,
            control_endpoint: Some(ControlEndpoint::Tcp(control_addr)),
            control_token,
            temp_dir: None,
        },
    ))
}

#[cfg(unix)]
fn create_private_runtime_dir() -> Result<PathBuf, String> {
    use std::os::unix::fs::DirBuilderExt as _;
    use std::time::{SystemTime, UNIX_EPOCH};

    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|err| format!("system clock error: {err}"))?
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("axp-desktop-{}-{nonce}", std::process::id()));
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .map_err(|err| {
            format!(
                "failed to create desktop socket dir {}: {err}",
                dir.display()
            )
        })?;
    Ok(dir)
}

#[cfg(target_os = "linux")]
fn bind_linux_unix_endpoints(
    surface_token: String,
    control_token: String,
    control_auth: ShellControlAuth,
) -> Result<
    (
        BoundSidebandListener,
        BoundControlServer,
        DesktopLaunchEndpoints,
    ),
    String,
> {
    let dir = create_private_runtime_dir()?;
    let socket_path = dir.join("sideband.sock");
    let control_socket_path = dir.join("control.sock");
    let expected_uid = current_euid();

    let listener = bind_validated_listener(&socket_path).map_err(|err| {
        let _ = std::fs::remove_dir_all(&dir);
        err.to_string()
    })?;
    let control_server = ShellControlServer::bind(&control_socket_path, control_auth, expected_uid)
        .map_err(|err| {
            let _ = std::fs::remove_dir_all(&dir);
            err.to_string()
        })?;

    Ok((
        BoundSidebandListener::Unix {
            listener,
            expected_uid,
        },
        BoundControlServer {
            inner: CrossOsShellControlServer::Unix(control_server),
        },
        DesktopLaunchEndpoints {
            sideband_socket: Some(socket_path),
            sideband_endpoint: None,
            surface_token,
            control_socket: Some(control_socket_path),
            control_endpoint: None,
            control_token,
            temp_dir: Some(dir),
        },
    ))
}

#[cfg(all(unix, not(target_os = "linux")))]
async fn bind_unix_control_loopback_sideband(
    surface_token: String,
    control_token: String,
    control_auth: ShellControlAuth,
) -> Result<
    (
        BoundSidebandListener,
        BoundControlServer,
        DesktopLaunchEndpoints,
    ),
    String,
> {
    let dir = create_private_runtime_dir()?;
    let control_socket_path = dir.join("control.sock");
    let expected_uid = current_euid();

    let sideband_server = TcpSidebandServer::bind_loopback().await.map_err(|err| {
        let _ = std::fs::remove_dir_all(&dir);
        err.to_string()
    })?;
    let sideband_addr = sideband_server.local_addr();
    let control_server = ShellControlServer::bind(&control_socket_path, control_auth, expected_uid)
        .map_err(|err| {
            let _ = std::fs::remove_dir_all(&dir);
            err.to_string()
        })?;

    Ok((
        BoundSidebandListener::Tcp(sideband_server),
        BoundControlServer {
            inner: CrossOsShellControlServer::Unix(control_server),
        },
        DesktopLaunchEndpoints {
            sideband_socket: None,
            sideband_endpoint: Some(SidebandEndpoint::Tcp(sideband_addr)),
            surface_token,
            control_socket: Some(control_socket_path),
            control_endpoint: None,
            control_token,
            temp_dir: Some(dir),
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_override_accepts_auto_loopback_tcp_and_unix() {
        assert_eq!(
            DesktopTransportConfig::parse_override("auto").expect("auto"),
            DesktopTransportConfig::platform_default()
        );
        assert_eq!(
            DesktopTransportConfig::parse_override("loopback-tcp").expect("loopback-tcp"),
            DesktopTransportConfig::LoopbackTcp
        );
        assert_eq!(
            DesktopTransportConfig::parse_override("LOOPBACK_TCP").expect("loopback_tcp"),
            DesktopTransportConfig::LoopbackTcp
        );
        #[cfg(target_os = "linux")]
        assert_eq!(
            DesktopTransportConfig::parse_override("unix").expect("unix"),
            DesktopTransportConfig::Unix
        );
        assert!(DesktopTransportConfig::parse_override("bogus").is_err());
    }
}
