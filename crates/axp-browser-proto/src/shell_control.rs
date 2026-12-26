//! Shared two-tier shell control wire contract and constant-time authenticator.

use std::fmt;

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use subtle::ConstantTimeEq;

use crate::error::ProtoError;
use crate::permissions::{PermissionDecision, PermissionKind};

/// Maximum permitted byte length of a serialized JSON shell control payload (`256 KiB`).
pub const MAX_CONTROL_FRAME_BYTES: usize = 256 * 1024;

/// Length of the big-endian `u32` frame length prefix.
const FRAME_PREFIX_BYTES: usize = 4;

/// Caller privilege tier derived from shell control authentication.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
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
    /// Inform the desktop host whether the shell DevTools panel is currently open.
    SetDevToolsOpen {
        /// `true` when DevTools is open and live snapshots should be queried on frame capture.
        open: bool,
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
        /// Whether to persist the decision for the site/origin.
        #[serde(default)]
        persist: bool,
    },
    /// Set a persisted site permission decision (privileged shell only).
    SetSitePermission {
        /// Optional tab identifier associated with the change.
        tab_id: Option<u64>,
        /// Top-level site key.
        top_site: String,
        /// Requesting origin.
        origin: String,
        /// Permission category.
        kind: PermissionKind,
        /// Decision to store.
        decision: PermissionDecision,
    },
    /// Revoke a stored site permission decision (privileged shell only).
    RevokePermission {
        /// Top-level site key.
        top_site: String,
        /// Requesting origin.
        origin: String,
        /// Permission category.
        kind: PermissionKind,
    },
    /// Clear all stored site permissions (privileged shell only).
    ClearPermissions,
    /// Pause an active download (privileged shell only).
    PauseDownload {
        /// Download identifier.
        id: u64,
    },
    /// Resume a paused download (privileged shell only).
    ResumeDownload {
        /// Download identifier.
        id: u64,
    },
    /// Cancel an active or paused download (privileged shell only).
    CancelDownload {
        /// Download identifier.
        id: u64,
    },
    /// Retry a failed or canceled download (privileged shell only).
    RetryDownload {
        /// Download identifier.
        id: u64,
    },
    /// Clear completed/failed download entries (privileged shell only).
    ClearDownloads,
    /// Open the containing folder for a download entry (privileged shell only).
    OpenDownloadFolder {
        /// Download identifier.
        id: u64,
    },
    /// Delete a stored crash report (privileged shell only).
    DeleteCrashReport {
        /// Crash report identifier.
        report_id: String,
    },
    /// Clear all stored crash reports (privileged shell only).
    ClearCrashReports,
    /// Apply a staged browser update on restart (privileged shell only).
    ApplyUpdateOnRestart,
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
    /// Navigate a tab to a URL (privileged shell only).
    Navigate {
        /// Target tab identifier.
        tab_id: u64,
        /// Target URL string.
        url: String,
    },
    /// Step back in a tab's navigation history (privileged shell only).
    Back {
        /// Target tab identifier.
        tab_id: u64,
    },
    /// Step forward in a tab's navigation history (privileged shell only).
    Forward {
        /// Target tab identifier.
        tab_id: u64,
    },
    /// Reload the active document in a tab (privileged shell only).
    Reload {
        /// Target tab identifier.
        tab_id: u64,
    },
    /// Create a new tab in the active window (privileged shell only).
    CreateTab {
        /// Optional initial URL for the new tab.
        url: Option<String>,
    },
    /// Close a tab by identifier (privileged shell only).
    CloseTab {
        /// Target tab identifier.
        tab_id: u64,
    },
    /// Activate (focus) a tab in the active window (privileged shell only).
    ActivateTab {
        /// Target tab identifier.
        tab_id: u64,
    },
    /// Configure opt-in encrypted sync settings (privileged shell only).
    SyncConfigure {
        /// Whether opt-in encrypted sync is enabled.
        enabled: bool,
        /// Canonical sync backend identifier (`"local_dir"`, `"webdav"`, `"http"`, `"lan_pairing"`).
        backend: String,
        /// Optional backend endpoint (filesystem path, URL, or `host:port`).
        #[serde(default)]
        endpoint: Option<String>,
        /// Optional keyring secret reference holding a bearer token or LAN pairing hex code.
        #[serde(default)]
        token_ref: Option<String>,
        /// Allow plaintext `http://` endpoints only when targeting loopback hosts.
        #[serde(default)]
        allow_loopback_http: bool,
    },
    /// Trigger an immediate sync cycle (privileged shell only).
    SyncTrigger,
    /// Enable or disable an installed extension (privileged shell only).
    ExtensionSetEnabled {
        /// Target extension identifier.
        id: String,
        /// Desired enabled state.
        enabled: bool,
    },
    /// Control the active agent session (privileged shell only).
    AgentControl {
        /// Control action: `"pause"`, `"resume"`, `"takeover"`, or `"disconnect"`.
        action: String,
    },
    /// Update a browser setting key/value pair via the host (privileged shell only).
    SettingsUpdate {
        /// Canonical setting key name.
        key: String,
        /// Canonical string-encoded setting value.
        value: String,
    },
    /// Adjust the page zoom level for a tab in integer milli-scale units (privileged shell only).
    SetZoom {
        /// Target tab identifier.
        tab_id: u64,
        /// Signed zoom delta in milli-scale units (clamped by host to `[250, 5000]`).
        delta_milli: i32,
    },
    /// Reset the page zoom level for a tab back to 100% (`1000` milli-scale) (privileged shell only).
    ResetZoom {
        /// Target tab identifier.
        tab_id: u64,
    },
    /// Toggle split-pane mode for a browser window (privileged shell only).
    ToggleSplitPane {
        /// Target window identifier.
        window_id: u64,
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
            Self::Navigate { .. } => "Navigate",
            Self::Back { .. } => "Back",
            Self::Forward { .. } => "Forward",
            Self::Reload { .. } => "Reload",
            Self::CreateTab { .. } => "CreateTab",
            Self::CloseTab { .. } => "CloseTab",
            Self::ActivateTab { .. } => "ActivateTab",
            Self::SetSitePermission { .. } => "SetSitePermission",
            Self::RevokePermission { .. } => "RevokePermission",
            Self::ClearPermissions => "ClearPermissions",
            Self::PauseDownload { .. } => "PauseDownload",
            Self::ResumeDownload { .. } => "ResumeDownload",
            Self::CancelDownload { .. } => "CancelDownload",
            Self::RetryDownload { .. } => "RetryDownload",
            Self::ClearDownloads => "ClearDownloads",
            Self::OpenDownloadFolder { .. } => "OpenDownloadFolder",
            Self::DeleteCrashReport { .. } => "DeleteCrashReport",
            Self::ClearCrashReports => "ClearCrashReports",
            Self::ApplyUpdateOnRestart => "ApplyUpdateOnRestart",
            Self::SetDevToolsOpen { .. } => "SetDevToolsOpen",
            Self::SyncConfigure { .. } => "SyncConfigure",
            Self::SyncTrigger => "SyncTrigger",
            Self::ExtensionSetEnabled { .. } => "ExtensionSetEnabled",
            Self::AgentControl { .. } => "AgentControl",
            Self::SettingsUpdate { .. } => "SettingsUpdate",
            Self::SetZoom { .. } => "SetZoom",
            Self::ResetZoom { .. } => "ResetZoom",
            Self::ToggleSplitPane { .. } => "ToggleSplitPane",
        }
    }
}

