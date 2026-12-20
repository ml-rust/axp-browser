//! Authenticated two-tier shell control protocol re-exported from `axp-browser-proto`.

use std::fmt;

use axp_browser_proto::ProtoError;
pub use axp_browser_proto::{
    ControlPrivilege, MAX_CONTROL_FRAME_BYTES, ShellControlCommand, ShellControlRequest,
    ShellControlResponse,
};

use crate::error::ShellError;

fn map_proto_error(err: ProtoError) -> ShellError {
    match err {
        ProtoError::ControlFrameTooLarge { len, max } => {
            ShellError::ControlFrameTooLarge { len, max }
        }
        ProtoError::Unauthorized(msg) => ShellError::Unauthorized(msg),
        ProtoError::PrivilegedActionDenied(msg) => ShellError::PrivilegedActionDenied(msg),
        ProtoError::Serialization(msg) => ShellError::Serialization(msg),
        other => ShellError::InvalidState(other.to_string()),
    }
}

/// Authenticator holding the shell's minted CSPRNG token with redacted [`fmt::Debug`].
pub struct ShellControlAuth {
    inner: axp_browser_proto::ShellControlAuth,
}

impl fmt::Debug for ShellControlAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.inner.fmt(f)
    }
}

impl ShellControlAuth {
    /// Construct a [`ShellControlAuth`] from a minted non-empty CSPRNG token.
    pub fn new(token: Vec<u8>) -> Result<Self, ShellError> {
        axp_browser_proto::ShellControlAuth::new(token)
            .map(|inner| Self { inner })
            .map_err(map_proto_error)
    }

    /// Check the presented token in constant time and authorize `cmd`.
    pub fn authorize(
        &self,
        token: Option<&[u8]>,
        cmd: &ShellControlCommand,
    ) -> Result<ControlPrivilege, ShellError> {
        self.inner.authorize(token, cmd).map_err(map_proto_error)
    }
}

/// Encode a [`ShellControlCommand`] as a 4-byte big-endian length prefix followed by JSON bytes.
pub fn encode_control_frame(cmd: &ShellControlCommand) -> Result<Vec<u8>, ShellError> {
    axp_browser_proto::encode_control_frame(cmd).map_err(map_proto_error)
}

/// Decode a length-prefixed JSON control frame, enforcing [`MAX_CONTROL_FRAME_BYTES`].
pub fn decode_control_frame(frame: &[u8]) -> Result<ShellControlCommand, ShellError> {
    axp_browser_proto::decode_control_frame(frame).map_err(map_proto_error)
}

/// Encode a [`ShellControlRequest`] as a length-prefixed JSON frame.
pub fn encode_control_request(req: &ShellControlRequest) -> Result<Vec<u8>, ShellError> {
    axp_browser_proto::encode_control_request(req).map_err(map_proto_error)
}

/// Decode a length-prefixed JSON [`ShellControlRequest`] frame.
pub fn decode_control_request(frame: &[u8]) -> Result<ShellControlRequest, ShellError> {
    axp_browser_proto::decode_control_request(frame).map_err(map_proto_error)
}

/// Encode a [`ShellControlResponse`] as a length-prefixed JSON frame.
pub fn encode_control_response(resp: &ShellControlResponse) -> Result<Vec<u8>, ShellError> {
    axp_browser_proto::encode_control_response(resp).map_err(map_proto_error)
}

/// Decode a length-prefixed JSON [`ShellControlResponse`] frame.
pub fn decode_control_response(frame: &[u8]) -> Result<ShellControlResponse, ShellError> {
    axp_browser_proto::decode_control_response(frame).map_err(map_proto_error)
}

