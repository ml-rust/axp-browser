//! Authenticated cross-OS shell control server and client helpers for the two-tier
//! shell control protocol (Unix domain socket on Unix, loopback TCP on all OSes).

use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
#[cfg(unix)]
use std::path::Path;
use std::time::Duration;

#[cfg(unix)]
use axp_browser_ipc::peer_uid;
#[cfg(unix)]
use axp_browser_present::bind_validated_listener;
use axp_browser_proto::{
    ControlPrivilege, MAX_CONTROL_FRAME_BYTES, ShellControlAuth, ShellControlCommand,
    ShellControlRequest, ShellControlResponse, decode_control_request, decode_control_response,
    encode_control_request, encode_control_response,
};
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
#[cfg(unix)]
use tokio::net::{UnixListener, UnixStream};

use crate::error::HostError;

/// Maximum time allowed for reading or writing a single shell control frame.
pub const SHELL_CONTROL_IO_TIMEOUT: Duration = Duration::from_secs(5);

/// Maximum allowed absolute zoom delta per `SetZoom` control request (milli-scale units).
pub const MAX_ZOOM_DELTA_MILLI: i32 = 4_750;

const FRAME_PREFIX_BYTES: usize = 4;

/// Validate command-level invariants before dispatching a [`ShellControlCommand`].
///
/// Enforces bounds on [`ShellControlCommand::SetZoom`] and [`ShellControlCommand::ToggleSplitPane`]
/// while allowing all other commands to proceed directly to host dispatch.
pub fn validate_shell_control_command(command: &ShellControlCommand) -> Result<(), String> {
    match command {
        ShellControlCommand::SetZoom {
            tab_id,
            delta_milli,
        } => {
            if *tab_id == 0 {
                return Err("SetZoom requires non-zero tab_id".to_owned());
            }
            if *delta_milli == 0 || delta_milli.saturating_abs() > MAX_ZOOM_DELTA_MILLI {
                return Err(format!(
                    "SetZoom delta_milli {delta_milli} out of bounds (1..={MAX_ZOOM_DELTA_MILLI})"
                ));
            }
            Ok(())
        }
        ShellControlCommand::ResetZoom { tab_id } => {
            if *tab_id == 0 {
                return Err("ResetZoom requires non-zero tab_id".to_owned());
            }
            Ok(())
        }
        ShellControlCommand::ToggleSplitPane { window_id } => {
            if *window_id == 0 {
                return Err("ToggleSplitPane requires non-zero window_id".to_owned());
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// Authenticated local Unix-socket server enforcing `SO_PEERCRED` eUID checks and
/// two-tier [`ShellControlAuth`] privilege separation.
#[cfg(unix)]
pub struct ShellControlServer {
    listener: UnixListener,
    auth: ShellControlAuth,
    expected_uid: u32,
}

#[cfg(unix)]
impl ShellControlServer {
    /// Bind a validated `0o700` Unix-domain listener for shell control requests.
    pub fn bind(
        socket_path: &Path,
        auth: ShellControlAuth,
        expected_uid: u32,
    ) -> Result<Self, HostError> {
        let listener = bind_validated_listener(socket_path)
            .map_err(|err| HostError::Server(err.to_string()))?;
        Ok(Self {
            listener,
            auth,
            expected_uid,
        })
    }

    /// Return a reference to the underlying bound [`UnixListener`].
    #[must_use]
    pub fn listener(&self) -> &UnixListener {
        &self.listener
    }

    /// Accept one connection, check peer UID, authorize the request, invoke `dispatch`,
    /// and write back the encoded [`ShellControlResponse`].
    pub async fn accept_one<F>(&self, dispatch: F) -> Result<(), HostError>
    where
        F: FnMut(ControlPrivilege, ShellControlCommand) -> Result<(), String>,
    {
        let (mut stream, _) = self
            .listener
            .accept()
            .await
            .map_err(|err| HostError::Ipc(format!("shell control accept failed: {err}")))?;

        let actual_uid =
            peer_uid(&stream).map_err(|err| HostError::Ipc(format!("peer_uid failed: {err}")))?;
        if actual_uid != self.expected_uid {
            return Err(HostError::Unauthorized(format!(
                "peer uid mismatch: expected {}, got {actual_uid}",
                self.expected_uid
            )));
        }

        handle_control_stream(&mut stream, &self.auth, dispatch).await
    }
}

/// Loopback-only authenticated TCP server for the two-tier shell control protocol.
///
/// Used natively on Windows and available across all platforms when loopback TCP
/// transport is selected.
pub struct TcpShellControlServer {
    listener: TcpListener,
    local_addr: SocketAddr,
    auth: ShellControlAuth,
}

impl TcpShellControlServer {
    /// Bind an ephemeral `127.0.0.1:0` loopback TCP listener for shell control requests.
    pub async fn bind_loopback(auth: ShellControlAuth) -> Result<Self, HostError> {
        let addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0));
        let listener = TcpListener::bind(addr)
            .await
            .map_err(|err| HostError::Server(format!("bind loopback control listener: {err}")))?;
        let local_addr = listener
            .local_addr()
            .map_err(|err| HostError::Server(format!("loopback control local_addr: {err}")))?;
        Ok(Self {
            listener,
            local_addr,
            auth,
        })
    }

    /// Return the bound loopback socket address.
    #[must_use]
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Accept one loopback connection, authorize the request, invoke `dispatch`,
    /// and write back the encoded [`ShellControlResponse`].
    pub async fn accept_one<F>(&self, dispatch: F) -> Result<(), HostError>
    where
        F: FnMut(ControlPrivilege, ShellControlCommand) -> Result<(), String>,
    {
        let (mut stream, peer) = self
            .listener
            .accept()
            .await
            .map_err(|err| HostError::Ipc(format!("loopback control accept failed: {err}")))?;
        if !peer.ip().is_loopback() {
            return Err(HostError::Unauthorized(
                "non-loopback control peer rejected".to_owned(),
            ));
        }
        handle_control_stream(&mut stream, &self.auth, dispatch).await
    }
}

/// Unified cross-OS shell control server dispatching over Unix domain sockets (Unix)
/// or authenticated loopback TCP (Windows / cross-OS).
pub enum CrossOsShellControlServer {
    /// Authenticated Unix domain socket listener (Linux and macOS).
    #[cfg(unix)]
    Unix(ShellControlServer),
    /// Authenticated loopback TCP listener (Windows and cross-OS loopback mode).
    Tcp(TcpShellControlServer),
}

impl CrossOsShellControlServer {
    /// Accept one authenticated control request on the active transport.
    pub async fn accept_one<F>(&self, dispatch: F) -> Result<(), HostError>
    where
        F: FnMut(ControlPrivilege, ShellControlCommand) -> Result<(), String>,
    {
        match self {
            #[cfg(unix)]
            Self::Unix(server) => server.accept_one(dispatch).await,
            Self::Tcp(server) => server.accept_one(dispatch).await,
        }
    }
}

/// Send one [`ShellControlRequest`] to a Unix domain socket and decode the [`ShellControlResponse`].
#[cfg(unix)]
pub async fn send_shell_control_request(
    socket_path: &Path,
    request: &ShellControlRequest,
) -> Result<ShellControlResponse, HostError> {
    let encoded =
        encode_control_request(request).map_err(|err| HostError::Protocol(err.to_string()))?;
    let mut stream =
        tokio::time::timeout(SHELL_CONTROL_IO_TIMEOUT, UnixStream::connect(socket_path))
            .await
            .map_err(|_| HostError::Ipc("shell control connect timed out".to_owned()))?
            .map_err(|err| HostError::Ipc(format!("shell control connect failed: {err}")))?;
    exchange_client_frame(&mut stream, &encoded).await
}

/// Send one [`ShellControlRequest`] to a loopback TCP address and decode the [`ShellControlResponse`].
pub async fn send_shell_control_request_tcp(
    addr: SocketAddr,
    request: &ShellControlRequest,
) -> Result<ShellControlResponse, HostError> {
    if !addr.ip().is_loopback() {
        return Err(HostError::Unauthorized(
            "shell control TCP target must be loopback".to_owned(),
        ));
    }
    let encoded =
        encode_control_request(request).map_err(|err| HostError::Protocol(err.to_string()))?;
    let mut stream = tokio::time::timeout(SHELL_CONTROL_IO_TIMEOUT, TcpStream::connect(addr))
        .await
        .map_err(|_| HostError::Ipc("shell control TCP connect timed out".to_owned()))?
        .map_err(|err| HostError::Ipc(format!("shell control TCP connect failed: {err}")))?;
    exchange_client_frame(&mut stream, &encoded).await
}

async fn handle_control_stream<S, F>(
    stream: &mut S,
    auth: &ShellControlAuth,
    mut dispatch: F,
) -> Result<(), HostError>
where
    S: AsyncRead + AsyncWrite + Unpin,
    F: FnMut(ControlPrivilege, ShellControlCommand) -> Result<(), String>,
{
    let frame = tokio::time::timeout(SHELL_CONTROL_IO_TIMEOUT, read_length_prefixed(stream))
        .await
        .map_err(|_| HostError::Ipc("shell control read timed out".to_owned()))??;
    let request =
        decode_control_request(&frame).map_err(|err| HostError::Protocol(err.to_string()))?;

    let response = match auth.authorize(
        request.token.as_deref().map(str::as_bytes),
        &request.command,
    ) {
        Ok(privilege) => match validate_shell_control_command(&request.command) {
            Ok(()) => match dispatch(privilege, request.command) {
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

    let encoded =
        encode_control_response(&response).map_err(|err| HostError::Protocol(err.to_string()))?;
    tokio::time::timeout(SHELL_CONTROL_IO_TIMEOUT, write_and_flush(stream, &encoded))
        .await
        .map_err(|_| HostError::Ipc("shell control write timed out".to_owned()))??;
    Ok(())
}

async fn exchange_client_frame<S>(
    stream: &mut S,
    encoded: &[u8],
) -> Result<ShellControlResponse, HostError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    tokio::time::timeout(SHELL_CONTROL_IO_TIMEOUT, write_and_flush(stream, encoded))
        .await
        .map_err(|_| HostError::Ipc("shell control write timed out".to_owned()))??;
    let frame = tokio::time::timeout(SHELL_CONTROL_IO_TIMEOUT, read_length_prefixed(stream))
        .await
        .map_err(|_| HostError::Ipc("shell control read timed out".to_owned()))??;
    decode_control_response(&frame).map_err(|err| HostError::Protocol(err.to_string()))
}

async fn read_length_prefixed<S>(stream: &mut S) -> Result<Vec<u8>, HostError>
where
    S: AsyncRead + Unpin,
{
    let mut prefix = [0u8; FRAME_PREFIX_BYTES];
    stream
        .read_exact(&mut prefix)
        .await
        .map_err(|err| HostError::Ipc(format!("shell control header read failed: {err}")))?;
    let payload_len = usize::try_from(u32::from_be_bytes(prefix))
        .map_err(|_| HostError::Protocol("control frame length overflow".to_owned()))?;
    if payload_len > MAX_CONTROL_FRAME_BYTES {
        return Err(HostError::Protocol(format!(
            "control frame too large: {payload_len} bytes (max {MAX_CONTROL_FRAME_BYTES})"
        )));
    }
    let mut frame = vec![0u8; FRAME_PREFIX_BYTES + payload_len];
    frame[..FRAME_PREFIX_BYTES].copy_from_slice(&prefix);
    stream
        .read_exact(&mut frame[FRAME_PREFIX_BYTES..])
        .await
        .map_err(|err| HostError::Ipc(format!("shell control payload read failed: {err}")))?;
    Ok(frame)
}

async fn write_and_flush<S>(stream: &mut S, bytes: &[u8]) -> Result<(), HostError>
where
    S: AsyncWrite + Unpin,
{
    stream
        .write_all(bytes)
        .await
        .map_err(|err| HostError::Ipc(format!("shell control write failed: {err}")))?;
    stream
        .flush()
        .await
        .map_err(|err| HostError::Ipc(format!("shell control flush failed: {err}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn tcp_control_server_dispatches_set_zoom_and_toggle_split_pane() {
        let token = "test-control-token-0123456789abcdef";
        let auth = ShellControlAuth::new(token.as_bytes().to_vec()).expect("valid auth");
        let server = TcpShellControlServer::bind_loopback(auth)
            .await
            .expect("bind loopback");
        let addr = server.local_addr();

        let accept_task = tokio::spawn(async move {
            let mut seen = Vec::new();
            for _ in 0..2 {
                server
                    .accept_one(|priv_level, cmd| {
                        assert_eq!(priv_level, ControlPrivilege::PrivilegedShell);
                        seen.push(cmd);
                        Ok(())
                    })
                    .await
                    .expect("accept request");
            }
            seen
        });

        let zoom_resp = send_shell_control_request_tcp(
            addr,
            &ShellControlRequest {
                token: Some(token.to_owned()),
                command: ShellControlCommand::SetZoom {
                    tab_id: 3,
                    delta_milli: 100,
                },
            },
        )
        .await
        .expect("send SetZoom");
        assert!(zoom_resp.ok);

        let split_resp = send_shell_control_request_tcp(
            addr,
            &ShellControlRequest {
                token: Some(token.to_owned()),
                command: ShellControlCommand::ToggleSplitPane { window_id: 1 },
            },
        )
        .await
        .expect("send ToggleSplitPane");
        assert!(split_resp.ok);

        let seen = accept_task.await.expect("join");
        assert_eq!(seen.len(), 2);
    }

    #[test]
    fn validate_shell_control_command_rejects_invalid_zoom_and_window() {
        assert!(
            validate_shell_control_command(&ShellControlCommand::SetZoom {
                tab_id: 0,
                delta_milli: 100,
            })
            .is_err()
        );
        assert!(
            validate_shell_control_command(&ShellControlCommand::SetZoom {
                tab_id: 1,
                delta_milli: 0,
            })
            .is_err()
        );
        assert!(
            validate_shell_control_command(&ShellControlCommand::ResetZoom { tab_id: 0 }).is_err()
        );
        assert!(
            validate_shell_control_command(&ShellControlCommand::ResetZoom { tab_id: 1 }).is_ok()
        );
        assert!(
            validate_shell_control_command(&ShellControlCommand::ToggleSplitPane { window_id: 0 })
                .is_err()
        );
    }
}
