//! CSSOM View Module layout geometry queries backed by [`LayoutTree`].

use std::collections::{HashMap, HashSet};

use super::taffy_bridge::finite_or;
use super::tree::{LayoutTree, Rect};

/// Maximum descendant traversal depth when computing scroll extents.
const MAX_SCROLL_DEPTH: usize = 256;

/// Element `offset*` metrics relative to its nearest positioned ancestor (`offsetParent`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct OffsetMetrics {
    /// Vertical distance from `offsetParent`'s padding edge in CSS pixels.
    pub offset_top: f32,
    /// Horizontal distance from `offsetParent`'s padding edge in CSS pixels.
    pub offset_left: f32,
    /// Border-box width in CSS pixels.
    pub offset_width: f32,
    /// Border-box height in CSS pixels.
    pub offset_height: f32,
    /// Slot index of the nearest positioned ancestor, if any.
    pub offset_parent_slot: Option<u32>,
}

/// Element `client*` metrics describing the border width and inner padding-box dimensions.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ClientMetrics {
    /// Top border thickness in CSS pixels.
    pub client_top: f32,
    /// Left border thickness in CSS pixels.
    pub client_left: f32,
    /// Inner width excluding borders in CSS pixels.
    pub client_width: f32,
    /// Inner height excluding borders in CSS pixels.
    pub client_height: f32,
}

/// Element `scroll*` metrics describing the scrollable content dimensions.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ScrollMetrics {
    /// Scrollable width in CSS pixels (at least `client_width`).
    pub scroll_width: f32,
    /// Scrollable height in CSS pixels (at least `client_height`).
    pub scroll_height: f32,
}

impl LayoutTree {
    /// Return the viewport-relative border-box rectangle (`getBoundingClientRect`) for `slot`.
    #[must_use]
    pub fn bounding_client_rect(&self, slot: u32, scroll_x: f32, scroll_y: f32) -> Option<Rect> {
        let b = self.get(slot)?;
        let sx = finite_or(scroll_x, 0.0);
        let sy = finite_or(scroll_y, 0.0);
        Some(Rect {
            x: b.bounds.x - sx,
            y: b.bounds.y - sy,
            width: b.bounds.width,
            height: b.bounds.height,
        })
    }

    /// Return `offsetTop`, `offsetLeft`, `offsetWidth`, `offsetHeight`, and `offsetParent` for `slot`.
    #[must_use]
    pub fn offset_metrics(&self, slot: u32) -> Option<OffsetMetrics> {
        let b = self.get(slot)?;
        let (offset_left, offset_top) = if let Some(parent_slot) = b.offset_parent_slot
            && let Some(op) = self.get(parent_slot)
        {
            let op_bw = finite_or(op.border_width, 0.0).max(0.0);
            (
                b.bounds.x - (op.bounds.x + op_bw),
                b.bounds.y - (op.bounds.y + op_bw),
            )
        } else {
            (b.bounds.x, b.bounds.y)
        };
        Some(OffsetMetrics {
            offset_top,
            offset_left,
            offset_width: b.bounds.width,
            offset_height: b.bounds.height,
            offset_parent_slot: b.offset_parent_slot,
        })
    }

    /// Return `clientTop`, `clientLeft`, `clientWidth`, and `clientHeight` for `slot`.
    #[must_use]
    pub fn client_metrics(&self, slot: u32) -> Option<ClientMetrics> {
        let b = self.get(slot)?;
        let bw = finite_or(b.border_width, 0.0).max(0.0);
        Some(ClientMetrics {
            client_top: bw,
            client_left: bw,
            client_width: (b.bounds.width - 2.0 * bw).max(0.0),
            client_height: (b.bounds.height - 2.0 * bw).max(0.0),
        })
    }

    /// Return `scrollWidth` and `scrollHeight` for `slot`, accounting for overflowing descendants.
    #[must_use]
    pub fn scroll_metrics(&self, slot: u32) -> Option<ScrollMetrics> {
        let b = self.get(slot)?;
        let bw = finite_or(b.border_width, 0.0).max(0.0);
        let origin_x = b.bounds.x + bw;
        let origin_y = b.bounds.y + bw;
        let mut max_w = (b.bounds.width - 2.0 * bw).max(0.0);
        let mut max_h = (b.bounds.height - 2.0 * bw).max(0.0);

        let mut children_by_parent: HashMap<u32, Vec<usize>> = HashMap::new();
        for (idx, item) in self.boxes().iter().enumerate() {
            if let Some(parent) = item.parent_slot {
                children_by_parent.entry(parent).or_default().push(idx);
            }
        }

        let mut stack: Vec<(u32, usize)> = vec![(slot, 0)];
        let mut visited: HashSet<u32> = HashSet::new();
        visited.insert(slot);

        while let Some((curr, depth)) = stack.pop() {
            if depth >= MAX_SCROLL_DEPTH {
                continue;
            }
            let Some(children) = children_by_parent.get(&curr) else {
                continue;
            };
            for &child_idx in children {
                let child = &self.boxes()[child_idx];
                if !visited.insert(child.slot_index) {
                    continue;
                }
                let right = child.bounds.x + child.bounds.width - origin_x;
                let bottom = child.bounds.y + child.bounds.height - origin_y;
                if right.is_finite() && right > max_w {
                    max_w = right;
                }
                if bottom.is_finite() && bottom > max_h {
                    max_h = bottom;
                }
                stack.push((child.slot_index, depth + 1));
            }
        }

        Some(ScrollMetrics {
            scroll_width: max_w,
            scroll_height: max_h,
        })
    }

