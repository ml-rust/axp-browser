//! Renderer-to-host IPC wire patch and response types.

use super::host::{WireDialogEvent, WireSubresourceHint};
use super::realtime_idb::{WireIdbOp, WireRealtimeCommand};
use crate::codec::{
    decode_checked_patch, decode_checked_response, encode_checked_patch, encode_checked_response,
};
use crate::error::IpcError;
use crate::input_wire::WireInputOutcome;
use crate::messages_oopif::{WireCrossProcessMessage, WireOopifRect};

/// Single semantic node entry transported inside a `WireProjectionPatch`.
// SAFETY: `rkyv` derives emit internal unsafe code for archived byte layout;
// all untrusted buffers are checked with `bytecheck` via `rkyv::access`.
#[allow(unsafe_code)]
#[derive(Debug, Clone, PartialEq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct WireNodeEntry {
    /// Dense slot index within the frame's node table.
    pub slot_index: u32,
    /// Monotonic slot generation preventing stale slot reuse.
    pub slot_generation: u32,
    /// Parent slot index, or `NO_PARENT_SLOT` (`u32::MAX`) for roots.
    pub parent_slot: u32,
    /// Semantic role name.
    pub role: String,
    /// Accessible label or name.
    pub label: String,
    /// Optional current text or control value.
    pub value: Option<String>,
    /// Bounding rectangle `[x, y, width, height]` in frame coordinates.
    pub bounds: [f32; 4],
    /// Whether the node is interactable (`Some(false)` when disabled or `aria-disabled`).
    pub enabled: Option<bool>,
    /// Whether the node currently holds focus, when known.
    pub focused: Option<bool>,
    /// Whether the node is selected or checked (`selected`/`checked`/`aria-selected`).
    pub selected: Option<bool>,
    /// Whether the node is expanded (`aria-expanded`), when declared.
    pub expanded: Option<bool>,
}

/// Lightweight geometry and scroll offset delta for an existing node slot.
// SAFETY: `rkyv` derives emit internal unsafe code for archived byte layout;
// all untrusted buffers are checked with `bytecheck` via `rkyv::access`.
#[allow(unsafe_code)]
#[derive(Debug, Clone, PartialEq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct WireGeometryScrollDelta {
    /// Target node slot index.
    pub slot_index: u32,
    /// Target node slot generation.
    pub slot_generation: u32,
    /// Updated horizontal scroll offset.
    pub scroll_x: f32,
    /// Updated vertical scroll offset.
    pub scroll_y: f32,
    /// Updated bounding rectangle `[x, y, width, height]`.
    pub bounds: [f32; 4],
}

/// Incremental semantic projection patch or full snapshot from a renderer.
// SAFETY: `rkyv` derives emit internal unsafe code for archived byte layout;
// all untrusted buffers are checked with `bytecheck` via `rkyv::access`.
#[allow(unsafe_code)]
#[derive(Debug, Clone, PartialEq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct WireProjectionPatch {
    /// Frame identifier owning this projection patch.
    pub frame_id: u64,
    /// Origin identifier owning the active document.
    pub origin_id: u64,
    /// Document epoch that must match the host `FrameTree`.
    pub document_epoch: u64,
    /// Monotonic projection patch cursor.
    pub cursor: u64,
    /// Renderer mutation sequence reflected by this patch.
    pub mutation_seq: u64,
    /// `true` when this patch replaces all prior host validity state for the frame.
    pub is_snapshot: bool,
    /// Inserted or updated node entries.
    pub nodes: Vec<WireNodeEntry>,
    /// Slot indices removed in this patch.
    pub removed_slots: Vec<u32>,
    /// Geometry and scroll offset deltas applied without rebuilding node text.
    pub geometry_scroll_deltas: Vec<WireGeometryScrollDelta>,
}

/// Observation result returned for a `HostToRenderer::Observe` command.
// SAFETY: `rkyv` derives emit internal unsafe code for archived byte layout;
// all untrusted buffers are checked with `bytecheck` via `rkyv::access`.
#[allow(unsafe_code)]
#[derive(Debug, Clone, PartialEq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub enum WireObservation {
    /// No new semantic changes occurred since the caller's cursor.
    Unchanged {
        /// Target frame identifier.
        frame_id: u64,
        /// Current unchanged projection cursor.
        cursor: u64,
        /// Current renderer mutation sequence.
        mutation_seq: u64,
    },
    /// Caller's cursor is stale or document epoch changed; request a full snapshot.
    ResetRequired {
        /// Target frame identifier.
        frame_id: u64,
        /// Current document epoch in the renderer.
        document_epoch: u64,
    },
    /// New projection patch or full snapshot.
    Patch(WireProjectionPatch),
}

