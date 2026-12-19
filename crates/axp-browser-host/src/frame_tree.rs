//! Host-owned authoritative `FrameTree` mapping `frame_id -> FrameEntry`.

use std::collections::BTreeMap;

use crate::error::HostError;

/// Axis-aligned floating-point rectangle in CSS pixel coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RectF32 {
    /// Left coordinate.
    pub x: f32,
    /// Top coordinate.
    pub y: f32,
    /// Rectangle width.
    pub width: f32,
    /// Rectangle height.
    pub height: f32,
}

/// Authoritative host metadata for one live main frame or out-of-process iframe.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameEntry {
    /// Owning tab identifier.
    pub tab_id: u64,
    /// Parent frame identifier, or `None` for the root frame of a tab.
    pub parent_frame_id: Option<u64>,
    /// Sandboxed renderer process ID hosting this frame.
    pub renderer_pid: u32,
    /// Monotonic origin identifier bound to this frame's committed origin.
    pub origin_id: u64,
    /// Monotonic document epoch bumped on commit, replacement, or BFCache restore.
    pub document_epoch: u64,
    /// Attached compositor surface identifier when visible.
    pub surface_id: Option<u64>,
    /// Parent clip rectangle in parent frame coordinates.
    pub parent_clip_rect: RectF32,
    /// 2D affine transform `[a, b, c, d, e, f]`.
    pub transform_2d: [f32; 6],
    /// Stacking order relative to sibling frames.
    pub z_order: i32,
    /// Whether this frame participates in hit testing and presentation.
    pub visible: bool,
}

/// Authoritative host-owned frame tree with deterministic `frame_id` ordering.
#[derive(Debug, Default)]
pub struct FrameTree {
    frames: BTreeMap<u64, FrameEntry>,
}

impl FrameTree {
    /// Insert or replace a frame entry under `frame_id`.
    pub fn upsert(&mut self, frame_id: u64, entry: FrameEntry) -> Option<FrameEntry> {
        self.frames.insert(frame_id, entry)
    }

    /// Look up a frame entry by `frame_id`.
    #[must_use]
    pub fn get(&self, frame_id: u64) -> Option<&FrameEntry> {
        self.frames.get(&frame_id)
    }

    /// Atomically increment `document_epoch` on navigation commit or BFCache restore.
    pub fn bump_document_epoch(&mut self, frame_id: u64) -> Result<u64, HostError> {
        let entry = self
            .frames
            .get_mut(&frame_id)
            .ok_or(HostError::UnknownFrame(frame_id))?;
        entry.document_epoch = entry.document_epoch.saturating_add(1);
        Ok(entry.document_epoch)
    }

    /// Remove `frame_id` from the tree.
    pub fn remove(&mut self, frame_id: u64) -> Option<FrameEntry> {
        self.frames.remove(&frame_id)
    }

    /// Number of live frames tracked in the tree.
    #[must_use]
    pub fn len(&self) -> usize {
        self.frames.len()
    }

    /// Return true when no frames are registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_entry() -> FrameEntry {
        FrameEntry {
            tab_id: 1,
            parent_frame_id: None,
            renderer_pid: 4242,
            origin_id: 7,
            document_epoch: 1,
            surface_id: None,
            parent_clip_rect: RectF32 {
                x: 0.0,
                y: 0.0,
                width: 1280.0,
                height: 720.0,
            },
            transform_2d: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
            z_order: 0,
            visible: true,
        }
    }

    #[test]
    fn upsert_and_bump_epoch() -> Result<(), HostError> {
        let mut tree = FrameTree::default();
        tree.upsert(1, sample_entry());
        assert_eq!(tree.len(), 1);
        assert_eq!(tree.bump_document_epoch(1)?, 2);
        assert_eq!(
            tree.bump_document_epoch(99),
            Err(HostError::UnknownFrame(99))
        );
        Ok(())
    }
}