    /// Return the topmost visible element slot at `(x, y)` in document coordinates.
    #[must_use]
    pub fn element_from_point(&self, x: f32, y: f32) -> Option<u32> {
        self.boxes().iter().rev().find_map(|b| {
            if !b.visible || b.pointer_events_none || b.is_text {
                return None;
            }
            if let Some(clip) = b.clip_rect
                && !clip.contains(x, y)
            {
                return None;
            }
            b.bounds.contains(x, y).then_some(b.slot_index)
        })
    }

    /// Return all visible element slots at `(x, y)` ordered from topmost to bottommost.
    #[must_use]
    pub fn elements_from_point(&self, x: f32, y: f32) -> Vec<u32> {
        self.boxes()
            .iter()
            .rev()
            .filter_map(|b| {
                if !b.visible || b.pointer_events_none || b.is_text {
                    return None;
                }
                if let Some(clip) = b.clip_rect
                    && !clip.contains(x, y)
                {
                    return None;
                }
                b.bounds.contains(x, y).then_some(b.slot_index)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use crate::css::compute_styles;
    use crate::dom::parse_html_chunked;
    use crate::layout::{Viewport, compute_layout};

    fn find_slot_by_id(dom: &crate::dom::SlabDom, id: &str) -> u32 {
        (0..dom.len() as u32)
            .find(|&idx| dom.get(idx).and_then(|s| s.attr("id")) == Some(id))
            .expect("slot with id")
    }

    #[test]
    fn bounding_offset_client_and_scroll_metrics() {
        let html = r#"<!doctype html><html><body style="margin:0;padding:0;">
            <div id="parent" style="position:relative;left:20px;top:10px;width:200px;height:100px;border:4px solid #000;">
                <div id="child" style="position:absolute;left:30px;top:15px;width:260px;height:180px;"></div>
            </div>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let layout = compute_layout(&dom, &styles, Viewport::default());

        let parent = find_slot_by_id(&dom, "parent");
        let child = find_slot_by_id(&dom, "child");

        let bcr = layout
            .bounding_client_rect(parent, 5.0, 3.0)
            .expect("parent bcr");
        assert_eq!(bcr.x, 15.0);
        assert_eq!(bcr.y, 7.0);
        assert_eq!(bcr.width, 200.0);
        assert_eq!(bcr.height, 100.0);

        let cm = layout.client_metrics(parent).expect("parent client");
        assert_eq!(cm.client_top, 4.0);
        assert_eq!(cm.client_left, 4.0);
        assert_eq!(cm.client_width, 192.0);
        assert_eq!(cm.client_height, 92.0);

        let om = layout.offset_metrics(child).expect("child offset");
        assert_eq!(om.offset_parent_slot, Some(parent));
        assert_eq!(om.offset_width, 260.0);
        assert_eq!(om.offset_height, 180.0);

        let sm = layout.scroll_metrics(parent).expect("parent scroll");
        assert!(sm.scroll_width >= 260.0);
        assert!(sm.scroll_height >= 180.0);
    }

    #[test]
    fn element_and_elements_from_point_respect_stacking_and_pointer_events() {
        let html = r#"<!doctype html><html><body style="margin:0;">
            <div id="low" style="position:absolute;left:0;top:0;width:100px;height:100px;z-index:1;"></div>
            <div id="high" style="position:absolute;left:0;top:0;width:100px;height:100px;z-index:5;"></div>
            <div id="pass" style="position:absolute;left:0;top:0;width:100px;height:100px;z-index:10;pointer-events:none;"></div>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let layout = compute_layout(&dom, &styles, Viewport::default());

        let low = find_slot_by_id(&dom, "low");
        let high = find_slot_by_id(&dom, "high");
        let pass = find_slot_by_id(&dom, "pass");

        assert_eq!(layout.element_from_point(10.0, 10.0), Some(high));
        let stack = layout.elements_from_point(10.0, 10.0);
        let high_pos = stack
            .iter()
            .position(|&s| s == high)
            .expect("high in stack");
        let low_pos = stack.iter().position(|&s| s == low).expect("low in stack");
        assert!(high_pos < low_pos);
        assert!(!stack.contains(&pass));
        assert_eq!(layout.element_from_point(5000.0, 5000.0), None);
    }
}