/// Axis-aligned pixel rectangle transported across IPC.
// SAFETY: `rkyv` derives emit internal unsafe code for archived byte layout;
// all untrusted buffers are checked with `bytecheck` via `rkyv::access`.
#[allow(unsafe_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct WireRect {
    /// Left pixel coordinate.
    pub x: u32,
    /// Top pixel coordinate.
    pub y: u32,
    /// Rectangle width in pixels.
    pub width: u32,
    /// Rectangle height in pixels.
    pub height: u32,
}

/// Stable wire reference to a semantic node slot and generation.
// SAFETY: `rkyv` derives emit internal unsafe code for archived byte layout;
// all untrusted buffers are checked with `bytecheck` via `rkyv::access`.
#[allow(unsafe_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct WireNodeRef {
    /// Frame identifier owning the node.
    pub frame_id: u64,
    /// Origin identifier owning the document.
    pub origin_id: u64,
    /// Document epoch owning the node.
    pub document_epoch: u64,
    /// Dense slot index inside the frame.
    pub slot_index: u32,
    /// Monotonic slot generation.
    pub slot_generation: u32,
}

/// Correlated renderer-to-host IPC reply envelope.
// SAFETY: `rkyv` derives emit internal unsafe code for archived byte layout;
// all untrusted buffers are checked with `bytecheck` via `rkyv::access`.
#[allow(unsafe_code)]
#[derive(Debug, Clone, PartialEq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct WireResponse {
    /// Correlation identifier copied from the triggering `WireRequest`.
    pub request_id: u64,
    /// Reply payload from the renderer.
    pub reply: RendererToHost,
}

