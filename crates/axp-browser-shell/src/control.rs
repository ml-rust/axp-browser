//! Authenticated two-tier shell control protocol.

use std::fmt;

use axp_browser_proto::PermissionKind;
use serde::{Deserialize, Serialize};
use subtle::ConstantTimeEq;

use crate::error::ShellError;

/// Maximum permitted byte length of a serialized JSON shell control payload (`256 KiB`).
pub const MAX_CONTROL_FRAME_BYTES: usize = 256 * 1024;

/// Length of the big-endian `u32` frame length prefix.
const FRAME_PREFIX_BYTES: usize = 4;

/// Caller privilege tier derived from shell control authentication.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlPrivilege {
    /// External CLI caller without the shell's privileged token.
    UnprivilegedCli,
    /// Authenticated desktop shell process presenting the minted token.
    PrivilegedShell,
}

/// Command sent over the local desktop shell control channel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ShellControlCommand {
    /// Open an external URL (permitted for unprivileged CLI callers).
    OpenExternalUrl {
        /// Target URL to open.
        url: String,
        /// Optional platform activation token for window raising.
        activation_token: Option<String>,
    },
    /// Grant an agent capability for a session (privileged shell only).
    GrantAgent {
        /// Target session identifier.
        session_id: String,
        /// Capability scope name.
        capability: String,
    },
    /// Approve a pending permission prompt (privileged shell only).
    ApprovePermission {
        /// Identifier of the permission request.
        request_id: String,
        /// Site permission category being approved or denied.
        kind: PermissionKind,
        /// Whether the permission is granted.
        allow: bool,
    },
    /// Fill a stored credential into the active origin (privileged shell only).
    FillCredential {
        /// Credential vault entry identifier.
        entry_id: String,
        /// Expected origin string.
        origin: String,
    },
    /// Revoke agent control and hand input directly to the human user (privileged shell only).
    TakeOver {
        /// Target tab identifier.
        tab_id: u64,
    },
    /// Resume agent control after a human takeover (privileged shell only).
    ResumeAgent {
        /// Target tab identifier.
        tab_id: u64,
    },
    /// Terminate a renderer process slot (privileged shell only).
    KillRendererSlot {
        /// Renderer slot identifier.
        slot_id: u64,
    },
    /// Switch active profile/workspace/tab (privileged shell only).
    SwitchWorkspace {
        /// Target profile identifier.
        profile_id: String,
        /// Target workspace identifier.
        workspace_id: String,
        /// Optional tab identifier to focus.
        tab_id: Option<u64>,
    },
}

impl ShellControlCommand {
    /// Return `true` when this command requires [`ControlPrivilege::PrivilegedShell`].
    #[must_use]
    pub const fn requires_privileged_shell(&self) -> bool {
        !matches!(self, Self::OpenExternalUrl { .. })
    }

    /// Return a static label describing the command variant.
    #[must_use]
    pub const fn kind_name(&self) -> &'static str {
        match self {
            Self::OpenExternalUrl { .. } => "OpenExternalUrl",
            Self::GrantAgent { .. } => "GrantAgent",
            Self::ApprovePermission { .. } => "ApprovePermission",
            Self::FillCredential { .. } => "FillCredential",
            Self::TakeOver { .. } => "TakeOver",
            Self::ResumeAgent { .. } => "ResumeAgent",
            Self::KillRendererSlot { .. } => "KillRendererSlot",
            Self::SwitchWorkspace { .. } => "SwitchWorkspace",
        }
    }
}

/// Authenticator holding the shell's minted CSPRNG token with redacted [`fmt::Debug`].
pub struct ShellControlAuth {
    token: Vec<u8>,
}

impl fmt::Debug for ShellControlAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ShellControlAuth")
            .field("token", &"<redacted>")
            .finish()
    }
}

