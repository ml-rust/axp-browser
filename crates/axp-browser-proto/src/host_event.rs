//! Host-to-viewer asynchronous event contracts transmitted over the sideband.

use serde::{Deserialize, Serialize};

use crate::permissions::PermissionKind;

/// Maximum serialized JSON byte length permitted for a single [`HostEvent`].
pub const MAX_HOST_EVENT_BYTES: usize = 64 * 1024;

/// Framing headroom reserved inside [`MAX_HOST_EVENT_BYTES`] when deciding whether
/// to inline a [`HostEvent::StateSnapshot`].
const STATE_SNAPSHOT_HEADROOM_BYTES: usize = 2 * 1024;

/// Authoritative OS cursor shape requested by a renderer or host surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CursorKind {
    /// Standard platform arrow cursor.
    #[default]
    Default,
    /// Pointing hand cursor for links and interactive controls.
    Pointer,
    /// Text selection I-beam cursor.
    Text,
    /// Precision crosshair cursor.
    Crosshair,
    /// Omnidirectional move cursor.
    Move,
    /// Open hand cursor indicating draggable content.
    Grab,
    /// Closed hand cursor during an active drag.
    Grabbing,
    /// Prohibited action cursor.
    NotAllowed,
    /// Busy wait cursor.
    Wait,
    /// Background activity progress cursor.
    Progress,
    /// Contextual help cursor.
    Help,
    /// Column divider resize cursor.
    ColResize,
    /// Row divider resize cursor.
    RowResize,
    /// Horizontal east-west resize cursor.
    EwResize,
    /// Vertical north-south resize cursor.
    NsResize,
    /// Diagonal northeast-southwest resize cursor.
    NeswResize,
    /// Diagonal northwest-southeast resize cursor.
    NwseResize,
    /// Magnifying glass zoom-in cursor.
    ZoomIn,
    /// Magnifying glass zoom-out cursor.
    ZoomOut,
    /// Copy drag-and-drop cursor.
    Copy,
    /// Alias or shortcut drag-and-drop cursor.
    Alias,
    /// Context menu available cursor.
    ContextMenu,
    /// Hidden cursor.
    None,
}

/// Lifecycle state of a browser-managed download.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum DownloadState {
    /// Queued and waiting to start.
    Queued,
    /// Actively receiving bytes from the server.
    InProgress,
    /// Temporarily paused by the user or host.
    Paused,
    /// Finished and flushed to disk.
    Completed,
    /// Failed with a human-readable reason.
    Failed {
        /// Diagnostic failure description.
        reason: String,
    },
    /// Canceled before completion.
    Canceled,
}

/// Progress snapshot for a single download item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadProgressEvent {
    /// Stable download identifier assigned by the host.
    pub id: u64,
    /// Display filename suggested or resolved for the download.
    pub filename: String,
    /// Destination filesystem path.
    pub dest_path: String,
    /// Source URL of the download.
    pub url: String,
    /// Total bytes written so far.
    pub bytes_received: u64,
    /// Expected total byte length, when known from headers.
    pub total_bytes: Option<u64>,
    /// Current transfer rate in bytes per second.
    pub speed_bps: u64,
    /// Current lifecycle state of the download.
    pub state: DownloadState,
}

/// Asynchronous event pushed from the browser host to an attached viewer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HostEvent {
    /// A renderer process crashed for the given tab.
    RendererCrashed {
        /// Identifier of the affected tab.
        tab_id: u64,
        /// Crash report identifier recorded by the host.
        report_id: String,
        /// Cumulative crash count for this tab or session.
        crash_count: u64,
        /// Whether the host can automatically restart the renderer.
        can_auto_restart: bool,
    },
    /// A download item was created or updated.
    DownloadUpdated(DownloadProgressEvent),
    /// A page requested a runtime permission from the user.
    PermissionRequested {
        /// Opaque identifier correlating this prompt with a decision or cancel.
        request_id: String,
        /// Identifier of the requesting tab.
        tab_id: u64,
        /// Requesting frame origin.
        origin: String,
        /// Top-level site owning the tab.
        top_site: String,
        /// Requested permission kind.
        kind: PermissionKind,
    },
    /// A previously requested permission prompt was canceled or superseded.
    PermissionCanceled {
        /// Identifier of the canceled permission request.
        request_id: String,
        /// Identifier of the tab associated with the request.
        tab_id: u64,
    },
    /// Autoplay media was blocked on a tab pending user interaction.
    AutoplayBlocked {
        /// Identifier of the affected tab.
        tab_id: u64,
        /// Top-level site owning the tab.
        top_site: String,
        /// Origin of the blocked media element.
        origin: String,
    },
    /// A browser update has been staged and is ready to apply.
    UpdateReady {
        /// Version string of the staged update.
        version: String,
        /// Release channel of the staged update.
        channel: String,
    },
    /// Host state under `uri` advanced to `revision`.
    StateChanged {
        /// Canonical state URI whose contents changed (e.g. `state://browser/tabs`).
        uri: String,
        /// Monotonic host revision associated with the change.
        revision: u64,
    },
    /// Compact JSON snapshot of host state under `uri` at `revision`.
    StateSnapshot {
        /// Canonical state URI whose snapshot is carried (e.g. `state://browser/tabs`).
        uri: String,
        /// Monotonic host revision associated with the snapshot.
        revision: u64,
        /// Compact JSON-encoded snapshot payload.
        payload_json: String,
    },
    /// Authoritative pointer cursor shape updated for a tab's content pane.
    CursorChanged {
        /// Identifier of the tab whose active cursor changed.
        tab_id: u64,
        /// Requested cursor shape.
        cursor: CursorKind,
    },
}