/// Reply payload sent from a renderer process to `axp-browser-host`.
// SAFETY: `rkyv` derives emit internal unsafe code for archived byte layout;
// all untrusted buffers are checked with `bytecheck` via `rkyv::access`.
#[allow(unsafe_code)]
#[derive(Debug, Clone, PartialEq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub enum RendererToHost {
    /// Result of `OpenUrl` or `Navigate`.
    Navigated {
        /// Tab identifier.
        tab_id: u64,
        /// Active frame identifier.
        frame_id: u64,
        /// Active origin identifier.
        origin_id: u64,
        /// Active document epoch.
        document_epoch: u64,
        /// Committed URL string.
        url: String,
        /// Bounded list of subresource hints discovered in the document.
        subresources: Vec<WireSubresourceHint>,
        /// Bounded list of `localStorage` mutations (`Some(value)` set, `None` remove)
        /// recorded during navigation, capped at `MAX_LOCAL_STORAGE_WRITES`.
        local_storage_writes: Vec<(String, Option<String>)>,
        /// Outbound cross-process messages emitted during navigation.
        outbound_cross_process_messages: Vec<WireCrossProcessMessage>,
        /// Bounded list of IndexedDB mutations recorded during navigation.
        idb_ops: Vec<WireIdbOp>,
    },
    /// Current renderer watermark snapshot.
    Watermark {
        /// Frame identifier.
        frame_id: u64,
        /// Current document epoch.
        document_epoch: u64,
        /// Current mutation sequence.
        mutation_seq: u64,
        /// Current projection cursor.
        cursor: u64,
    },
    /// Result of `WaitSettled`.
    Settled {
        /// Frame identifier.
        frame_id: u64,
        /// Current document epoch.
        document_epoch: u64,
        /// Current mutation sequence.
        mutation_seq: u64,
        /// Current projection cursor.
        cursor: u64,
        /// `true` when the frame has no pending fetches or in-flight work.
        settled: bool,
    },
    /// Result of `Observe`.
    Observation(WireObservation),
    /// Result of `Find`.
    FindResult {
        /// Frame identifier searched.
        frame_id: u64,
        /// Matching semantic node references.
        matches: Vec<WireNodeRef>,
    },
    /// Result of `Act`.
    ActionOutcome {
        /// `true` when the action was applied in the renderer.
        applied: bool,
        /// Renderer mutation sequence after the action attempt.
        mutation_seq: u64,
        /// Optional diagnostic detail when rejected or noteworthy.
        detail: Option<String>,
        /// Recorded untrusted-web JS dialogs triggered during the action turn.
        dialogs: Vec<WireDialogEvent>,
    },
    /// Result of `InputEvent`.
    InputOutcome(WireInputOutcome),
    /// Renderer request asking the host network layer to execute a JSON `POST`.
    HttpPostRequest {
        /// Target URL string.
        url: String,
        /// Serialized JSON request payload.
        payload_json: String,
        /// Renderer mutation sequence after preparing the action.
        mutation_seq: u64,
    },
    /// Acknowledgement of `PushControlGeneration`.
    ControlGenAck {
        /// Live control generation enforced by the renderer.
        control_generation: u64,
    },
    /// Result of `Capture`.
    CaptureFrame {
        /// Captured frame width in pixels.
        width: u32,
        /// Captured frame height in pixels.
        height: u32,
        /// Raw RGBA8 pixel buffer.
        rgba: Vec<u8>,
        /// Layout-resolved sensitive pixel regions requiring redaction for agents.
        sensitive_rects: Vec<WireRect>,
        /// Layout-resolved rectangles of remote OOPIF child iframes to composite.
        oopif_rects: Vec<WireOopifRect>,
    },
    /// Result of `QueryOopifRects`.
    OopifRects {
        /// Parent frame identifier queried.
        frame_id: u64,
        /// Layout-resolved rectangles of remote OOPIF child iframes.
        rects: Vec<WireOopifRect>,
    },
    /// Result of `QueryDevTools` serialized as JSON.
    DevToolsSnapshot {
        /// Frame identifier queried.
        frame_id: u64,
        /// Serialized `DevToolsSnapshot` JSON payload.
        json: String,
    },
    /// Acknowledgement of `SetCosmeticRules`.
    CosmeticRulesAck {
        /// Target frame identifier.
        frame_id: u64,
        /// Number of active cosmetic selectors applied.
        rule_count: u32,
    },
    /// Acknowledgement of `Close`.
    Closed {
        /// Closed tab identifier.
        tab_id: u64,
    },
    /// Renderer request asking the host network layer to stream a subresource.
    SubresourceFetchRequest {
        /// Renderer-assigned stream identifier.
        stream_id: u64,
        /// Frame identifier initiating the fetch.
        frame_id: u64,
        /// Control generation token fencing stale renderer requests.
        control_generation: u64,
        /// Target subresource URL.
        url: String,
        /// HTTP method name.
        method: String,
        /// Request headers supplied by the renderer.
        headers: Vec<(String, String)>,
        /// Maximum response body bytes accepted for this stream.
        max_body_bytes: u32,
    },
    /// Cancel an in-flight host-brokered subresource stream.
    SubresourceCancel {
        /// Stream identifier to abort.
        stream_id: u64,
    },
    /// Acknowledge host-delivered subresource headers or a body chunk.
    SubresourceAck {
        /// Stream identifier being acknowledged.
        stream_id: u64,
        /// Flow-control chunk credits granted to the host.
        credits: u32,
        /// Bounded `localStorage` write diffs produced when a completed subresource triggers script replay.
        local_storage_writes: Vec<(String, Option<String>)>,
        /// Bounded child-origin `localStorage` write diffs `(origin, key, value)` from isolated agents.
        child_storage_writes: Vec<(String, String, Option<String>)>,
        /// Outbound cross-process messages emitted while ingesting the subresource.
        outbound_cross_process_messages: Vec<WireCrossProcessMessage>,
        /// Bounded list of IndexedDB mutations emitted while ingesting the subresource.
        idb_ops: Vec<WireIdbOp>,
    },
    /// Typed renderer-side error reply.
    Error {
        /// Numeric error code.
        code: u32,
        /// Human-readable error message.
        message: String,
    },
    /// Acknowledgement of `SetBenchMode`.
    BenchModeAck {
        /// Active benchmark mode state in the renderer.
        enabled: bool,
    },
    /// Result of `TickFrame`.
    TickFrameResult {
        /// Target frame identifier.
        frame_id: u64,
        /// Newly discovered subresources (dynamic scripts, module imports, fetches).
        pending_subresources: Vec<WireSubresourceHint>,
        /// Number of timers still queued after this tick.
        pending_timers: u32,
        /// Number of `requestAnimationFrame` callbacks still queued after this tick.
        pending_raf: u32,
        /// Renderer DOM/layout mutation sequence after this tick.
        mutation_seq: u64,
        /// Milliseconds until the next due timer (`Some(0)` if animation frames are queued, `None` when idle).
        next_due_ms: Option<u64>,
        /// Most recent JavaScript error recorded on the frame, if any.
        last_script_error: Option<String>,
        /// Optional script-initiated navigation URL (`http`/`https`) requested during this or an earlier turn.
        navigate_url: Option<String>,
        /// `true` when the script navigation came from `location.replace(...)`.
        navigate_replace: bool,
        /// Unique request IDs of in-flight fetches or XHRs aborted during this tick.
        cancelled_fetch_ids: Vec<u64>,
        /// Pending `document.cookie` writes `(document_url, raw_assignment)` recorded during this tick.
        cookie_writes: Vec<(String, String)>,
        /// Bounded child-origin `localStorage` write diffs `(origin, key, value)` from isolated agents.
        child_storage_writes: Vec<(String, String, Option<String>)>,
        /// Outbound cross-process messages emitted during this tick.
        outbound_cross_process_messages: Vec<WireCrossProcessMessage>,
        /// Bounded list of outbound WebSocket/realtime commands emitted during this tick.
        realtime_commands: Vec<WireRealtimeCommand>,
        /// Bounded list of IndexedDB mutations emitted during this tick.
        idb_ops: Vec<WireIdbOp>,
    },
    /// Result of `ClickSelector`.
    ClickSelectorResult {
        /// `true` when a matching element was found and clicked.
        clicked: bool,
        /// Most recent JavaScript error recorded on the frame, if any.
        last_script_error: Option<String>,
        /// Optional script-initiated navigation URL (`http`/`https`) requested by the click handler.
        navigate_url: Option<String>,
        /// `true` when the script navigation came from `location.replace(...)`.
        navigate_replace: bool,
    },
    /// Result of `QuerySelectorText`.
    QuerySelectorTextResult {
        /// `true` when a matching element was found.
        found: bool,
        /// Trimmed `textContent` of the matched element when found.
        text: Option<String>,
    },
    /// Result of `QueryFrameDiagnostics`.
    FrameDiagnosticsResult {
        /// Diagnostic snapshots for the top frame and all child frames hosted in this process.
        frames: Vec<WireFrameDiagnostics>,
    },
    /// Renderer request asking the host to resolve a geolocation fix.
    GeolocationRequest {
        /// Renderer-assigned request identifier.
        request_id: u64,
        /// Control generation fencing stale renderer requests.
        control_generation: u64,
        /// Requesting origin string.
        origin: String,
        /// Top-level site key.
        top_site: String,
        /// Whether high-accuracy positioning was requested.
        high_accuracy: bool,
        /// Request timeout in milliseconds.
        timeout_ms: u32,
        /// Maximum acceptable cached position age in milliseconds.
        maximum_age_ms: u32,
    },
    /// Notice emitted when media autoplay is blocked by policy.
    AutoplayBlockedNotice {
        /// Control generation fencing stale renderer notices.
        control_generation: u64,
        /// Top-level site key.
        top_site: String,
        /// Origin attempting autoplay.
        origin: String,
    },
}
/// Per-frame diagnostic snapshot captured on benchmark timeout.
// SAFETY: `rkyv` derives emit internal unsafe code for archived byte layout;
// all untrusted buffers are checked with `bytecheck` via `rkyv::access`.
#[allow(unsafe_code)]
#[derive(Debug, Clone, PartialEq, Eq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct WireFrameDiagnostics {
    /// Frame URL (document URL or `about:blank`).
    pub url: String,
    /// Current `document.readyState` value (`"loading"`, `"interactive"`, or `"complete"`).
    pub ready_state: String,
    /// First JavaScript error recorded on this frame, if any.
    pub first_script_error: Option<String>,
    /// Most recent JavaScript error recorded on this frame, if any.
    pub last_script_error: Option<String>,
    /// Unhandled promise rejection reasons recorded on this frame.
    pub unhandled_rejections: Vec<String>,
    /// `console.error(...)` messages recorded on this frame.
    pub console_errors: Vec<String>,
    /// Open/in-flight request URLs known to this frame.
    pub open_requests: Vec<String>,
}

impl WireResponse {
    /// Encode this response with `rkyv` while enforcing frame, node, and depth limits.
    pub fn encode_checked(&self) -> Result<Vec<u8>, IpcError> {
        encode_checked_response(self)
    }
    /// Run `bytecheck` verification and decode a response enforcing frame, node, and depth limits.
    pub fn decode_checked(bytes: &[u8]) -> Result<Self, IpcError> {
        decode_checked_response(bytes)
    }
}
impl WireProjectionPatch {
    /// Encode this patch with `rkyv` while enforcing frame, node, and depth limits.
    pub fn encode_checked(&self) -> Result<Vec<u8>, IpcError> {
        encode_checked_patch(self)
    }
    /// Run `bytecheck` verification and decode a patch enforcing frame, node, and depth limits.
    pub fn decode_checked(bytes: &[u8]) -> Result<Self, IpcError> {
        decode_checked_patch(bytes)
    }
}