impl ShellControlAuth {
    /// Construct a [`ShellControlAuth`] from a minted non-empty CSPRNG token.
    pub fn new(token: Vec<u8>) -> Result<Self, ShellError> {
        if token.is_empty() {
            return Err(ShellError::Unauthorized(
                "control token must not be empty".to_owned(),
            ));
        }
        Ok(Self { token })
    }

    /// Check the presented token in constant time and authorize `cmd`.
    ///
    /// - When `token` is `None`, the caller is treated as [`ControlPrivilege::UnprivilegedCli`].
    /// - When `token` is `Some(bytes)`, it must match the minted token in constant time or
    ///   [`ShellError::Unauthorized`] is returned.
    /// - Any command requiring [`ControlPrivilege::PrivilegedShell`] is rejected with
    ///   [`ShellError::PrivilegedActionDenied`] for unprivileged callers.
    pub fn authorize(
        &self,
        token: Option<&[u8]>,
        cmd: &ShellControlCommand,
    ) -> Result<ControlPrivilege, ShellError> {
        let privilege = match token {
            None => ControlPrivilege::UnprivilegedCli,
            Some(candidate) => {
                if bool::from(candidate.ct_eq(&self.token)) {
                    ControlPrivilege::PrivilegedShell
                } else {
                    return Err(ShellError::Unauthorized(
                        "invalid shell control token".to_owned(),
                    ));
                }
            }
        };

        if cmd.requires_privileged_shell() && privilege != ControlPrivilege::PrivilegedShell {
            return Err(ShellError::PrivilegedActionDenied(
                cmd.kind_name().to_owned(),
            ));
        }

        Ok(privilege)
    }
}

/// Encode a [`ShellControlCommand`] as a 4-byte big-endian length prefix followed by JSON bytes.
pub fn encode_control_frame(cmd: &ShellControlCommand) -> Result<Vec<u8>, ShellError> {
    let payload =
        serde_json::to_vec(cmd).map_err(|err| ShellError::Serialization(err.to_string()))?;
    if payload.len() > MAX_CONTROL_FRAME_BYTES {
        return Err(ShellError::ControlFrameTooLarge {
            len: payload.len(),
            max: MAX_CONTROL_FRAME_BYTES,
        });
    }
    let len = u32::try_from(payload.len()).map_err(|_| ShellError::ControlFrameTooLarge {
        len: payload.len(),
        max: MAX_CONTROL_FRAME_BYTES,
    })?;
    let mut frame = Vec::with_capacity(FRAME_PREFIX_BYTES + payload.len());
    frame.extend_from_slice(&len.to_be_bytes());
    frame.extend_from_slice(&payload);
    Ok(frame)
}

/// Decode a length-prefixed JSON control frame, enforcing [`MAX_CONTROL_FRAME_BYTES`].
pub fn decode_control_frame(frame: &[u8]) -> Result<ShellControlCommand, ShellError> {
    if frame.len() < FRAME_PREFIX_BYTES {
        return Err(ShellError::Serialization(
            "control frame shorter than 4-byte length prefix".to_owned(),
        ));
    }
    let mut len_bytes = [0u8; FRAME_PREFIX_BYTES];
    len_bytes.copy_from_slice(&frame[..FRAME_PREFIX_BYTES]);
    let payload_len = usize::try_from(u32::from_be_bytes(len_bytes))
        .map_err(|_| ShellError::Serialization("frame length overflow".to_owned()))?;
    if payload_len > MAX_CONTROL_FRAME_BYTES {
        return Err(ShellError::ControlFrameTooLarge {
            len: payload_len,
            max: MAX_CONTROL_FRAME_BYTES,
        });
    }
    let payload = &frame[FRAME_PREFIX_BYTES..];
    if payload.len() != payload_len {
        return Err(ShellError::Serialization(format!(
            "control frame length mismatch: header={payload_len}, actual={}",
            payload.len()
        )));
    }
    serde_json::from_slice(payload).map_err(|err| ShellError::Serialization(err.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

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
