//! Layout geometry, paint-ordered box records, and stacking-context hit testing.

use axp_browser_ipc::{MAX_NODES_PER_PATCH, WireGeometryScrollDelta};

use crate::css::{BorderRadii, BoxShadow, Color, ComputedStyle, LinearGradient, Transform2D};
use crate::raster::render_boxes_rgba;

/// Sentinel index in [`LayoutTree::by_slot`] marking a slot with no laid-out box.
const ABSENT_BOX_INDEX: u32 = u32::MAX;

/// Viewport dimensions and scroll offset in CSS pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Viewport {
    /// Viewport width in CSS pixels.
    pub width: f32,
    /// Viewport height in CSS pixels.
    pub height: f32,
    /// Horizontal scroll offset in CSS pixels.
    pub scroll_x: f32,
    /// Vertical scroll offset in CSS pixels.
    pub scroll_y: f32,
}

impl Default for Viewport {
    fn default() -> Self {
        Self {
            width: 1280.0,
            height: 720.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
        }
    }
}

/// Axis-aligned rectangle in document CSS pixels.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Rect {
    /// Left coordinate.
    pub x: f32,
    /// Top coordinate.
    pub y: f32,
    /// Rectangle width.
    pub width: f32,
    /// Rectangle height.
    pub height: f32,
}

impl Rect {
    /// Return `true` when `(px, py)` lies within `[x, x + width) x [y, y + height)`.
    #[must_use]
    pub fn contains(&self, px: f32, py: f32) -> bool {
        self.width > 0.0
            && self.height > 0.0
            && px >= self.x
            && px < self.x + self.width
            && py >= self.y
            && py < self.y + self.height
    }

    /// Intersect this rectangle with `other`, returning `None` if disjoint or empty.
    #[must_use]
    pub fn intersect(&self, other: &Self) -> Option<Self> {
        let x0 = self.x.max(other.x);
        let y0 = self.y.max(other.y);
        let x1 = (self.x + self.width).min(other.x + other.width);
        let y1 = (self.y + self.height).min(other.y + other.height);
        if x1 <= x0 || y1 <= y0 {
            return None;
        }
        Some(Self {
            x: x0,
            y: y0,
            width: x1 - x0,
            height: y1 - y0,
        })
    }

    /// Convert to `[x, y, width, height]`.
    #[must_use]
    pub fn to_array(&self) -> [f32; 4] {
        [self.x, self.y, self.width, self.height]
    }
}

/// Stacking layer separating normal flow from top-layer dialogs and popovers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum HitLayer {
    /// Normal document stacking layers.
    Normal,
    /// Top-layer modal `<dialog open>` and `[popover]` surfaces.
    TopLayer,
}

/// Single positioned text run inside an inline formatting context.
#[derive(Debug, Clone, PartialEq)]
pub struct InlineRun {
    /// Source DOM text slot index (used to resolve element font family/weight/italic).
    pub slot_index: u32,
    /// Exact normalized text slice painted for this run on its line.
    pub text: String,
    /// Horizontal offset relative to the owning `LayoutBox`'s `bounds.x`.
    pub x: f32,
    /// Vertical offset (line top) relative to the owning `LayoutBox`'s `bounds.y`.
    pub y: f32,
    /// Measured horizontal advance width in CSS pixels.
    pub width: f32,
    /// Line height in CSS pixels.
    pub height: f32,
    /// Optional inline highlight background fill color.
    pub background: Option<Color>,
    /// Inherited text foreground color.
    pub color: Option<Color>,
    /// Inherited font size in CSS pixels.
    pub font_size: f32,
    /// Inherited font weight (`100..=900`).
    pub font_weight: u16,
    /// Inherited italic/oblique flag.
    pub font_italic: bool,
    /// Inherited font stretch percentage.
    pub font_stretch: f32,
    /// Effective opacity clamped to `0.0..=1.0`.
    pub opacity: f32,
}

/// Rare visual paint effects boxed lazily onto [`LayoutBox`].
///
/// Only allocated when at least one of `background_gradient`, `box_shadow`,
/// non-zero `border_radii`, a non-identity `transform`, or `inline_runs` is present.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BoxPaintEffects {
    /// Optional `linear-gradient(...)` background fill.
    pub background_gradient: Option<LinearGradient>,
    /// Optional outer `box-shadow`.
    pub box_shadow: Option<BoxShadow>,
    /// Per-corner border radii in CSS pixels.
    pub border_radii: BorderRadii,
    /// Parsed 2D `transform` (`translate` / `scale`).
    pub transform: Transform2D,
    /// Positioned inline text runs owned by this container box.
    pub inline_runs: Vec<InlineRun>,
}

