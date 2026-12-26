//! Host-to-renderer IPC wire constants and request types.

use super::realtime_idb::{WireIdbDbSeed, WireRealtimeEvent};
use crate::codec::{decode_checked_request, encode_checked_request};
use crate::error::IpcError;
use crate::input_wire::WireInputEvent;
use crate::messages_oopif::WireCrossProcessMessage;
use crate::messages_permissions::{
    WireCredentialsMode, WireGeolocationResult, WirePermissionDecision, WirePermissionKind,
    WireSubresourceKind,
};

/// Sentinel `parent_slot` indicating a root semantic node with no parent.
pub const NO_PARENT_SLOT: u32 = u32::MAX;

/// Maximum payload bytes permitted in a single `SubresourceChunk` IPC message (1 MiB).
pub const MAX_SUBRESOURCE_CHUNK_BYTES: usize = 1024 * 1024;

/// Maximum concurrent in-flight subresource chunks permitted per stream.
pub const MAX_SUBRESOURCE_CREDITS: u32 = 4;

/// Maximum number of subresource hints reported in a single `Navigated` reply.
pub const MAX_SUBRESOURCE_HINTS: usize = 32;

/// Maximum number of `localStorage` writes reported in a single `Navigated` reply.
pub const MAX_LOCAL_STORAGE_WRITES: usize = 256;

/// Maximum payload bytes permitted in a single `WireActionOp::UploadFile` operation (4 MiB).
pub const MAX_UPLOAD_FILE_BYTES: usize = 4 * 1024 * 1024;

/// Hint for a subresource referenced by a navigated document.
// SAFETY: `rkyv` derives emit internal unsafe code for archived byte layout;
// all untrusted buffers are checked with `bytecheck` via `rkyv::access`.
#[allow(unsafe_code)]
#[derive(Debug, Clone, PartialEq, Eq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct WireSubresourceHint {
    /// Subresource category.
    pub kind: WireSubresourceKind,
    /// Raw URL attribute value from the document.
    pub raw_url: String,
    /// Optional HTTP method for `Fetch` hints (`None` defaults to `GET`).
    pub method: Option<String>,
    /// Optional request headers for `Fetch` hints.
    pub headers: Vec<(String, String)>,
    /// Optional request body bytes for `Fetch` hints.
    pub body: Option<Vec<u8>>,
    /// Credentials mode governing cookie attachment and CORS checks for `Fetch` hints.
    pub credentials: WireCredentialsMode,
    /// Optional request timeout in milliseconds for `Fetch` hints.
    pub timeout_ms: Option<u32>,
    /// Unique per-call request identifier for `Fetch` hints (`None` for static subresources).
    pub request_id: Option<u64>,
    /// Optional browser-attached `If-None-Match` ETag for conditional revalidation.
    ///
    /// Carried separately from `headers` so browser-initiated revalidation never triggers
    /// a CORS preflight `OPTIONS` request.
    pub revalidation_etag: Option<String>,
    /// Optional requesting document origin (e.g. for cross-origin iframes) used for CORS
    /// `Origin` header and `Access-Control-Allow-Origin` checks.
    pub request_origin: Option<String>,
    /// Optional owning `<iframe>` DOM slot index in the requesting document for `Document` hints.
    pub iframe_slot: Option<u32>,
    /// Optional content-box `(width, height)` viewport size in CSS pixels for `Document` hints.
    pub iframe_size: Option<(u32, u32)>,
}

impl WireSubresourceHint {
    /// Construct a simple GET subresource hint with no custom headers or body.
    #[must_use]
    pub fn get(kind: WireSubresourceKind, raw_url: impl Into<String>) -> Self {
        Self {
            kind,
            raw_url: raw_url.into(),
            method: None,
            headers: Vec::new(),
            body: None,
            credentials: WireCredentialsMode::SameOrigin,
            timeout_ms: None,
            request_id: None,
            revalidation_etag: None,
            request_origin: None,
            iframe_slot: None,
            iframe_size: None,
        }
    }
}

/// Kind of synchronous browser JavaScript dialog intercepted inside a renderer.
// SAFETY: `rkyv` derives emit internal unsafe code for archived byte layout;
// all untrusted buffers are checked with `bytecheck` via `rkyv::access`.
#[allow(unsafe_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub enum WireDialogKind {
    /// `window.alert(message)`.
    Alert,
    /// `window.confirm(message)`.
    Confirm,
    /// `window.prompt(message, defaultValue)`.
    Prompt,
}

