//! `rkyv` + `bytecheck` wire types for interactive user input forwarding.

/// Interactive input event forwarded from the host shell to a renderer frame.
// SAFETY: `rkyv` derives emit internal unsafe code for archived byte layout;
// all untrusted buffers are checked with `bytecheck` via `rkyv::access`.
#[allow(unsafe_code)]
#[derive(Debug, Clone, PartialEq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub enum WireInputEvent {
    /// Pointer moved inside the frame viewport.
    PointerMove {
        /// Horizontal viewport coordinate in CSS pixels.
        x: u32,
        /// Vertical viewport coordinate in CSS pixels.
        y: u32,
    },
    /// Pointer button pressed inside the frame viewport.
    PointerDown {
        /// Horizontal viewport coordinate in CSS pixels.
        x: u32,
        /// Vertical viewport coordinate in CSS pixels.
        y: u32,
        /// Button index (`0` = primary/left).
        button: u8,
    },
    /// Pointer button released inside the frame viewport.
    PointerUp {
        /// Horizontal viewport coordinate in CSS pixels.
        x: u32,
        /// Vertical viewport coordinate in CSS pixels.
        y: u32,
        /// Button index (`0` = primary/left).
        button: u8,
    },
    /// Scroll wheel delta in CSS pixels.
    Wheel {
        /// Horizontal scroll delta.
        dx: f32,
        /// Vertical scroll delta.
        dy: f32,
    },
    /// Named or character key press.
    KeyDown {
        /// Key identifier (for example `"Enter"`, `"Backspace"`, `"Tab"`).
        key: String,
    },
    /// Committed text or IME input payload.
    TextInput {
        /// Text string to insert into the focused control.
        text: String,
    },
}

/// Result returned by a renderer after handling a [`WireInputEvent`].
// SAFETY: `rkyv` derives emit internal unsafe code for archived byte layout;
// all untrusted buffers are checked with `bytecheck` via `rkyv::access`.
#[allow(unsafe_code)]
#[derive(Debug, Clone, PartialEq, Eq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct WireInputOutcome {
    /// `true` when the input changed DOM, focus, scroll, or requested navigation.
    pub applied: bool,
    /// Optional resolved URL when the input activated a link, submitted a GET form, or triggered script navigation.
    pub navigate_url: Option<String>,
    /// `true` when the navigation came from `location.replace(...)` and must not push a history entry.
    pub navigate_replace: bool,
    /// Renderer mutation sequence after handling the event.
    pub mutation_seq: u64,
    /// Renderer projection cursor after handling the event.
    pub cursor: u64,
}
