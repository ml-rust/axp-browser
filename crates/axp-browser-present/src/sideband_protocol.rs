//! Shared wire protocol types for presentation sideband transports.

#[cfg(target_os = "linux")]
use std::os::fd::OwnedFd;
use std::time::Duration;

use axp_browser_proto::{DevToolsSnapshot, HostEvent};
use serde::{Deserialize, Serialize};

use crate::surface::DamageRect;

/// Maximum time allowed for a viewer to complete `SO_PEERCRED` and token authentication.
pub const SIDEBAND_AUTH_TIMEOUT: Duration = Duration::from_secs(5);

/// Initial authentication greeting sent by a viewer over the presentation sideband.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SidebandHello {
    /// Per-surface bearer token verified in constant time alongside `SO_PEERCRED`.
    pub surface_token: String,
}

/// Frame metadata transmitted alongside a sealed `memfd` RGBA buffer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SidebandFrameMeta {
    /// Monotonic frame sequence identifier.
    pub frame_id: u64,
    /// Viewport geometry revision rendered by this frame.
    pub viewport_revision: u64,
    /// Frame width in physical pixels.
    pub width: u32,
    /// Frame height in physical pixels.
    pub height: u32,
    /// Dirty pixel rectangle covered by this frame.
    pub damage: DamageRect,
    /// Byte length of the RGBA buffer stored inside the attached `memfd`.
    pub byte_len: u64,
    /// Optional bounded DevTools diagnostics snapshot for this frame.
    #[serde(default)]
    pub devtools: Option<DevToolsSnapshot>,
}

/// Wire envelope sent from the browser host to a viewer over the presentation sideband.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "packet", content = "payload", rename_all = "snake_case")]
pub enum SidebandHostPacket {
    /// Video frame metadata paired with a sealed `memfd` (Unix) or raw RGBA payload (TCP).
    Frame(SidebandFrameMeta),
    /// Asynchronous host-to-viewer event with no attached pixel buffer or file descriptor.
    Event(HostEvent),
}

/// Borrowed wire envelope for zero-clone serialization from host to viewer.
#[derive(Serialize)]
#[serde(tag = "packet", content = "payload", rename_all = "snake_case")]
pub(crate) enum SidebandHostPacketRef<'a> {
    /// Borrowed video frame metadata.
    Frame(&'a SidebandFrameMeta),
    /// Borrowed asynchronous host-to-viewer event.
    Event(&'a HostEvent),
}

/// Decoded host-to-viewer packet received over the Linux `AF_UNIX` sideband.
#[cfg(target_os = "linux")]
#[derive(Debug)]
pub enum SidebandReceivedPacket {
    /// Frame metadata paired with its sealed `memfd` descriptor.
    Frame(SidebandFrameMeta, OwnedFd),
    /// Asynchronous host-to-viewer event.
    Event(HostEvent),
}

/// Bidirectional viewer-to-host input and frame-acknowledgement event.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ViewerInputEvent {
    /// Pointer moved to `(x, y)` in surface pixel coordinates.
    PointerMove {
        /// Horizontal coordinate in pixels.
        x: u32,
        /// Vertical coordinate in pixels.
        y: u32,
    },
    /// Pointer button pressed at `(x, y)`.
    PointerDown {
        /// Horizontal coordinate in pixels.
        x: u32,
        /// Vertical coordinate in pixels.
        y: u32,
        /// Mouse button index.
        button: u8,
    },
    /// Pointer button released at `(x, y)`.
    PointerUp {
        /// Horizontal coordinate in pixels.
        x: u32,
        /// Vertical coordinate in pixels.
        y: u32,
        /// Mouse button index.
        button: u8,
    },
    /// Scroll wheel delta.
    Wheel {
        /// Horizontal scroll delta.
        dx: f32,
        /// Vertical scroll delta.
        dy: f32,
    },
    /// Key press event with symbolic key name.
    KeyDown {
        /// Logical key identifier.
        key: String,
    },
    /// Committed UTF-8 text input event.
    TextInput {
        /// Text string entered by the viewer.
        text: String,
    },
    /// Acknowledgement that the viewer consumed `frame_id`.
    AckFrame {
        /// Identifier of the acknowledged frame.
        frame_id: u64,
    },
}