impl BoxPaintEffects {
    /// Build boxed paint effects from `style`, returning `None` when all effects are absent/default.
    #[must_use]
    pub fn from_style(style: &ComputedStyle) -> Option<Box<Self>> {
        let has_effects = style.background_gradient.is_some()
            || style.box_shadow.is_some()
            || !style.border_radii.is_zero()
            || !style.transform.is_identity();
        has_effects.then(|| {
            Box::new(Self {
                background_gradient: style.background_gradient.clone(),
                box_shadow: style.box_shadow,
                border_radii: style.border_radii,
                transform: style.transform,
                inline_runs: Vec::new(),
            })
        })
    }
}

/// Laid-out box stored in paint order inside `LayoutTree`.
#[derive(Debug, Clone, PartialEq)]
pub struct LayoutBox {
    /// Slab slot index.
    pub slot_index: u32,
    /// Slab slot generation.
    pub slot_generation: u32,
    /// Parent layout box slot index, if any.
    pub parent_slot: Option<u32>,
    /// Nearest positioned ancestor slot index (`offsetParent`), if any.
    pub offset_parent_slot: Option<u32>,
    /// Document-space border box bounds.
    pub bounds: Rect,
    /// Optional ancestor `overflow: hidden` clip rectangle.
    pub clip_rect: Option<Rect>,
    /// Stacking layer (`Normal` or `TopLayer`).
    pub layer: HitLayer,
    /// Effective stacking context `z-index`.
    pub z_index: i32,
    /// Ascending paint order assigned during tree walk.
    pub paint_order: u32,
    /// Whether `visibility` is `Visible`.
    pub visible: bool,
    /// Whether `pointer-events: none` excludes this box from hit testing.
    pub pointer_events_none: bool,
    /// Whether this box represents a raw text node (excluded from direct hit-test targeting).
    pub is_text: bool,
    /// Whether this box is `disabled` or lies inside an `inert` subtree.
    pub inert_or_disabled: bool,
    /// Whether this box holds password or `-webkit-text-security` content requiring redaction.
    pub is_sensitive: bool,
    /// Whether `position: sticky` clamped this box.
    pub is_sticky: bool,
    /// Whether `position: fixed` anchored this box to the viewport.
    pub is_fixed: bool,
    /// Optional background fill color.
    pub background: Option<Color>,
    /// Inherited text foreground color.
    pub color: Option<Color>,
    /// Optional border stroke color.
    pub border_color: Option<Color>,
    /// Uniform border stroke width in CSS pixels.
    pub border_width: f32,
    /// Uniform border corner radius in CSS pixels.
    pub border_radius: f32,
    /// Inherited font size in CSS pixels.
    pub font_size: f32,
    /// Effective opacity clamped to `0.0..=1.0`.
    pub opacity: f32,
    /// Optional boxed rare paint effects (`None` when gradient, shadow, radii, and transform are absent/default).
    pub effects: Option<Box<BoxPaintEffects>>,
}

impl LayoutBox {
    /// Return the optional `linear-gradient(...)` background fill.
    #[must_use]
    pub fn background_gradient(&self) -> Option<&LinearGradient> {
        self.effects
            .as_deref()
            .and_then(|e| e.background_gradient.as_ref())
    }

    /// Return the optional outer `box-shadow`.
    #[must_use]
    pub fn box_shadow(&self) -> Option<BoxShadow> {
        self.effects.as_deref().and_then(|e| e.box_shadow)
    }

    /// Return the per-corner border radii (zero when no paint effects are set).
    #[must_use]
    pub fn border_radii(&self) -> BorderRadii {
        self.effects
            .as_deref()
            .map_or_else(BorderRadii::default, |e| e.border_radii)
    }

    /// Return the parsed 2D `transform` (identity when no paint effects are set).
    #[must_use]
    pub fn transform(&self) -> Transform2D {
        self.effects
            .as_deref()
            .map_or_else(Transform2D::default, |e| e.transform)
    }

    /// Return positioned inline text runs owned by this container box.
    #[must_use]
    pub fn inline_runs(&self) -> &[InlineRun] {
        self.effects
            .as_deref()
            .map_or(&[], |e| e.inline_runs.as_slice())
    }

    /// Append positioned inline text runs onto this container box.
    pub(super) fn push_inline_runs(&mut self, runs: Vec<InlineRun>) {
        if runs.is_empty() {
            return;
        }
        let effects = self
            .effects
            .get_or_insert_with(|| Box::new(BoxPaintEffects::default()));
        effects.inline_runs.extend(runs);
    }
}