/// Wire request envelope sent over the authenticated shell control socket.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShellControlRequest {
    /// Optional privileged shell token presented by the caller.
    pub token: Option<String>,
    /// Control command to authorize and dispatch.
    pub command: ShellControlCommand,
}

impl fmt::Debug for ShellControlRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let token_repr = self.token.as_ref().map(|_| "<redacted>");
        f.debug_struct("ShellControlRequest")
            .field("token", &token_repr)
            .field("command", &self.command)
            .finish()
    }
}

/// Wire response envelope returned by the authenticated shell control socket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShellControlResponse {
    /// `true` when authorization and dispatch both succeeded.
    pub ok: bool,
    /// Authenticated caller privilege tier when authorization succeeded.
    pub privilege: Option<ControlPrivilege>,
    /// Error description when authorization or dispatch failed.
    pub error: Option<String>,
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
    pub fn new(token: Vec<u8>) -> Result<Self, ProtoError> {
        if token.is_empty() {
            return Err(ProtoError::Unauthorized(
                "control token must not be empty".to_owned(),
            ));
        }
        Ok(Self { token })
    }

    /// Check the presented token in constant time and authorize `cmd`.
    ///
    /// - When `token` is `None`, the caller is treated as [`ControlPrivilege::UnprivilegedCli`].
    /// - When `token` is `Some(bytes)`, it must match the minted token in constant time or
    ///   [`ProtoError::Unauthorized`] is returned.
    /// - Any command requiring [`ControlPrivilege::PrivilegedShell`] is rejected with
    ///   [`ProtoError::PrivilegedActionDenied`] for unprivileged callers.
    pub fn authorize(
        &self,
        token: Option<&[u8]>,
        cmd: &ShellControlCommand,
    ) -> Result<ControlPrivilege, ProtoError> {
        let privilege = match token {
            None => ControlPrivilege::UnprivilegedCli,
            Some(candidate) => {
                if bool::from(candidate.ct_eq(&self.token)) {
                    ControlPrivilege::PrivilegedShell
                } else {
                    return Err(ProtoError::Unauthorized(
                        "invalid shell control token".to_owned(),
                    ));
                }
            }
        };

        if cmd.requires_privileged_shell() && privilege != ControlPrivilege::PrivilegedShell {
            return Err(ProtoError::PrivilegedActionDenied(
                cmd.kind_name().to_owned(),
            ));
        }

        Ok(privilege)
    }
}

