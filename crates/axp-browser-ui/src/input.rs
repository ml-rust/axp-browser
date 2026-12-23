//! Window-agnostic pointer, keyboard, and IME input events.

use serde::{Deserialize, Serialize};

use crate::controls::{ControlNode, ControlRegistry};

/// Keyboard modifier flags attached to pointer or keyboard events.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct UiModifiers {
    /// Control key held.
    pub ctrl: bool,
    /// Shift key held.
    pub shift: bool,
    /// Alt / Option key held.
    pub alt: bool,
    /// Meta / Command / Super key held.
    pub meta: bool,
}

/// Mouse / pointer button identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiPointerButton {
    /// Primary (usually left) button.
    Left,
    /// Auxiliary (middle / wheel) button.
    Middle,
    /// Secondary (usually right) button.
    Right,
}

/// Unit for pointer scroll deltas.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiScrollUnit {
    /// Logical lines.
    Line,
    /// Logical pixels.
    Pixel,
}

/// Window-independent pointer event stream.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiPointerEvent {
    /// Pointer moved to `(x, y)`.
    Move {
        /// X coordinate in logical pixels.
        x: f32,
        /// Y coordinate in logical pixels.
        y: f32,
    },
    /// Pointer hovered over `(x, y)`.
    Hover {
        /// X coordinate in logical pixels.
        x: f32,
        /// Y coordinate in logical pixels.
        y: f32,
    },
    /// Pointer button pressed at `(x, y)`.
    Down {
        /// Button pressed.
        button: UiPointerButton,
        /// X coordinate in logical pixels.
        x: f32,
        /// Y coordinate in logical pixels.
        y: f32,
    },
    /// Pointer button released at `(x, y)`.
    Up {
        /// Button released.
        button: UiPointerButton,
        /// X coordinate in logical pixels.
        x: f32,
        /// Y coordinate in logical pixels.
        y: f32,
    },
    /// Single click at `(x, y)`.
    Click {
        /// Button clicked.
        button: UiPointerButton,
        /// X coordinate in logical pixels.
        x: f32,
        /// Y coordinate in logical pixels.
        y: f32,
    },
    /// Double click at `(x, y)`.
    DoubleClick {
        /// Button clicked.
        button: UiPointerButton,
        /// X coordinate in logical pixels.
        x: f32,
        /// Y coordinate in logical pixels.
        y: f32,
    },
    /// Triple click at `(x, y)`.
    TripleClick {
        /// Button clicked.
        button: UiPointerButton,
        /// X coordinate in logical pixels.
        x: f32,
        /// Y coordinate in logical pixels.
        y: f32,
    },
    /// Drag gesture started at `(x, y)`.
    DragStart {
        /// Button held for dragging.
        button: UiPointerButton,
        /// X coordinate in logical pixels.
        x: f32,
        /// Y coordinate in logical pixels.
        y: f32,
    },
    /// Drag gesture moved to `(x, y)`.
    DragMove {
        /// X coordinate in logical pixels.
        x: f32,
        /// Y coordinate in logical pixels.
        y: f32,
    },
    /// Drag gesture ended at `(x, y)`.
    DragEnd {
        /// Button released.
        button: UiPointerButton,
        /// X coordinate in logical pixels.
        x: f32,
        /// Y coordinate in logical pixels.
        y: f32,
    },
    /// Scroll wheel or trackpad event at `(x, y)`.
    Scroll {
        /// Horizontal scroll delta.
        dx: f32,
        /// Vertical scroll delta.
        dy: f32,
        /// Scroll delta unit.
        unit: UiScrollUnit,
        /// X coordinate in logical pixels.
        x: f32,
        /// Y coordinate in logical pixels.
        y: f32,
    },
    /// Context menu requested at `(x, y)`.
    ContextMenu {
        /// X coordinate in logical pixels.
        x: f32,
        /// Y coordinate in logical pixels.
        y: f32,
    },
}

/// Phase of an IME text composition sequence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImePhase {
    /// Composition session opened.
    Start,
    /// Pre-edit string updated.
    Update,
    /// Composition committed as final text.
    Commit,
    /// Composition canceled without commit.
    Cancel,
}

/// Window-independent keyboard and IME event stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiKeyEvent {
    /// Physical or logical key pressed.
    KeyDown {
        /// Key identifier (e.g., `"Enter"`, `"a"`).
        key: String,
        /// Active modifiers.
        modifiers: UiModifiers,
    },
    /// Physical or logical key released.
    KeyUp {
        /// Key identifier.
        key: String,
        /// Active modifiers.
        modifiers: UiModifiers,
    },
    /// Normalized shortcut chord.
    Shortcut {
        /// Primary key identifier.
        key: String,
        /// Active modifiers.
        modifiers: UiModifiers,
    },
    /// Input-method composition event.
    ImeComposition {
        /// Current composition phase.
        phase: ImePhase,
        /// Pre-edit or committed text payload.
        text: String,
    },
    /// Direct Unicode text insertion.
    UnicodeText(String),
}

/// Unified window-independent input event delivered to UI routing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiInputEvent {
    /// Pointer input event.
    Pointer(UiPointerEvent),
    /// Keyboard or IME input event.
    Key(UiKeyEvent),
}

/// Resolve the topmost visible [`ControlNode`] in `registry` containing `(x, y)`.
#[must_use]
pub fn route_pointer_hit(registry: &ControlRegistry, x: f32, y: f32) -> Option<&ControlNode> {
    registry.hit_test(x, y)
}
