//! Host-owned authoritative `FrameTree` mapping `frame_id -> FrameEntry`.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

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

    /// Attach a child frame while enforcing strict cross-origin process isolation.
    ///
    /// Requires `child.parent_frame_id` to reference an existing frame in the same
    /// tab and rejects duplicate frame IDs, self-parenting, or cross-origin children
    /// sharing `renderer_pid` with their parent.
    pub fn attach_child_frame(
        &mut self,
        frame_id: u64,
        child: FrameEntry,
    ) -> Result<(), HostError> {
        let parent_id = child.parent_frame_id.ok_or_else(|| {
            HostError::InvalidParams("child frame requires parent_frame_id".to_owned())
        })?;
        if parent_id == frame_id {
            return Err(HostError::InvalidParams(format!(
                "frame {frame_id} cannot be its own parent"
            )));
        }
        if self.frames.contains_key(&frame_id) {
            return Err(HostError::InvalidParams(format!(
                "frame {frame_id} already exists"
            )));
        }
        let parent = self
            .frames
            .get(&parent_id)
            .ok_or(HostError::UnknownFrame(parent_id))?;
        if child.tab_id != parent.tab_id {
            return Err(HostError::InvalidParams(format!(
                "child frame {frame_id} tab {} does not match parent {parent_id} tab {}",
                child.tab_id, parent.tab_id
            )));
        }

        if child.origin_id != parent.origin_id && child.renderer_pid == parent.renderer_pid {
            return Err(HostError::SiteIsolationViolation(format!(
                "cross-origin child frame {frame_id} (origin {}) shares renderer pid {} with parent {parent_id} (origin {})",
                child.origin_id, child.renderer_pid, parent.origin_id
            )));
        }

        self.frames.insert(frame_id, child);
        Ok(())
    }

    /// Swap the root frame of `tab_id` to a new renderer process and origin atomically.
    ///
    /// Preserves `tab_id` and `frame_id`, clears `surface_id`, increments
    /// `document_epoch`, and returns the updated epoch.
    pub fn swap_root_for_navigation(
        &mut self,
        tab_id: u64,
        new_renderer_pid: u32,
        new_origin_id: u64,
    ) -> Result<u64, HostError> {
        let mut root_id = None;
        for (&frame_id, entry) in &self.frames {
            if entry.tab_id == tab_id && entry.parent_frame_id.is_none() {
                if root_id.is_some() {
                    return Err(HostError::InvalidParams(format!(
                        "tab {tab_id} has multiple root frames"
                    )));
                }
                root_id = Some(frame_id);
            }
        }
        let root_id = root_id.ok_or(HostError::UnknownTab(tab_id))?;
        let entry = self
            .frames
            .get_mut(&root_id)
            .ok_or(HostError::UnknownFrame(root_id))?;

        entry.renderer_pid = new_renderer_pid;
        entry.origin_id = new_origin_id;
        entry.surface_id = None;
        entry.document_epoch = entry.document_epoch.saturating_add(1);
        Ok(entry.document_epoch)
    }

    /// Return `root_frame_id` and all descendant frame IDs using cycle-safe BFS.
    #[must_use]
    pub fn subtree_frame_ids(&self, root_frame_id: u64) -> Vec<u64> {
        if !self.frames.contains_key(&root_frame_id) {
            return Vec::new();
        }

        let mut visited = BTreeSet::new();
        let mut queue = VecDeque::new();
        let mut result = Vec::new();

        visited.insert(root_frame_id);
        queue.push_back(root_frame_id);

        while let Some(current) = queue.pop_front() {
            result.push(current);
            for (&candidate_id, entry) in &self.frames {
                if entry.parent_frame_id == Some(current) && visited.insert(candidate_id) {
                    queue.push_back(candidate_id);
                }
            }
        }

        result
    }

    /// Return `root_frame_id` and descendant frame IDs using cycle-safe BFS bounded
    /// by `max_depth` (0 = root only) and `max_frames` total entries.
    #[must_use]
    pub fn subtree_frame_ids_bounded(
        &self,
        root_frame_id: u64,
        max_depth: usize,
        max_frames: usize,
    ) -> Vec<u64> {
        if max_frames == 0 || !self.frames.contains_key(&root_frame_id) {
            return Vec::new();
        }
        let mut visited = BTreeSet::new();
        let mut queue = VecDeque::new();
        let mut result = Vec::new();
        visited.insert(root_frame_id);
        queue.push_back((root_frame_id, 0usize));

        while let Some((current, depth)) = queue.pop_front() {
            if result.len() >= max_frames {
                break;
            }
            result.push(current);
            if depth >= max_depth {
                continue;
            }
            for (&candidate_id, entry) in &self.frames {
                if entry.parent_frame_id == Some(current) && visited.insert(candidate_id) {
                    queue.push_back((candidate_id, depth.saturating_add(1)));
                }
            }
        }
        result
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

    #[test]
    fn subtree_frame_ids_bounded_enforces_depth_and_cap() {
        let mut tree = FrameTree::default();
        tree.upsert(1, sample_entry());
        for id in 2..=7 {
            let mut child = sample_entry();
            child.parent_frame_id = Some(id - 1);
            tree.upsert(id, child);
        }
        assert_eq!(tree.subtree_frame_ids_bounded(1, 0, 16), vec![1]);
        assert_eq!(tree.subtree_frame_ids_bounded(1, 2, 16), vec![1, 2, 3]);
        assert_eq!(tree.subtree_frame_ids_bounded(1, 10, 4), vec![1, 2, 3, 4]);
    }
}