fn encode_json_frame<T: Serialize>(value: &T) -> Result<Vec<u8>, ProtoError> {
    let payload =
        serde_json::to_vec(value).map_err(|err| ProtoError::Serialization(err.to_string()))?;
    if payload.len() > MAX_CONTROL_FRAME_BYTES {
        return Err(ProtoError::ControlFrameTooLarge {
            len: payload.len(),
            max: MAX_CONTROL_FRAME_BYTES,
        });
    }
    let len = u32::try_from(payload.len()).map_err(|_| ProtoError::ControlFrameTooLarge {
        len: payload.len(),
        max: MAX_CONTROL_FRAME_BYTES,
    })?;
    let mut frame = Vec::with_capacity(FRAME_PREFIX_BYTES + payload.len());
    frame.extend_from_slice(&len.to_be_bytes());
    frame.extend_from_slice(&payload);
    Ok(frame)
}

fn decode_json_frame<T: DeserializeOwned>(frame: &[u8]) -> Result<T, ProtoError> {
    if frame.len() < FRAME_PREFIX_BYTES {
        return Err(ProtoError::Serialization(
            "control frame shorter than 4-byte length prefix".to_owned(),
        ));
    }
    let mut len_bytes = [0u8; FRAME_PREFIX_BYTES];
    len_bytes.copy_from_slice(&frame[..FRAME_PREFIX_BYTES]);
    let payload_len = usize::try_from(u32::from_be_bytes(len_bytes))
        .map_err(|_| ProtoError::Serialization("frame length overflow".to_owned()))?;
    if payload_len > MAX_CONTROL_FRAME_BYTES {
        return Err(ProtoError::ControlFrameTooLarge {
            len: payload_len,
            max: MAX_CONTROL_FRAME_BYTES,
        });
    }
    let payload = &frame[FRAME_PREFIX_BYTES..];
    if payload.len() != payload_len {
        return Err(ProtoError::Serialization(format!(
            "control frame length mismatch: header={payload_len}, actual={}",
            payload.len()
        )));
    }
    serde_json::from_slice(payload).map_err(|err| ProtoError::Serialization(err.to_string()))
}

/// Encode a [`ShellControlCommand`] as a 4-byte big-endian length prefix followed by JSON bytes.
pub fn encode_control_frame(cmd: &ShellControlCommand) -> Result<Vec<u8>, ProtoError> {
    encode_json_frame(cmd)
}

/// Decode a length-prefixed JSON [`ShellControlCommand`] frame, enforcing [`MAX_CONTROL_FRAME_BYTES`].
pub fn decode_control_frame(frame: &[u8]) -> Result<ShellControlCommand, ProtoError> {
    decode_json_frame(frame)
}

/// Encode a [`ShellControlRequest`] as a length-prefixed JSON frame.
pub fn encode_control_request(req: &ShellControlRequest) -> Result<Vec<u8>, ProtoError> {
    encode_json_frame(req)
}

/// Decode a length-prefixed JSON [`ShellControlRequest`] frame, enforcing [`MAX_CONTROL_FRAME_BYTES`].
pub fn decode_control_request(frame: &[u8]) -> Result<ShellControlRequest, ProtoError> {
    decode_json_frame(frame)
}

/// Encode a [`ShellControlResponse`] as a length-prefixed JSON frame.
pub fn encode_control_response(resp: &ShellControlResponse) -> Result<Vec<u8>, ProtoError> {
    encode_json_frame(resp)
}