/// Recorded untrusted-web JavaScript dialog event emitted during an action turn.
// SAFETY: `rkyv` derives emit internal unsafe code for archived byte layout;
// all untrusted buffers are checked with `bytecheck` via `rkyv::access`.
#[allow(unsafe_code)]
#[derive(Debug, Clone, PartialEq, Eq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct WireDialogEvent {
    /// Dialog kind (`alert`, `confirm`, or `prompt`).
    pub kind: WireDialogKind,
    /// Untrusted dialog message text (bounded and truncated by the renderer).
    pub message: String,
    /// Optional default text supplied to `window.prompt`.
    pub default_value: Option<String>,
    /// Whether the active dialog policy accepted the dialog.
    pub accepted: bool,
}

/// Action operation dispatched from the host to a renderer target node.
// SAFETY: `rkyv` derives emit internal unsafe code for archived byte layout;
// all untrusted buffers are checked with `bytecheck` via `rkyv::access`.
#[allow(unsafe_code)]
#[derive(Debug, Clone, PartialEq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub enum WireActionOp {
    /// Activate (click/submit) the target semantic node.
    Activate,
    /// Move focus to the target semantic node.
    Focus,
    /// Replace or enter text into the target semantic node.
    InputText {
        /// Text payload to apply to the node.
        text: String,
    },
    /// Replace or enter text into an input/textarea with optional clear and Enter submit.
    InputTextOpts {
        /// Text payload to apply to the node.
        text: String,
        /// Clear the existing value before applying `text`.
        clear_first: bool,
        /// Dispatch `keydown("Enter")` and submit an enclosing form if not prevented.
        submit_enter: bool,
    },
    /// Set an ISO-8601 date, time, or datetime-local value on a matching `<input>` control.
    SetDate {
        /// Validated ISO-8601 value string (`YYYY-MM-DD`, `HH:MM`, or `YYYY-MM-DDTHH:MM`).
        value: String,
    },
    /// Scroll the target semantic node by `(dx, dy)` CSS pixels.
    Scroll {
        /// Horizontal scroll delta.
        dx: f32,
        /// Vertical scroll delta.
        dy: f32,
    },
    /// Move the pointer over the target semantic node.
    Hover,
    /// Double-click the target semantic node.
    DoubleClick,
    /// Right-click (open context menu on) the target semantic node.
    RightClick,
    /// Select an option value on a `<select>` element.
    SelectOption {
        /// Option value string to select.
        value: String,
    },
    /// Dispatch a keyboard `keydown` event on the target node.
    KeyDown {
        /// KeyboardEvent `key` value (e.g. `"Enter"`, `"Escape"`).
        key: String,
    },
    /// Drag the source semantic node and drop it onto a target slot in the same frame.
    DragAndDrop {
        /// Target semantic node slot index inside the same frame.
        target_slot_index: u32,
        /// Target semantic node generation counter for ABA protection.
        target_slot_generation: u32,
    },
    /// Attach an approved file payload to an `<input type="file">` control.
    UploadFile {
        /// Sanitized basename of the uploaded file.
        filename: String,
        /// Raw file contents, bounded by [`MAX_UPLOAD_FILE_BYTES`].
        bytes: Vec<u8>,
    },
}

/// Correlated host-to-renderer IPC request envelope.
// SAFETY: `rkyv` derives emit internal unsafe code for archived byte layout;
// all untrusted buffers are checked with `bytecheck` via `rkyv::access`.
#[allow(unsafe_code)]
#[derive(Debug, Clone, PartialEq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct WireRequest {
    /// Monotonic correlation identifier echoed in `WireResponse`.
    pub request_id: u64,
    /// Command payload for the renderer.
    pub command: HostToRenderer,
}

