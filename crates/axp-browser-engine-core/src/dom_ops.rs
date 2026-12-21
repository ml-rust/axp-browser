//! Read, ancestor-traversal, shadow-root, and text-extraction helpers for [`SlabDom`].

use crate::dom::{NO_NODE, NodeKind, ShadowMode, SlabDom};

impl SlabDom {
    /// Return the value of attribute `name` on `slot_index`.
    #[must_use]
    pub fn attr(&self, slot_index: u32, name: &str) -> Option<&str> {
        self.get(slot_index)?.attr(name)
    }

    /// Update the live control value of `slot_index`.
    pub fn set_value(&mut self, slot_index: u32, value: String) -> bool {
        if let Some(slot) = self.get_mut(slot_index) {
            slot.value = Some(value);
            return true;
        }
        false
    }

    /// Walk up the parent chain looking for the nearest element with attribute `name`.
    #[must_use]
    pub fn ancestor_with_attr(&self, start: u32, name: &str) -> Option<u32> {
        let mut current = start;
        let mut hops = 0usize;
        while current != NO_NODE && hops < 512 {
            let slot = self.get(current)?;
            if slot.attr(name).is_some() {
                return Some(current);
            }
            current = slot.parent;
            hops = hops.saturating_add(1);
        }
        None
    }

    /// Walk up the parent chain looking for the nearest element with `tag`.
    #[must_use]
    pub fn ancestor_with_tag(&self, start: u32, tag: &str) -> Option<u32> {
        let mut current = start;
        let mut hops = 0usize;
        while current != NO_NODE && hops < 512 {
            let slot = self.get(current)?;
            if slot.tag().is_some_and(|t| t.eq_ignore_ascii_case(tag)) {
                return Some(current);
            }
            current = slot.parent;
            hops = hops.saturating_add(1);
        }
        None
    }

    /// Attach a shadow root with `mode` to `host_slot`.
    ///
    /// Returns `None` for the document root, non-element slots, or hosts that already
    /// have an attached shadow root.
    pub fn attach_shadow(&mut self, host_slot: u32, mode: ShadowMode) -> Option<u32> {
        if host_slot == self.document_slot() {
            return None;
        }
        let host = self.get(host_slot)?;
        if !matches!(host.kind, NodeKind::Element { .. }) || host.shadow_root.is_some() {
            return None;
        }
        let root_slot = self.alloc_slot(NodeKind::ShadowRoot(mode), Vec::new());
        if let Some(root) = self.get_mut(root_slot) {
            root.shadow_host = Some(host_slot);
        }
        if let Some(host_mut) = self.get_mut(host_slot) {
            host_mut.shadow_root = Some(root_slot);
        }
        Some(root_slot)
    }

    /// Return the attached shadow root slot and mode for `host_slot`, if any.
    #[must_use]
    pub fn shadow_root(&self, host_slot: u32) -> Option<(u32, ShadowMode)> {
        let host = self.get(host_slot)?;
        let root_idx = host.shadow_root?;
        let root = self.get(root_idx)?;
        match root.kind {
            NodeKind::ShadowRoot(mode) => Some((root_idx, mode)),
            _ => None,
        }
    }

    /// Return `true` if `slot` is a closed shadow root or lies inside one.
    #[must_use]
    pub fn is_inside_closed_shadow(&self, slot: u32) -> bool {
        const MAX_PARENT_HOPS: usize = 512;
        let mut current = slot;
        let mut hops = 0usize;
        while current != NO_NODE {
            if hops >= MAX_PARENT_HOPS {
                return true;
            }
            let Some(node) = self.get(current) else {
                return false;
            };
            if matches!(node.kind, NodeKind::ShadowRoot(ShadowMode::Closed)) {
                return true;
            }
            current = node.parent;
            hops = hops.saturating_add(1);
        }
        false
    }

    /// Collect concatenated descendant text content for `slot_index`.
    #[must_use]
    pub fn text_content(&self, slot_index: u32) -> String {
        let mut out = String::new();
        let mut stack = vec![slot_index];
        let mut visited = 0usize;
        while let Some(idx) = stack.pop() {
            if visited >= 65_536 {
                break;
            }
            let Some(slot) = self.get(idx) else {
                continue;
            };
            visited = visited.saturating_add(1);
            match &slot.kind {
                NodeKind::Text(text) => out.push_str(text),
                NodeKind::Element { .. } | NodeKind::Document | NodeKind::ShadowRoot(_) => {
                    for &child in slot.children.iter().rev() {
                        stack.push(child);
                    }
                }
                NodeKind::Comment(_) => {}
            }
        }
        out
    }
}
