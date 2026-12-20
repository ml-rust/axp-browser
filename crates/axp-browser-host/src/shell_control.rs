//! Authenticated Unix-socket server and client helper for the two-tier shell control protocol.

use std::path::Path;
use std::time::Duration;

use axp_browser_ipc::peer_uid;
use axp_browser_present::bind_validated_listener;
use axp_browser_proto::{
    ControlPrivilege, MAX_CONTROL_FRAME_BYTES, ShellControlAuth, ShellControlCommand,
    ShellControlRequest, ShellControlResponse, decode_control_request, decode_control_response,
    encode_control_request, encode_control_response,
};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{UnixListener, UnixStream};

use crate::error::HostError;

/// Maximum time allowed for reading or writing a single shell control frame.
pub const SHELL_CONTROL_IO_TIMEOUT: Duration = Duration::from_secs(5);

const FRAME_PREFIX_BYTES: usize = 4;

/// Authenticated local Unix-socket server enforcing `SO_PEERCRED` eUID checks and
/// two-tier [`ShellControlAuth`] privilege separation.
pub struct ShellControlServer {
    listener: UnixListener,
    auth: ShellControlAuth,
    expected_uid: u32,
}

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
    pub async fn accept_one<F>(&self, mut dispatch: F) -> Result<(), HostError>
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

        let frame =
            tokio::time::timeout(SHELL_CONTROL_IO_TIMEOUT, read_length_prefixed(&mut stream))
                .await
                .map_err(|_| HostError::Ipc("shell control read timed out".to_owned()))??;
        let request =
            decode_control_request(&frame).map_err(|err| HostError::Protocol(err.to_string()))?;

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

        let encoded = encode_control_response(&response)
            .map_err(|err| HostError::Protocol(err.to_string()))?;
        tokio::time::timeout(
            SHELL_CONTROL_IO_TIMEOUT,
            write_and_flush(&mut stream, &encoded),
        )
        .await
        .map_err(|_| HostError::Ipc("shell control write timed out".to_owned()))??;
        Ok(())
    }
}

/// Send one [`ShellControlRequest`] to `socket_path` and decode the [`ShellControlResponse`].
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

    tokio::time::timeout(
        SHELL_CONTROL_IO_TIMEOUT,
        write_and_flush(&mut stream, &encoded),
    )
    .await
    .map_err(|_| HostError::Ipc("shell control write timed out".to_owned()))??;
    let frame = tokio::time::timeout(SHELL_CONTROL_IO_TIMEOUT, read_length_prefixed(&mut stream))
        .await
        .map_err(|_| HostError::Ipc("shell control read timed out".to_owned()))??;

    decode_control_response(&frame).map_err(|err| HostError::Protocol(err.to_string()))
}

async fn read_length_prefixed(stream: &mut UnixStream) -> Result<Vec<u8>, HostError> {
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

async fn write_and_flush(stream: &mut UnixStream, bytes: &[u8]) -> Result<(), HostError> {
    stream
        .write_all(bytes)
        .await
        .map_err(|err| HostError::Ipc(format!("shell control write failed: {err}")))?;
    stream
        .flush()
        .await
        .map_err(|err| HostError::Ipc(format!("shell control flush failed: {err}")))
}
