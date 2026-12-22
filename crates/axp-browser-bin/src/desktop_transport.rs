//! Cross-OS transport abstraction for the desktop host sideband and shell control channel.

use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::path::PathBuf;
use std::time::Duration;

use axp_browser_present::{
    PresentError, SidebandFrameMeta, TcpSidebandServer, TcpSidebandSession, ViewerInputEvent,
};
use axp_browser_proto::{
    ControlPrivilege, HostEvent, MAX_CONTROL_FRAME_BYTES, ShellControlAuth, ShellControlCommand,
    ShellControlResponse, decode_control_request, encode_control_response,
};
use axp_browser_shell::ControlEndpoint;
use axp_browser_shell::SidebandEndpoint;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};

#[cfg(not(target_os = "linux"))]
use axp_browser_host::mint_surface_token;
#[cfg(target_os = "linux")]
use axp_browser_host::{ShellControlServer, mint_surface_token};
#[cfg(target_os = "linux")]
use axp_browser_present::{SidebandServer, bind_validated_listener};

const CONTROL_FRAME_PREFIX_BYTES: usize = 4;
const CONTROL_IO_TIMEOUT: Duration = Duration::from_secs(5);

/// Transport backend selected for desktop host-to-shell sideband and control IPC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesktopTransportConfig {
    /// Unix domain socket + `memfd` presentation sideband (Linux only).
    #[cfg(target_os = "linux")]
    Unix,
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
        #[cfg(not(target_os = "linux"))]
        {
            Self::LoopbackTcp
        }
    }

    /// Force the cross-OS loopback TCP transport even on Linux.
    #[must_use]
    pub const fn loopback_tcp() -> Self {
        Self::LoopbackTcp
    }
}