#[cfg(unix)]
pub(crate) fn send_control_request_blocking(
    socket_path: &std::path::Path,
    request: &ShellControlRequest,
) -> Result<(), String> {
    use std::io::{Read as _, Write as _};
    use std::os::unix::net::UnixStream;
    use std::time::Duration;

    const CONTROL_IO_TIMEOUT: Duration = Duration::from_millis(250);
    const FRAME_PREFIX_BYTES: usize = 4;

    let encoded = encode_control_request(request).map_err(|err| err.to_string())?;
    let mut stream = UnixStream::connect(socket_path).map_err(|err| err.to_string())?;
    stream
        .set_read_timeout(Some(CONTROL_IO_TIMEOUT))
        .map_err(|err| err.to_string())?;
    stream
        .set_write_timeout(Some(CONTROL_IO_TIMEOUT))
        .map_err(|err| err.to_string())?;
    stream.write_all(&encoded).map_err(|err| err.to_string())?;
    stream.flush().map_err(|err| err.to_string())?;

    let mut prefix = [0u8; FRAME_PREFIX_BYTES];
    stream
        .read_exact(&mut prefix)
        .map_err(|err| err.to_string())?;
    let payload_len = usize::try_from(u32::from_be_bytes(prefix))
        .map_err(|_| "control response length overflow".to_owned())?;
    if payload_len > MAX_CONTROL_FRAME_BYTES {
        return Err("control response exceeds max frame size".to_owned());
    }
    let mut frame = vec![0u8; FRAME_PREFIX_BYTES + payload_len];
    frame[..FRAME_PREFIX_BYTES].copy_from_slice(&prefix);
    stream
        .read_exact(&mut frame[FRAME_PREFIX_BYTES..])
        .map_err(|err| err.to_string())?;
    let resp = decode_control_response(&frame).map_err(|err| err.to_string())?;
    if !resp.ok {
        let detail = resp.error.unwrap_or_else(|| "request rejected".to_owned());
        return Err(format!("control request rejected: {detail}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axp_browser_proto::PermissionKind;

    #[test]
    fn redacts_token_in_debug() {
        let auth = ShellControlAuth::new(b"super-secret-token".to_vec()).expect("valid token");
        let rendered = format!("{auth:?}");
        assert!(rendered.contains("<redacted>"));
        assert!(!rendered.contains("super-secret-token"));
    }

    #[test]
    fn enforces_two_tier_authorization() {
        let token = b"minted-shell-token-0123456789".to_vec();
        let auth = ShellControlAuth::new(token.clone()).expect("valid token");

        let open_cmd = ShellControlCommand::OpenExternalUrl {
            url: "https://example.com".to_owned(),
            activation_token: None,
        };
        assert_eq!(
            auth.authorize(None, &open_cmd).expect("unprivileged open"),
            ControlPrivilege::UnprivilegedCli
        );
        assert_eq!(
            auth.authorize(Some(&token), &open_cmd)
                .expect("privileged open"),
            ControlPrivilege::PrivilegedShell
        );

        let privileged_cmds = [
            ShellControlCommand::GrantAgent {
                session_id: "s1".to_owned(),
                capability: "input".to_owned(),
            },
            ShellControlCommand::ApprovePermission {
                request_id: "r1".to_owned(),
                kind: PermissionKind::Notifications,
                allow: true,
            },
            ShellControlCommand::FillCredential {
                entry_id: "c1".to_owned(),
                origin: "https://example.com".to_owned(),
            },
            ShellControlCommand::TakeOver { tab_id: 1 },
            ShellControlCommand::ResumeAgent { tab_id: 1 },
            ShellControlCommand::KillRendererSlot { slot_id: 2 },
            ShellControlCommand::SwitchWorkspace {
                profile_id: "default".to_owned(),
                workspace_id: "main".to_owned(),
                tab_id: Some(1),
            },
        ];

        for cmd in &privileged_cmds {
            assert!(matches!(
                auth.authorize(None, cmd),
                Err(ShellError::PrivilegedActionDenied(_))
            ));
            assert!(matches!(
                auth.authorize(Some(b"wrong-token"), cmd),
                Err(ShellError::Unauthorized(_))
            ));
            assert_eq!(
                auth.authorize(Some(&token), cmd).expect("authorized"),
                ControlPrivilege::PrivilegedShell
            );
        }
    }

    #[test]
    fn encodes_and_decodes_control_frame_roundtrip() {
        let cmd = ShellControlCommand::OpenExternalUrl {
            url: "https://example.org/docs".to_owned(),
            activation_token: Some("act-1".to_owned()),
        };
        let encoded = encode_control_frame(&cmd).expect("encode");
        let decoded = decode_control_frame(&encoded).expect("decode");
        assert_eq!(decoded, cmd);
    }

    #[test]
    fn rejects_oversized_control_frame() {
        let oversized_url = "a".repeat(MAX_CONTROL_FRAME_BYTES + 16);
        let cmd = ShellControlCommand::OpenExternalUrl {
            url: oversized_url,
            activation_token: None,
        };
        assert!(matches!(
            encode_control_frame(&cmd),
            Err(ShellError::ControlFrameTooLarge { .. })
        ));

        let mut raw = Vec::with_capacity(4);
        let too_big = u32::try_from(MAX_CONTROL_FRAME_BYTES + 1).expect("fits u32");
        raw.extend_from_slice(&too_big.to_be_bytes());
        assert!(matches!(
            decode_control_frame(&raw),
            Err(ShellError::ControlFrameTooLarge { .. })
        ));
    }

    #[test]
    fn rejects_empty_token_and_truncated_or_mismatched_frames() {
        assert!(matches!(
            ShellControlAuth::new(Vec::new()),
            Err(ShellError::Unauthorized(_))
        ));

        let auth = ShellControlAuth::new(b"valid-token".to_vec()).expect("valid token");
        let open_cmd = ShellControlCommand::OpenExternalUrl {
            url: "https://example.com".to_owned(),
            activation_token: None,
        };
        assert!(matches!(
            auth.authorize(Some(b""), &open_cmd),
            Err(ShellError::Unauthorized(_))
        ));

        assert!(matches!(
            decode_control_frame(&[0, 1, 2]),
            Err(ShellError::Serialization(_))
        ));

        let mut mismatched = Vec::new();
        mismatched.extend_from_slice(&10u32.to_be_bytes());
        mismatched.extend_from_slice(b"{}");
        assert!(matches!(
            decode_control_frame(&mismatched),
            Err(ShellError::Serialization(_))
        ));
    }
}