/// Decode a length-prefixed JSON [`ShellControlResponse`] frame, enforcing [`MAX_CONTROL_FRAME_BYTES`].
pub fn decode_control_response(frame: &[u8]) -> Result<ShellControlResponse, ProtoError> {
    decode_json_frame(frame)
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

        let req = ShellControlRequest {
            token: Some("super-secret-token".to_owned()),
            command: ShellControlCommand::TakeOver { tab_id: 1 },
        };
        let req_dbg = format!("{req:?}");
        assert!(req_dbg.contains("<redacted>"));
        assert!(!req_dbg.contains("super-secret-token"));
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

        let take_over = ShellControlCommand::TakeOver { tab_id: 7 };
        assert!(matches!(
            auth.authorize(None, &take_over),
            Err(ProtoError::PrivilegedActionDenied(_))
        ));
        assert!(matches!(
            auth.authorize(Some(b"wrong-token"), &take_over),
            Err(ProtoError::Unauthorized(_))
        ));
        assert_eq!(
            auth.authorize(Some(&token), &take_over)
                .expect("authorized"),
            ControlPrivilege::PrivilegedShell
        );
    }

    #[test]
    fn encodes_and_decodes_request_and_response_roundtrip() {
        let req = ShellControlRequest {
            token: Some("tok".to_owned()),
            command: ShellControlCommand::OpenExternalUrl {
                url: "https://example.org/docs".to_owned(),
                activation_token: Some("act-1".to_owned()),
            },
        };
        let enc_req = encode_control_request(&req).expect("encode req");
        assert_eq!(decode_control_request(&enc_req).expect("decode req"), req);

        let resp = ShellControlResponse {
            ok: true,
            privilege: Some(ControlPrivilege::PrivilegedShell),
            error: None,
        };
        let enc_resp = encode_control_response(&resp).expect("encode resp");
        assert_eq!(
            decode_control_response(&enc_resp).expect("decode resp"),
            resp
        );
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
            Err(ProtoError::ControlFrameTooLarge { .. })
        ));
    }

    #[test]
    fn new_m1_variants_require_privileged_shell_and_have_kind_names() {
        let cmds = [
            ShellControlCommand::SetSitePermission {
                tab_id: Some(1),
                top_site: "https://example.com".to_owned(),
                origin: "https://example.com".to_owned(),
                kind: PermissionKind::Geolocation,
                decision: PermissionDecision::Allow,
            },
            ShellControlCommand::RevokePermission {
                top_site: "https://example.com".to_owned(),
                origin: "https://example.com".to_owned(),
                kind: PermissionKind::Geolocation,
            },
            ShellControlCommand::ClearPermissions,
            ShellControlCommand::PauseDownload { id: 1 },
            ShellControlCommand::ResumeDownload { id: 1 },
            ShellControlCommand::CancelDownload { id: 1 },
            ShellControlCommand::RetryDownload { id: 1 },
            ShellControlCommand::ClearDownloads,
            ShellControlCommand::OpenDownloadFolder { id: 1 },
            ShellControlCommand::DeleteCrashReport {
                report_id: "crash-1".to_owned(),
            },
            ShellControlCommand::ClearCrashReports,
            ShellControlCommand::ApplyUpdateOnRestart,
            ShellControlCommand::SyncConfigure {
                enabled: true,
                backend: "local_dir".to_owned(),
                endpoint: Some("/tmp/sync".to_owned()),
                token_ref: None,
                allow_loopback_http: false,
            },
            ShellControlCommand::SyncTrigger,
            ShellControlCommand::ExtensionSetEnabled {
                id: "ext-1".to_owned(),
                enabled: false,
            },
            ShellControlCommand::AgentControl {
                action: "pause".to_owned(),
            },
            ShellControlCommand::SettingsUpdate {
                key: "theme".to_owned(),
                value: "Dark".to_owned(),
            },
            ShellControlCommand::SetZoom {
                tab_id: 4,
                delta_milli: 100,
            },
            ShellControlCommand::ResetZoom { tab_id: 4 },
            ShellControlCommand::ToggleSplitPane { window_id: 2 },
        ];
        for cmd in &cmds {
            assert!(cmd.requires_privileged_shell());
            assert!(!cmd.kind_name().is_empty());
            let frame = encode_control_frame(cmd).expect("encode");
            assert_eq!(decode_control_frame(&frame).expect("decode"), *cmd);
        }

        let legacy_approve =
            r#"{"ApprovePermission":{"request_id":"r1","kind":"camera","allow":true}}"#;
        let parsed: ShellControlCommand = serde_json::from_str(legacy_approve).expect("parse");
        assert!(matches!(
            parsed,
            ShellControlCommand::ApprovePermission { persist: false, .. }
        ));

        let legacy_sync = r#"{"SyncConfigure":{"enabled":true,"backend":"webdav"}}"#;
        let parsed_sync: ShellControlCommand = serde_json::from_str(legacy_sync).expect("parse");
        assert!(matches!(
            parsed_sync,
            ShellControlCommand::SyncConfigure {
                enabled: true,
                endpoint: None,
                token_ref: None,
                allow_loopback_http: false,
                ..
            }
        ));
    }
}