/// Command sent from `axp-browser-host` to a renderer process.
// SAFETY: `rkyv` derives emit internal unsafe code for archived byte layout;
// all untrusted buffers are checked with `bytecheck` via `rkyv::access`.
#[allow(unsafe_code)]
#[derive(Debug, Clone, PartialEq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub enum HostToRenderer {
    /// Open a URL inside a new tab root frame.
    OpenUrl {
        /// Host-assigned tab identifier.
        tab_id: u64,
        /// Target URL string.
        url: String,
        /// Optional HTML payload pre-fetched by the host network layer.
        html: Option<String>,
        /// Initial `localStorage` key/value pairs seeded for the target origin.
        local_storage_seed: Vec<(String, String)>,
        /// Initial IndexedDB snapshots seeded for the target origin.
        idb_seed: Vec<WireIdbDbSeed>,
    },
    /// Open a cross-site child `<iframe>` document in a dedicated site renderer process.
    OpenChildFrame {
        /// Host-assigned tab identifier.
        tab_id: u64,
        /// Host-assigned OOPIF child frame identifier.
        child_frame_id: u64,
        /// Host-assigned parent frame identifier.
        parent_frame_id: u64,
        /// Host-assigned top-level frame identifier.
        top_frame_id: u64,
        /// Current `parent.length` count.
        parent_length: u32,
        /// Content-box viewport width in CSS pixels.
        viewport_width: u32,
        /// Content-box viewport height in CSS pixels.
        viewport_height: u32,
        /// Policy-filtered referrer URL.
        referrer: String,
        /// Target URL string.
        url: String,
        /// Pre-fetched HTML payload for the child document.
        html: String,
        /// Initial `localStorage` key/value pairs seeded for the child origin.
        local_storage_seed: Vec<(String, String)>,
        /// Initial IndexedDB snapshots seeded for the child origin.
        idb_seed: Vec<WireIdbDbSeed>,
    },
    /// Deliver a host-routed cross-process message to a frame in this renderer.
    DeliverCrossProcessMessage {
        /// Destination frame identifier hosted by this renderer.
        frame_id: u64,
        /// Routed cross-process message payload.
        message: WireCrossProcessMessage,
    },
    /// Query layout-resolved rectangles for remote OOPIF child iframes in `frame_id`.
    QueryOopifRects {
        /// Parent frame identifier.
        frame_id: u64,
    },
    /// Navigate an existing frame to a new URL.
    Navigate {
        /// Host-assigned tab identifier.
        tab_id: u64,
        /// Target frame identifier.
        frame_id: u64,
        /// Target URL string.
        url: String,
        /// Optional HTML payload pre-fetched by the host network layer.
        html: Option<String>,
        /// Initial `localStorage` key/value pairs seeded for the target origin.
        local_storage_seed: Vec<(String, String)>,
        /// Initial IndexedDB snapshots seeded for the target origin.
        idb_seed: Vec<WireIdbDbSeed>,
    },
    /// Query the renderer's current document epoch, mutation sequence, and cursor.
    Watermark {
        /// Target frame identifier.
        frame_id: u64,
    },
    /// Query whether a frame has settled within a quiet window and wait budget.
    WaitSettled {
        /// Target frame identifier.
        frame_id: u64,
        /// Quiet window in milliseconds with no pending activity.
        quiet_window_ms: u64,
        /// Maximum wait budget in milliseconds.
        max_wait_ms: u64,
    },
    /// Request an incremental projection patch or full snapshot for a frame.
    Observe {
        /// Target frame identifier.
        frame_id: u64,
        /// Optional last patch cursor observed by the host.
        since_cursor: Option<u64>,
        /// Maximum number of nodes to return in a single patch.
        max_nodes: u32,
    },
    /// Search semantic nodes matching `query` within a frame.
    Find {
        /// Target frame identifier.
        frame_id: u64,
        /// Search query text.
        query: String,
        /// Maximum number of matches to return.
        limit: u32,
    },
    /// Dispatch a fenced semantic action against a specific node generation.
    Act {
        /// Target frame identifier.
        frame_id: u64,
        /// Expected origin identifier for the target frame.
        origin_id: u64,
        /// Expected document epoch for the target frame.
        document_epoch: u64,
        /// Host control generation token fencing stale agent actions.
        control_generation: u64,
        /// Target node slot index.
        slot_index: u32,
        /// Target node slot generation.
        slot_generation: u32,
        /// Action operation to perform.
        op: WireActionOp,
    },
    /// Forward an interactive user input event to a renderer frame.
    InputEvent {
        /// Target frame identifier.
        frame_id: u64,
        /// Input event payload.
        event: WireInputEvent,
    },
    /// Advance the renderer's live control generation fence.
    PushControlGeneration {
        /// New authoritative control generation from the host arbiter.
        control_generation: u64,
    },
    /// Request a bounded RGBA capture of a frame.
    Capture {
        /// Target frame identifier.
        frame_id: u64,
        /// Maximum capture width in pixels.
        max_width: u32,
        /// Maximum capture height in pixels.
        max_height: u32,
    },
    /// Query live DevTools telemetry snapshot for a frame as JSON.
    QueryDevTools {
        /// Target frame identifier.
        frame_id: u64,
    },
    /// Inject author-unmodifiable cosmetic ad-blocking CSS selectors for a frame.
    SetCosmeticRules {
        /// Target frame identifier.
        frame_id: u64,
        /// Cosmetic CSS selectors to force to `display: none !important`.
        selectors: Vec<String>,
    },
    /// Close a tab and release its renderer state.
    Close {
        /// Host-assigned tab identifier.
        tab_id: u64,
    },
    /// Deliver HTTP response headers for a host-brokered subresource stream.
    SubresourceHeaders {
        /// Stream identifier matching `RendererToHost::SubresourceFetchRequest`.
        stream_id: u64,
        /// Numeric HTTP status code.
        status: u16,
        /// Sanitized HTTP response headers.
        headers: Vec<(String, String)>,
        /// Optional `Content-Length` hint in bytes.
        total_len: Option<u64>,
    },
    /// Deliver a bounded chunk of response body bytes for a subresource stream.
    SubresourceChunk {
        /// Stream identifier matching `RendererToHost::SubresourceFetchRequest`.
        stream_id: u64,
        /// Zero-based sequential chunk index within the stream.
        seq: u32,
        /// Raw response bytes (at most `MAX_SUBRESOURCE_CHUNK_BYTES`).
        bytes: Vec<u8>,
        /// `true` when this chunk terminates the response body.
        eof: bool,
    },
    /// Enable or disable opt-in benchmark limits for the renderer.
    SetBenchMode {
        /// `true` to enable expanded benchmark JS and subresource limits.
        enabled: bool,
    },
    /// Advance a frame's event loop, draining due timers and optionally one animation frame wave.
    TickFrame {
        /// Target frame identifier.
        frame_id: u64,
        /// Virtual time advance in milliseconds for due timers.
        advance_ms: u64,
        /// When `true`, drain one `requestAnimationFrame` wave if any callbacks are queued.
        run_raf: bool,
    },
    /// Click the first element matching a CSS selector in a frame.
    ClickSelector {
        /// Target frame identifier.
        frame_id: u64,
        /// CSS selector matching the target element.
        selector: String,
    },
    /// Query the trimmed `textContent` of the first element matching a CSS selector.
    QuerySelectorText {
        /// Target frame identifier.
        frame_id: u64,
        /// CSS selector matching the target element.
        selector: String,
    },
    /// Query per-frame diagnostics (URL, `readyState`, script/console/promise errors, open requests).
    QueryFrameDiagnostics {
        /// Target top-level frame identifier.
        frame_id: u64,
    },
    /// Deliver the host's response to a renderer `GeolocationRequest`.
    GeolocationResponse {
        /// Correlation identifier from the originating request.
        request_id: u64,
        /// Resolved position or error result.
        result: WireGeolocationResult,
    },
    /// Notify the renderer of an updated permission policy for an origin.
    PermissionPolicyUpdated {
        /// Affected origin string.
        origin: String,
        /// Updated permission category.
        kind: WirePermissionKind,
        /// New permission decision.
        decision: WirePermissionDecision,
    },
    /// Deliver a host-managed WebSocket or realtime event to a frame.
    RealtimeEvent {
        /// Target frame identifier.
        frame_id: u64,
        /// Realtime event payload.
        event: WireRealtimeEvent,
    },
}

impl WireRequest {
    /// Encode this request with `rkyv` while enforcing `MAX_FRAME_BYTES`.
    pub fn encode_checked(&self) -> Result<Vec<u8>, IpcError> {
        encode_checked_request(self)
    }

    /// Run `bytecheck` verification and decode a request enforcing `MAX_FRAME_BYTES`.
    pub fn decode_checked(bytes: &[u8]) -> Result<Self, IpcError> {
        decode_checked_request(bytes)
    }
}