/// Prepared shell-facing endpoint addresses and auth tokens returned by the host on startup.
#[derive(Debug, Clone)]
pub struct DesktopLaunchEndpoints {
    /// Optional Unix socket path for sideband frames (Linux `Unix` mode).
    pub sideband_socket: Option<PathBuf>,
    /// Typed sideband endpoint (`Tcp` in `LoopbackTcp` mode).
    pub sideband_endpoint: Option<SidebandEndpoint>,
    /// Constant-time authenticated surface token.
    pub surface_token: String,
    /// Optional Unix socket path for shell control requests (Linux `Unix` mode).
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

/// Bound host-side shell control server.
pub(crate) enum BoundControlServer {
    #[cfg(target_os = "linux")]
    Unix(ShellControlServer),
    Tcp(TcpControlServer),
}

impl BoundControlServer {
    pub(crate) async fn accept_one<F>(&self, dispatch: F) -> Result<(), String>
    where
        F: FnMut(ControlPrivilege, ShellControlCommand) -> Result<(), String>,
    {
        match self {
            #[cfg(target_os = "linux")]
            Self::Unix(server) => server
                .accept_one(dispatch)
                .await
                .map_err(|err| err.to_string()),
            Self::Tcp(server) => server.accept_one(dispatch).await,
        }
    }
}

/// Loopback-only authenticated TCP server for the two-tier shell control protocol.
pub(crate) struct TcpControlServer {
    listener: TcpListener,
    local_addr: SocketAddr,
    auth: ShellControlAuth,
}

impl TcpControlServer {
    pub(crate) async fn bind_loopback(auth: ShellControlAuth) -> Result<Self, String> {
        let addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0));
        let listener = TcpListener::bind(addr)
            .await
            .map_err(|err| format!("bind loopback control listener: {err}"))?;
        let local_addr = listener
            .local_addr()
            .map_err(|err| format!("loopback control local_addr: {err}"))?;
        Ok(Self {
            listener,
            local_addr,
            auth,
        })
    }

    pub(crate) fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub(crate) async fn accept_one<F>(&self, mut dispatch: F) -> Result<(), String>
    where
        F: FnMut(ControlPrivilege, ShellControlCommand) -> Result<(), String>,
    {
        let (mut stream, peer) = self
            .listener
            .accept()
            .await
            .map_err(|err| format!("loopback control accept failed: {err}"))?;
        if !peer.ip().is_loopback() {
            return Err("non-loopback control peer rejected".to_owned());
        }

        let frame = tokio::time::timeout(CONTROL_IO_TIMEOUT, read_control_frame(&mut stream))
            .await
            .map_err(|_| "loopback control read timed out".to_owned())??;
        let request = decode_control_request(&frame).map_err(|err| err.to_string())?;
        let response = match self.auth.authorize(
            request.token.as_deref().map(str::as_bytes),
            &request.command,
        ) {
            Ok(privilege) => match dispatch(privilege, request.command) {
                Ok(()) => ShellControlResponse {
                    ok: true,
                    privilege: Some(privilege),
                    error: None,
                },
                Err(msg) => ShellControlResponse {
                    ok: false,
                    privilege: Some(privilege),
                    error: Some(msg),
                },
            },
            Err(err) => ShellControlResponse {
                ok: false,
                privilege: None,
                error: Some(err.to_string()),
            },
        };
        let encoded = encode_control_response(&response).map_err(|err| err.to_string())?;
        tokio::time::timeout(
            CONTROL_IO_TIMEOUT,
            write_control_frame(&mut stream, &encoded),
        )
        .await
        .map_err(|_| "loopback control write timed out".to_owned())??;
        Ok(())
    }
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
            bind_unix_endpoints(surface_token, control_token, control_auth)
        }
        DesktopTransportConfig::LoopbackTcp => {
            let sideband_server = TcpSidebandServer::bind_loopback()
                .await
                .map_err(|err| err.to_string())?;
            let sideband_addr = sideband_server.local_addr();
            let control_server = TcpControlServer::bind_loopback(control_auth).await?;
            let control_addr = control_server.local_addr();
            Ok((
                BoundSidebandListener::Tcp(sideband_server),
                BoundControlServer::Tcp(control_server),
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
    }
}

#[cfg(target_os = "linux")]
fn bind_unix_endpoints(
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
        .map_err(|err| format!("failed to create sideband dir {}: {err}", dir.display()))?;
    let socket_path = dir.join("sideband.sock");
    let control_socket_path = dir.join("control.sock");

    let expected_uid = current_effective_uid().inspect_err(|_| {
        let _ = std::fs::remove_dir_all(&dir);
    })?;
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
        BoundControlServer::Unix(control_server),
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

#[cfg(target_os = "linux")]
fn current_effective_uid() -> Result<u32, String> {
    let status = std::fs::read_to_string("/proc/self/status")
        .map_err(|err| format!("read /proc/self/status failed: {err}"))?;
    status
        .lines()
        .find_map(|line| line.strip_prefix("Uid:"))
        .and_then(|rest| rest.split_whitespace().nth(1))
        .ok_or_else(|| "missing effective uid in /proc/self/status".to_owned())?
        .parse::<u32>()
        .map_err(|err| format!("invalid effective uid: {err}"))
}

async fn read_control_frame(stream: &mut TcpStream) -> Result<Vec<u8>, String> {
    let mut prefix = [0u8; CONTROL_FRAME_PREFIX_BYTES];
    stream
        .read_exact(&mut prefix)
        .await
        .map_err(|err| format!("loopback control header read failed: {err}"))?;
    let payload_len = usize::try_from(u32::from_be_bytes(prefix))
        .map_err(|_| "control frame length overflow".to_owned())?;
    if payload_len > MAX_CONTROL_FRAME_BYTES {
        return Err(format!(
            "control frame too large: {payload_len} bytes (max {MAX_CONTROL_FRAME_BYTES})"
        ));
    }
    let mut frame = vec![0u8; CONTROL_FRAME_PREFIX_BYTES + payload_len];
    frame[..CONTROL_FRAME_PREFIX_BYTES].copy_from_slice(&prefix);
    stream
        .read_exact(&mut frame[CONTROL_FRAME_PREFIX_BYTES..])
        .await
        .map_err(|err| format!("loopback control payload read failed: {err}"))?;
    Ok(frame)
}

async fn write_control_frame(stream: &mut TcpStream, bytes: &[u8]) -> Result<(), String> {
    stream
        .write_all(bytes)
        .await
        .map_err(|err| format!("loopback control write failed: {err}"))?;
    stream
        .flush()
        .await
        .map_err(|err| format!("loopback control flush failed: {err}"))
}
