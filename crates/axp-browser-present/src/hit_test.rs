//! Stacking-context hit testing with top-layer precedence, inert blocking,
//! closed shadow-DOM retargeting (`B04`), and OOPIF routing (`B05`/`B07`).

use crate::surface::DamageRect;

/// Painting layer ordering for stacking contexts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum StackingLayer {
    /// Normal document stacking contexts.
    Normal,
    /// Top layer (`<dialog>.showModal()`, `popover`, `::backdrop`), strictly above `Normal`.
    TopLayer,
}

/// Positioned stacking-context entry evaluated during hit testing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StackingContextItem {
    /// Frame identifier owning this item.
    pub frame_id: u64,
    /// Renderer node slot index.
    pub node_slot: u32,
    /// Stacking layer (`TopLayer` paints strictly above `Normal`).
    pub layer: StackingLayer,
    /// CSS `z-index` within the layer.
    pub z_index: i32,
    /// Monotonic paint order within the same layer and `z-index`.
    pub paint_order: u32,
    /// Bounding rectangle in physical surface coordinates.
    pub bounds: DamageRect,
    /// Optional ancestor clip rectangle intersecting `bounds`.
    pub clip_rect: Option<DamageRect>,
    /// `true` when `pointer-events: none` excludes this item from hit testing.
    pub pointer_events_none: bool,
    /// `true` when the item is `inert` or `disabled` and blocks click-through.
    pub inert_or_disabled: bool,
    /// Host node slot when this item lies inside a `ShadowRootMode::Closed` tree.
    pub closed_shadow_host: Option<u32>,
    /// Child frame identifier when this item is an OOPIF placeholder surface.
    pub remote_child_frame: Option<u64>,
}

/// Outcome of hit testing a point against a stacking-context snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HitTestResult {
    /// Point hit an interactive target node.
    Hit {
        /// Frame identifier owning the resolved node.
        frame_id: u64,
        /// Target node slot (or closed-shadow host slot when retargeted).
        node_slot: u32,
        /// `true` when hit was retargeted out of a closed shadow root (`B04`).
        retargeted_from_closed_shadow: bool,
    },
    /// Topmost hit item is `inert` or `disabled`; pointer events must not click through.
    BlockedByInert {
        /// Frame identifier owning the blocking item.
        frame_id: u64,
        /// Blocking node slot index.
        node_slot: u32,
    },
    /// Non-occluded hit inside an out-of-process iframe placeholder (`B05`).
    RemoteFrame {
        /// Parent frame identifier containing the placeholder.
        parent_frame_id: u64,
        /// Child remote frame identifier to route the event into.
        child_frame_id: u64,
        /// X coordinate relative to the child placeholder's top-left corner.
        local_x: u32,
        /// Y coordinate relative to the child placeholder's top-left corner.
        local_y: u32,
    },
    /// Point missed every eligible stacking-context item.
    Miss,
}

/// Evaluate `(x, y)` in reverse paint order (`TopLayer`, `z_index` desc, `paint_order` desc).
///
/// Respects `clip_rect`, skips `pointer_events_none`, blocks click-through on
/// `inert_or_disabled` items, retargets hits inside closed shadow roots to
/// `closed_shadow_host`, and routes non-occluded OOPIF placeholders to
/// [`HitTestResult::RemoteFrame`].
#[must_use]
pub fn hit_test_point(items: &[StackingContextItem], x: u32, y: u32) -> HitTestResult {
    let mut best: Option<&StackingContextItem> = None;

    for item in items {
        if item.pointer_events_none || !is_point_hit(item, x, y) {
            continue;
        }
        let dominates = match best {
            None => true,
            Some(current) => sort_key(item) >= sort_key(current),
        };
        if dominates {
            best = Some(item);
        }
    }

    match best {
        None => HitTestResult::Miss,
        Some(item) if item.inert_or_disabled => HitTestResult::BlockedByInert {
            frame_id: item.frame_id,
            node_slot: item.node_slot,
        },
        Some(item) => {
            if let Some(host_slot) = item.closed_shadow_host {
                return HitTestResult::Hit {
                    frame_id: item.frame_id,
                    node_slot: host_slot,
                    retargeted_from_closed_shadow: true,
                };
            }
            if let Some(child_frame_id) = item.remote_child_frame {
                return HitTestResult::RemoteFrame {
                    parent_frame_id: item.frame_id,
                    child_frame_id,
                    local_x: x.saturating_sub(item.bounds.x),
                    local_y: y.saturating_sub(item.bounds.y),
                };
            }
            HitTestResult::Hit {
                frame_id: item.frame_id,
                node_slot: item.node_slot,
                retargeted_from_closed_shadow: false,
            }
        }
    }
}

const fn sort_key(item: &StackingContextItem) -> (StackingLayer, i32, u32) {
    (item.layer, item.z_index, item.paint_order)
}

fn is_point_hit(item: &StackingContextItem, x: u32, y: u32) -> bool {
    if !rect_contains(item.bounds, x, y) {
        return false;
    }
    match item.clip_rect {
        Some(clip) => rect_contains(clip, x, y),
        None => true,
    }
}

const fn rect_contains(rect: DamageRect, x: u32, y: u32) -> bool {
    if rect.width == 0 || rect.height == 0 {
        return false;
    }
    let right = rect.x.saturating_add(rect.width);
    let bottom = rect.y.saturating_add(rect.height);
    x >= rect.x && x < right && y >= rect.y && y < bottom
}