/// Construct a [`HostEvent::StateSnapshot`] if its serialized JSON representation fits within
/// [`MAX_HOST_EVENT_BYTES`] minus 2 KiB framing headroom, otherwise fall back to
/// [`HostEvent::StateChanged`].
#[must_use]
pub fn state_snapshot_bounded(uri: String, revision: u64, payload_json: String) -> HostEvent {
    let limit = MAX_HOST_EVENT_BYTES.saturating_sub(STATE_SNAPSHOT_HEADROOM_BYTES);
    let candidate = HostEvent::StateSnapshot {
        uri,
        revision,
        payload_json,
    };
    let fits = serde_json::to_vec(&candidate)
        .map(|bytes| bytes.len() <= limit)
        .unwrap_or(false);
    if fits {
        candidate
    } else if let HostEvent::StateSnapshot { uri, revision, .. } = candidate {
        HostEvent::StateChanged { uri, revision }
    } else {
        candidate
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_event_variants_round_trip_serde() {
        let events = vec![
            HostEvent::RendererCrashed {
                tab_id: 42,
                report_id: "rpt-1".to_owned(),
                crash_count: 2,
                can_auto_restart: true,
            },
            HostEvent::DownloadUpdated(DownloadProgressEvent {
                id: 7,
                filename: "archive.tar.gz".to_owned(),
                dest_path: "/tmp/archive.tar.gz".to_owned(),
                url: "https://example.com/archive.tar.gz".to_owned(),
                bytes_received: 512,
                total_bytes: Some(1024),
                speed_bps: 256,
                state: DownloadState::InProgress,
            }),
            HostEvent::DownloadUpdated(DownloadProgressEvent {
                id: 8,
                filename: "broken.bin".to_owned(),
                dest_path: "/tmp/broken.bin".to_owned(),
                url: "https://example.com/broken.bin".to_owned(),
                bytes_received: 0,
                total_bytes: None,
                speed_bps: 0,
                state: DownloadState::Failed {
                    reason: "disk full".to_owned(),
                },
            }),
            HostEvent::PermissionRequested {
                request_id: "perm-9".to_owned(),
                tab_id: 3,
                origin: "https://meet.example.com".to_owned(),
                top_site: "https://example.com".to_owned(),
                kind: PermissionKind::Camera,
            },
            HostEvent::PermissionCanceled {
                request_id: "perm-9".to_owned(),
                tab_id: 3,
            },
            HostEvent::AutoplayBlocked {
                tab_id: 5,
                top_site: "https://example.com".to_owned(),
                origin: "https://cdn.example.com".to_owned(),
            },
            HostEvent::UpdateReady {
                version: "1.2.3".to_owned(),
                channel: "stable".to_owned(),
            },
            HostEvent::StateChanged {
                uri: "state://browser/tabs".to_owned(),
                revision: 42,
            },
            HostEvent::StateSnapshot {
                uri: "state://browser/tabs".to_owned(),
                revision: 43,
                payload_json: r#"{"tabs":[]}"#.to_owned(),
            },
            HostEvent::CursorChanged {
                tab_id: 9,
                cursor: CursorKind::Pointer,
            },
        ];

        for event in events {
            let encoded = serde_json::to_vec(&event).expect("encode HostEvent");
            let decoded: HostEvent = serde_json::from_slice(&encoded).expect("decode HostEvent");
            assert_eq!(decoded, event);
        }
    }

    #[test]
    fn state_snapshot_bounded_enforces_size_cap() {
        let small = state_snapshot_bounded(
            "state://browser/tabs".to_owned(),
            1,
            r#"{"tabs":[1,2,3]}"#.to_owned(),
        );
        assert!(matches!(
            small,
            HostEvent::StateSnapshot { revision: 1, .. }
        ));

        let oversized_payload = "x".repeat(MAX_HOST_EVENT_BYTES);
        let fallback =
            state_snapshot_bounded("state://browser/history".to_owned(), 9, oversized_payload);
        assert_eq!(
            fallback,
            HostEvent::StateChanged {
                uri: "state://browser/history".to_owned(),
                revision: 9,
            }
        );
    }
}