/// Result of a stacking-context hit test at a document coordinate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HitTestOutcome {
    /// Hit landed on a live, interactive box.
    Hit {
        /// Slot index of the hit box.
        slot_index: u32,
    },
    /// Hit landed on an `inert` or `disabled` box, blocking click-through.
    BlockedByInert {
        /// Slot index of the blocking inert or disabled box.
        slot_index: u32,
    },
    /// No visible, pointer-event-eligible box covered the point.
    Miss,
}

/// Computed layout tree sorted in paint order.
#[derive(Debug, Clone, Default)]
pub struct LayoutTree {
    viewport: Viewport,
    boxes: Vec<LayoutBox>,
    by_slot: Vec<u32>,
}

impl LayoutTree {
    pub(super) fn new(viewport: Viewport, boxes: Vec<LayoutBox>, slot_capacity: usize) -> Self {
        let max_slot = boxes
            .iter()
            .map(|b| b.slot_index as usize)
            .max()
            .map_or(0, |m| m.saturating_add(1));
        let len = slot_capacity.max(max_slot);
        let mut by_slot = vec![ABSENT_BOX_INDEX; len];
        for (idx, b) in boxes.iter().enumerate() {
            if let Ok(box_idx) = u32::try_from(idx)
                && box_idx != ABSENT_BOX_INDEX
                && let Some(entry) = by_slot.get_mut(b.slot_index as usize)
            {
                *entry = box_idx;
            }
        }
        Self {
            viewport,
            boxes,
            by_slot,
        }
    }

    /// Return the viewport used to compute this layout tree.
    #[must_use]
    pub fn viewport(&self) -> Viewport {
        self.viewport
    }

    /// Return all laid-out boxes in ascending paint order.
    #[must_use]
    pub fn boxes(&self) -> &[LayoutBox] {
        &self.boxes
    }

    /// Return the `LayoutBox` for `slot_index` if rendered.
    #[must_use]
    pub fn get(&self, slot_index: u32) -> Option<&LayoutBox> {
        let &box_idx = self.by_slot.get(slot_index as usize)?;
        if box_idx == ABSENT_BOX_INDEX {
            return None;
        }
        self.boxes.get(box_idx as usize)
    }

    /// Return the `LayoutBox` for `slot_index` if rendered.
    #[must_use]
    pub fn box_for_slot(&self, slot_index: u32) -> Option<&LayoutBox> {
        self.get(slot_index)
    }

    /// Return `[x, y, width, height]` bounds for `slot_index` if present in the layout tree.
    #[must_use]
    pub fn bounds(&self, slot_index: u32) -> Option<[f32; 4]> {
        self.get(slot_index).map(|b| b.bounds.to_array())
    }

    /// Return `true` when `slot_index` is laid out and `visible`.
    #[must_use]
    pub fn is_rendered(&self, slot_index: u32) -> bool {
        self.get(slot_index).is_some_and(|b| b.visible)
    }

    /// Hit-test `(x, y)` in reverse paint order (`TopLayer` > `Normal`, `z_index` desc, `paint_order` desc).
    #[must_use]
    pub fn hit_test_point(&self, x: f32, y: f32) -> HitTestOutcome {
        for b in self.boxes.iter().rev() {
            if !b.visible || b.pointer_events_none || b.is_text {
                continue;
            }
            if let Some(clip) = b.clip_rect
                && !clip.contains(x, y)
            {
                continue;
            }
            if b.bounds.contains(x, y) {
                if b.inert_or_disabled {
                    return HitTestOutcome::BlockedByInert {
                        slot_index: b.slot_index,
                    };
                }
                return HitTestOutcome::Hit {
                    slot_index: b.slot_index,
                };
            }
        }
        HitTestOutcome::Miss
    }

    /// Emit bounded `WireGeometryScrollDelta` entries for the current viewport scroll state.
    #[must_use]
    pub fn geometry_scroll_deltas(
        &self,
        scroll_x: f32,
        scroll_y: f32,
    ) -> Vec<WireGeometryScrollDelta> {
        self.boxes
            .iter()
            .take(MAX_NODES_PER_PATCH)
            .map(|b| WireGeometryScrollDelta {
                slot_index: b.slot_index,
                slot_generation: b.slot_generation,
                scroll_x,
                scroll_y,
                bounds: b.bounds.to_array(),
            })
            .collect()
    }

    /// Render the visible viewport into an RGBA8 buffer capped at `(max_width, max_height)`.
    ///
    /// Sensitive boxes (`input[type=password]` and `-webkit-text-security`) are
    /// overwritten with opaque `[0x18, 0x18, 0x18, 0xFF]`.
    #[must_use]
    pub fn render_rgba(&self, max_width: u32, max_height: u32) -> (u32, u32, Vec<u8>) {
        render_boxes_rgba(&self.boxes, self.viewport, max_width, max_height)
    }
}
