//! Out-of-process iframe (OOPIF) wire message types shared between
//! `axp-browser-host` and sandboxed renderers.

/// Cross-process message routed by `axp-browser-host` between parent and child
/// site renderer processes.
// SAFETY: `rkyv` derives emit internal unsafe code for archived byte layout;
// all untrusted buffers are checked with `bytecheck` via `rkyv::access`.
#[allow(unsafe_code)]
#[derive(Debug, Clone, PartialEq, Eq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub enum WireCrossProcessMessage {
    /// Cross-process `window.postMessage(data, targetOrigin, transfer)` delivery.
    PostMessage {
        /// Destination frame identifier.
        target_frame_id: u64,
        /// Originating frame identifier.
        source_frame_id: u64,
        /// Serialized origin stamped authoritatively by the host `FrameTree`.
        source_origin: String,
        /// Caller-supplied `targetOrigin` filter string.
        target_origin: String,
        /// Structured-clone JSON payload preserving `Map`, `Set`, primitives, objects, and arrays.
        payload_json: String,
        /// Transferred `MessagePort` identifiers accompanying this message.
        port_ids: Vec<u64>,
        /// Entangled peer port identifiers aligned index-for-index with `port_ids`.
        port_peers: Vec<u64>,
    },
    /// Cross-process `MessagePort.postMessage` delivery.
    PortMessage {
        /// Originating port identifier (or destination port identifier on host-to-renderer delivery).
        port_id: u64,
        /// Entangled peer port identifier for `port_id`.
        peer_id: u64,
        /// Structured-clone JSON payload.
        payload_json: String,
        /// Transferred `MessagePort` identifiers accompanying this message.
        transferred_port_ids: Vec<u64>,
        /// Entangled peer port identifiers aligned index-for-index with `transferred_port_ids`.
        transferred_port_peers: Vec<u64>,
    },
    /// Cross-process `location.href = url` or `location.replace(url)` navigation request.
    Navigate {
        /// Destination frame identifier.
        target_frame_id: u64,
        /// Target URL string.
        url: String,
        /// `true` when initiated by `location.replace(...)`.
        replace: bool,
        /// Originating frame identifier.
        source_frame_id: u64,
    },
    /// Cross-process `window.focus()` request.
    Focus {
        /// Destination frame identifier.
        target_frame_id: u64,
    },
    /// Cross-process `window.blur()` request.
    Blur {
        /// Destination frame identifier.
        target_frame_id: u64,
    },
    /// Cross-process `window.close()` request.
    Close {
        /// Destination frame identifier.
        target_frame_id: u64,
    },
    /// Notification that a child OOPIF document finished loading in its site process.
    FrameLoaded {
        /// Parent frame identifier hosting the `<iframe>` slot.
        parent_frame_id: u64,
        /// Host-assigned OOPIF child frame identifier.
        child_frame_id: u64,
        /// DOM element slot index of the `<iframe>` inside the parent document.
        iframe_slot: u32,
    },
    /// Notification that the parent frame's child frame count changed.
    TreeChanged {
        /// Destination child frame identifier.
        target_frame_id: u64,
        /// Updated `parent.length` count.
        parent_length: u32,
    },
    /// Notification that an OOPIF child's content-box viewport size changed.
    Resize {
        /// Destination child frame identifier.
        target_frame_id: u64,
        /// Updated viewport width in CSS pixels.
        width: u32,
        /// Updated viewport height in CSS pixels.
        height: u32,
    },
}

/// Layout-resolved screen rectangle for an out-of-process child `<iframe>`.
// SAFETY: `rkyv` derives emit internal unsafe code for archived byte layout;
// all untrusted buffers are checked with `bytecheck` via `rkyv::access`.
#[allow(unsafe_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct WireOopifRect {
    /// Host-assigned OOPIF child frame identifier.
    pub child_frame_id: u64,
    /// Left pixel coordinate relative to the parent frame viewport.
    pub x: u32,
    /// Top pixel coordinate relative to the parent frame viewport.
    pub y: u32,
    /// Content-box width in pixels.
    pub width: u32,
    /// Content-box height in pixels.
    pub height: u32,
}
