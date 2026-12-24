//! Engine-owned frame tree tracking parent, ordered children, names, and document metadata.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::js::NESTED_DOC_ID_BASE;
use crate::js::dom_bridge_doc::origin_from_url_str;

/// Metadata for a single browsing context (top-level or nested `<iframe>`) in [`EngineFrameTree`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameTreeNode {
    /// Engine-assigned unique frame identifier.
    pub frame_id: u64,
    /// Document identifier (`None` = root document, `Some(id)` = child iframe document).
    pub doc_id: Option<u32>,
    /// Parent frame identifier (`None` for the root frame).
    pub parent: Option<u64>,
    /// Element slot index of the owning `<iframe>` in its parent document (`None` for root).
    pub iframe_slot: Option<u32>,
    /// Ordered child frame identifiers in attachment order.
    pub children: Vec<u64>,
    /// Frame browsing context name (`window.name` / `iframe[name]`).
    pub name: String,
    /// Current document URL.
    pub url: String,
    /// Serialized origin string for the current document.
    pub origin: String,
    /// Whether the document has an opaque origin (for example sandboxed without `allow-same-origin`).
    pub opaque_origin: bool,
    /// Whether script execution is permitted in this frame.
    pub allow_scripts: bool,
    /// Monotonic navigation epoch incremented on every [`EngineFrameTree::update_navigation`].
    pub epoch: u64,
    /// Whether this frame has been removed / closed.
    pub closed: bool,
    /// Content-box viewport `(width, height)` in CSS pixels for this frame.
    pub viewport_size: (u32, u32),
    /// Referrer URL filtered through the parent document's referrer policy.
    pub referrer: String,
    /// `true` when this browsing context is hosted in a separate OS renderer process (OOPIF).
    pub remote_process: bool,
}

/// Serializable structural snapshot of a frame's position in [`EngineFrameTree`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrameTreeSnapshot {
    /// Identifier of the frame described by this snapshot.
    pub frame_id: u64,
    /// Parent frame identifier (`None` for the root frame).
    pub parent: Option<u64>,
    /// Top-level (root) frame identifier.
    pub top: u64,
    /// Ordered `(child_frame_id, child_name)` entries.
    pub children: Vec<(u64, String)>,
    /// Whether this frame has been removed / closed.
    pub closed: bool,
}

/// Engine-owned tree of frames for a single top-level page, independent of any JS `Vm`.
#[derive(Debug, Clone)]
pub struct EngineFrameTree {
    root_frame_id: u64,
    next_frame_id: u64,
    nodes: HashMap<u64, FrameTreeNode>,
    by_doc_id: HashMap<Option<u32>, u64>,
    by_parent_slot: HashMap<(Option<u32>, u32), u64>,
    next_nested_doc_id: u32,
}

impl Default for EngineFrameTree {
    fn default() -> Self {
        Self::new(0, "")
    }
}

impl EngineFrameTree {
    /// Create a new frame tree rooted at `root_frame_id` with initial `url`.
    #[must_use]
    pub fn new(root_frame_id: u64, url: &str) -> Self {
        let origin = origin_from_url_str((!url.is_empty()).then_some(url));
        let root = FrameTreeNode {
            frame_id: root_frame_id,
            doc_id: None,
            parent: None,
            iframe_slot: None,
            children: Vec::new(),
            name: String::new(),
            url: url.to_owned(),
            origin,
            opaque_origin: false,
            allow_scripts: true,
            epoch: 1,
            closed: false,
            viewport_size: (1280, 720),
            referrer: String::new(),
            remote_process: false,
        };
        let mut nodes = HashMap::new();
        nodes.insert(root_frame_id, root);
        let mut by_doc_id = HashMap::new();
        by_doc_id.insert(None, root_frame_id);
        Self {
            root_frame_id,
            next_frame_id: root_frame_id.wrapping_add(1),
            nodes,
            by_doc_id,
            by_parent_slot: HashMap::new(),
            next_nested_doc_id: 0,
        }
    }

    /// Return the root frame identifier.
    #[must_use]
    pub fn root_frame_id(&self) -> u64 {
        self.root_frame_id
    }

    /// Resolve or attach a child frame for `(parent_doc_id, iframe_slot)` and return `(frame_id, doc_id)`.
    pub fn resolve_or_attach_child(
        &mut self,
        parent_doc_id: Option<u32>,
        iframe_slot: u32,
        name: &str,
    ) -> (u64, u32) {
        if let Some(&existing_frame_id) = self.by_parent_slot.get(&(parent_doc_id, iframe_slot))
            && let Some(node) = self.nodes.get(&existing_frame_id)
        {
            return (existing_frame_id, node.doc_id.unwrap_or(iframe_slot));
        }

        let doc_id = if parent_doc_id.is_none() {
            iframe_slot
        } else {
            let next = NESTED_DOC_ID_BASE.wrapping_add(self.next_nested_doc_id);
            self.next_nested_doc_id = self.next_nested_doc_id.wrapping_add(1);
            next
        };

        let frame_id = self.alloc_frame_id();
        let parent_frame_id = self.by_doc_id.get(&parent_doc_id).copied();
        let node = FrameTreeNode {
            frame_id,
            doc_id: Some(doc_id),
            parent: parent_frame_id,
            iframe_slot: Some(iframe_slot),
            children: Vec::new(),
            name: name.to_owned(),
            url: "about:blank".to_owned(),
            origin: String::new(),
            opaque_origin: false,
            allow_scripts: true,
            epoch: 1,
            closed: false,
            viewport_size: (300, 150),
            referrer: String::new(),
            remote_process: false,
        };
        self.nodes.insert(frame_id, node);
        self.by_doc_id.insert(Some(doc_id), frame_id);
        self.by_parent_slot
            .insert((parent_doc_id, iframe_slot), frame_id);
        if let Some(pid) = parent_frame_id
            && let Some(parent_node) = self.nodes.get_mut(&pid)
            && !parent_node.children.contains(&frame_id)
        {
            parent_node.children.push(frame_id);
        }
        // Keep sibling frames ordered by DOM slot so `frames[i]` matches document order
        // even when cross-origin subresources finish downloading out of order.
        if let Some(pid) = parent_frame_id
            && let Some(mut parent_node) = self.nodes.remove(&pid)
        {
            parent_node.children.sort_by_key(|&cid| {
                self.nodes
                    .get(&cid)
                    .and_then(|n| n.iframe_slot)
                    .unwrap_or(u32::MAX)
            });
            self.nodes.insert(pid, parent_node);
        }
        (frame_id, doc_id)
    }

    /// Attach or reuse a child frame directly under `parent_frame_id` (including remote parents)
    /// and return `(child_frame_id, local_doc_id)`.
    pub(crate) fn attach_child_under_frame(
        &mut self,
        parent_frame_id: u64,
        iframe_slot: u32,
        name: &str,
    ) -> (u64, u32) {
        if let Some(existing) = self.nodes.get(&parent_frame_id).and_then(|p| {
            p.children.iter().copied().find(|&cid| {
                self.nodes
                    .get(&cid)
                    .is_some_and(|c| c.iframe_slot == Some(iframe_slot))
            })
        }) && let Some(node) = self.nodes.get(&existing)
        {
            return (existing, node.doc_id.unwrap_or(iframe_slot));
        }
        let doc_id = NESTED_DOC_ID_BASE.wrapping_add(self.next_nested_doc_id);
        self.next_nested_doc_id = self.next_nested_doc_id.wrapping_add(1);
        let frame_id = self.alloc_frame_id();
        let node = FrameTreeNode {
            frame_id,
            doc_id: Some(doc_id),
            parent: Some(parent_frame_id),
            iframe_slot: Some(iframe_slot),
            children: Vec::new(),
            name: name.to_owned(),
            url: "about:blank".to_owned(),
            origin: String::new(),
            opaque_origin: false,
            allow_scripts: true,
            epoch: 1,
            closed: false,
            viewport_size: (300, 150),
            referrer: String::new(),
            remote_process: false,
        };
        self.nodes.insert(frame_id, node);
        if let Some(mut parent_node) = self.nodes.remove(&parent_frame_id) {
            if !parent_node.children.contains(&frame_id) {
                parent_node.children.push(frame_id);
            }
            parent_node.children.sort_by_key(|&cid| {
                self.nodes
                    .get(&cid)
                    .and_then(|n| n.iframe_slot)
                    .unwrap_or(u32::MAX)
            });
            self.nodes.insert(parent_frame_id, parent_node);
        }
        (frame_id, doc_id)
    }

    /// Attach or update a remote out-of-process child `<iframe>` in the parent's frame tree.
    pub(crate) fn attach_remote_child_frame(
        &mut self,
        parent_frame_id: u64,
        child_frame_id: u64,
        iframe_slot: u32,
        name: &str,
        url: &str,
        origin: &str,
    ) {
        let prev = self.nodes.get(&child_frame_id);
        let next_epoch = prev.map_or(1, |n| n.epoch.wrapping_add(1));
        let node = FrameTreeNode {
            frame_id: child_frame_id,
            doc_id: None,
            parent: Some(parent_frame_id),
            iframe_slot: Some(iframe_slot),
            children: Vec::new(),
            name: name.to_owned(),
            url: url.to_owned(),
            origin: origin.to_owned(),
            opaque_origin: origin == "null",
            allow_scripts: true,
            epoch: next_epoch,
            closed: false,
            viewport_size: (300, 150),
            referrer: String::new(),
            remote_process: true,
        };
        self.nodes.insert(child_frame_id, node);
        self.by_parent_slot
            .insert((None, iframe_slot), child_frame_id);
        if let Some(mut parent_node) = self.nodes.remove(&parent_frame_id) {
            if !parent_node.children.contains(&child_frame_id) {
                parent_node.children.push(child_frame_id);
            }
            parent_node.children.sort_by_key(|&cid| {
                self.nodes
                    .get(&cid)
                    .and_then(|n| n.iframe_slot)
                    .unwrap_or(u32::MAX)
            });
            self.nodes.insert(parent_frame_id, parent_node);
        }
    }

    /// Build a frame tree for a child site renderer process hosting an OOPIF document.
    #[must_use]
    pub(crate) fn new_remote_child(
        child_frame_id: u64,
        parent_frame_id: u64,
        top_frame_id: u64,
        parent_length: u32,
        url: &str,
        viewport_size: (u32, u32),
        referrer: &str,
    ) -> Self {
        let origin = origin_from_url_str((!url.is_empty()).then_some(url));
        let mut nodes = HashMap::new();
        let mut by_doc_id = HashMap::new();
        let mut top_children = Vec::new();
        if top_frame_id != parent_frame_id {
            top_children.push(parent_frame_id);
        }
        let mut parent_children = Vec::with_capacity(parent_length.max(1) as usize);
        parent_children.push(child_frame_id);
        for idx in 1..parent_length {
            let sibling_id = u64::MAX - u64::from(idx);
            if sibling_id != child_frame_id
                && sibling_id != parent_frame_id
                && sibling_id != top_frame_id
            {
                parent_children.push(sibling_id);
                nodes.insert(
                    sibling_id,
                    FrameTreeNode {
                        frame_id: sibling_id,
                        doc_id: None,
                        parent: Some(parent_frame_id),
                        iframe_slot: None,
                        children: Vec::new(),
                        name: String::new(),
                        url: String::new(),
                        origin: "null".to_owned(),
                        opaque_origin: true,
                        allow_scripts: false,
                        epoch: 1,
                        closed: false,
                        viewport_size: (300, 150),
                        referrer: String::new(),
                        remote_process: true,
                    },
                );
            }
        }
        nodes.insert(
            parent_frame_id,
            FrameTreeNode {
                frame_id: parent_frame_id,
                doc_id: None,
                parent: (top_frame_id != parent_frame_id).then_some(top_frame_id),
                iframe_slot: None,
                children: parent_children,
                name: String::new(),
                url: String::new(),
                origin: "null".to_owned(),
                opaque_origin: true,
                allow_scripts: false,
                epoch: 1,
                closed: false,
                viewport_size: (1280, 720),
                referrer: String::new(),
                remote_process: true,
            },
        );
        if top_frame_id != parent_frame_id {
            nodes.insert(
                top_frame_id,
                FrameTreeNode {
                    frame_id: top_frame_id,
                    doc_id: None,
                    parent: None,
                    iframe_slot: None,
                    children: top_children,
                    name: String::new(),
                    url: String::new(),
                    origin: "null".to_owned(),
                    opaque_origin: true,
                    allow_scripts: false,
                    epoch: 1,
                    closed: false,
                    viewport_size: (1280, 720),
                    referrer: String::new(),
                    remote_process: true,
                },
            );
        }
        nodes.insert(
            child_frame_id,
            FrameTreeNode {
                frame_id: child_frame_id,
                doc_id: None,
                parent: Some(parent_frame_id),
                iframe_slot: None,
                children: Vec::new(),
                name: String::new(),
                url: url.to_owned(),
                origin,
                opaque_origin: false,
                allow_scripts: true,
                epoch: 1,
                closed: false,
                viewport_size: (viewport_size.0.max(1), viewport_size.1.max(1)),
                referrer: referrer.to_owned(),
                remote_process: false,
            },
        );
        by_doc_id.insert(None, child_frame_id);
        Self {
            root_frame_id: top_frame_id,
            next_frame_id: child_frame_id.wrapping_add(1),
            nodes,
            by_doc_id,
            by_parent_slot: HashMap::new(),
            next_nested_doc_id: 0,
        }
    }

    /// Update the placeholder sibling count reported for `parent.length` in a remote child process.
    pub(crate) fn set_remote_parent_length(&mut self, child_frame_id: u64, parent_length: u32) {
        let Some(parent_id) = self.nodes.get(&child_frame_id).and_then(|n| n.parent) else {
            return;
        };
        let Some(mut parent) = self.nodes.remove(&parent_id) else {
            return;
        };
        parent.children.retain(|&cid| cid == child_frame_id);
        if !parent.children.contains(&child_frame_id) {
            parent.children.push(child_frame_id);
        }
        for idx in 1..parent_length {
            let sibling_id = u64::MAX - u64::from(idx);
            if sibling_id != child_frame_id && sibling_id != parent_id {
                parent.children.push(sibling_id);
                self.nodes.entry(sibling_id).or_insert(FrameTreeNode {
                    frame_id: sibling_id,
                    doc_id: None,
                    parent: Some(parent_id),
                    iframe_slot: None,
                    children: Vec::new(),
                    name: String::new(),
                    url: String::new(),
                    origin: "null".to_owned(),
                    opaque_origin: true,
                    allow_scripts: false,
                    epoch: 1,
                    closed: false,
                    viewport_size: (300, 150),
                    referrer: String::new(),
                    remote_process: true,
                });
            }
        }
        self.nodes.insert(parent_id, parent);
    }

    /// Return `true` when `frame_id` represents a remote OOPIF browsing context.
    #[must_use]
    pub fn is_remote_frame(&self, frame_id: u64) -> bool {
        self.nodes.get(&frame_id).is_some_and(|n| n.remote_process)
    }

    /// Return `(child_frame_id, iframe_slot)` pairs for all remote children of `parent_frame_id`.
    #[must_use]
    pub fn remote_children_of(&self, parent_frame_id: u64) -> Vec<(u64, u32)> {
        self.nodes
            .get(&parent_frame_id)
            .map(|p| {
                p.children
                    .iter()
                    .filter_map(|&cid| {
                        let node = self.nodes.get(&cid)?;
                        (node.remote_process && !node.closed).then_some((cid, node.iframe_slot?))
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Return the local `frame_id` currently hosted as `by_doc_id[None]`.
    #[must_use]
    pub fn current_doc_frame_id(&self) -> u64 {
        self.by_doc_id
            .get(&None)
            .copied()
            .unwrap_or(self.root_frame_id)
    }

    /// Return the `frame_id` attached at `(None, iframe_slot)` if it is remote.
    #[must_use]
    pub fn remote_child_for_slot(&self, iframe_slot: u32) -> Option<u64> {
        let fid = self.by_parent_slot.get(&(None, iframe_slot))?;
        self.nodes.get(fid)?.remote_process.then_some(*fid)
    }

    /// Look up `(parent_doc_id, iframe_slot)` for a previously attached child `doc_id`.
    #[must_use]
    pub fn lookup_parent_and_slot(&self, doc_id: u32) -> (Option<u32>, u32) {
        let Some(&frame_id) = self.by_doc_id.get(&Some(doc_id)) else {
            return (None, doc_id);
        };
        let Some(node) = self.nodes.get(&frame_id) else {
            return (None, doc_id);
        };
        let parent_doc_id = node
            .parent
            .and_then(|pid| self.nodes.get(&pid))
            .and_then(|p| p.doc_id);
        let slot = node.iframe_slot.unwrap_or(doc_id);
        (parent_doc_id, slot)
    }

    /// Return the metadata node for `frame_id`, if present.
    #[must_use]
    pub fn node(&self, frame_id: u64) -> Option<&FrameTreeNode> {
        self.nodes.get(&frame_id)
    }

    /// Return the `frame_id` associated with `doc_id`, if present.
    #[must_use]
    pub fn frame_id_for_doc(&self, doc_id: Option<u32>) -> Option<u64> {
        self.by_doc_id.get(&doc_id).copied()
    }

    /// Return the `doc_id` (`Option<u32>`) associated with `frame_id`, if present.
    #[must_use]
    pub fn doc_id_for_frame(&self, frame_id: u64) -> Option<Option<u32>> {
        let node = self.nodes.get(&frame_id)?;
        if self.by_doc_id.get(&node.doc_id).copied() == Some(frame_id) {
            Some(node.doc_id)
        } else {
            None
        }
    }

    /// Return `true` when `frame_id` is hosted locally in this frame tree's JS agent.
    #[must_use]
    pub fn is_local_frame(&self, frame_id: u64) -> bool {
        self.nodes.get(&frame_id).is_some_and(|node| {
            !node.closed && self.by_doc_id.get(&node.doc_id).copied() == Some(frame_id)
        })
    }

    /// Build a view of this frame tree for a child agent hosting `local_docs`.
    ///
    /// Preserves all frame IDs, parent/child ordering, names, URLs, origins, and epochs while
    /// mapping only `local_docs` entries into `by_doc_id` so remote frames resolve as non-local.
    #[must_use]
    pub(crate) fn for_agent(&self, local_docs: &HashMap<u64, Option<u32>>) -> Self {
        let mut nodes = self.nodes.clone();
        let mut by_doc_id = HashMap::new();
        for (&fid, node) in &mut nodes {
            if let Some(&doc_id) = local_docs.get(&fid) {
                node.doc_id = doc_id;
                by_doc_id.insert(doc_id, fid);
            } else {
                node.doc_id = None;
            }
        }
        let mut by_parent_slot = HashMap::new();
        for (&fid, node) in &nodes {
            if let (Some(pid), Some(slot)) = (node.parent, node.iframe_slot)
                && let Some(&parent_doc_id) = local_docs.get(&pid)
            {
                by_parent_slot.insert((parent_doc_id, slot), fid);
            }
        }
        Self {
            root_frame_id: self.root_frame_id,
            next_frame_id: self.next_frame_id,
            nodes,
            by_doc_id,
            by_parent_slot,
            next_nested_doc_id: self.next_nested_doc_id,
        }
    }

    /// Return the `frame_id` attached at `(parent_doc_id, iframe_slot)`, if any.
    #[must_use]
    pub fn frame_id_for_parent_slot(
        &self,
        parent_doc_id: Option<u32>,
        iframe_slot: u32,
    ) -> Option<u64> {
        self.by_parent_slot
            .get(&(parent_doc_id, iframe_slot))
            .copied()
    }

    /// Return the `doc_id` attached at `(parent_doc_id, iframe_slot)`, if any.
    #[must_use]
    pub fn doc_id_for_parent_slot(
        &self,
        parent_doc_id: Option<u32>,
        iframe_slot: u32,
    ) -> Option<u32> {
        let frame_id = self.by_parent_slot.get(&(parent_doc_id, iframe_slot))?;
        self.nodes.get(frame_id)?.doc_id
    }

    /// Remove `frame_id` and its entire subtree, returning all removed `frame_id`s.
    pub(crate) fn remove_frame_by_id(&mut self, root_remove_id: u64) -> Option<Vec<u64>> {
        if !self.nodes.contains_key(&root_remove_id) || root_remove_id == self.root_frame_id {
            return None;
        }
        if let Some(parent_id) = self.nodes.get(&root_remove_id).and_then(|n| n.parent)
            && let Some(parent) = self.nodes.get_mut(&parent_id)
        {
            parent.children.retain(|&cid| cid != root_remove_id);
        }
        let mut stack = vec![root_remove_id];
        let mut removed = Vec::new();
        while let Some(fid) = stack.pop() {
            let Some(mut node) = self.nodes.remove(&fid) else {
                continue;
            };
            node.closed = true;
            if let Some(did) = node.doc_id {
                self.by_doc_id.remove(&Some(did));
            }
            removed.push(fid);
            stack.extend(node.children);
        }
        self.by_parent_slot
            .retain(|_, fid| self.nodes.contains_key(fid));
        Some(removed)
    }

    /// Return the ordered child `frame_id`s of `frame_id`.
    #[must_use]
    pub fn children_of(&self, frame_id: u64) -> &[u64] {
        self.nodes
            .get(&frame_id)
            .map_or(&[], |n| n.children.as_slice())
    }

    /// Return the parent `frame_id` of `frame_id`, if any.
    #[must_use]
    pub fn parent_of(&self, frame_id: u64) -> Option<u64> {
        self.nodes.get(&frame_id).and_then(|n| n.parent)
    }

    /// Find the first child frame of `parent_frame_id` whose `name` matches `name`.
    #[must_use]
    pub fn find_child_by_name(&self, parent_frame_id: u64, name: &str) -> Option<u64> {
        if name.is_empty() {
            return None;
        }
        let parent = self.nodes.get(&parent_frame_id)?;
        parent
            .children
            .iter()
            .copied()
            .find(|cid| self.nodes.get(cid).is_some_and(|c| c.name == name))
    }

    /// Set the name of `frame_id`.
    pub fn set_name(&mut self, frame_id: u64, name: &str) {
        if let Some(node) = self.nodes.get_mut(&frame_id) {
            node.name.clear();
            node.name.push_str(name);
        }
    }

    /// Set the content-box viewport `(width, height)` in CSS pixels for `frame_id`.
    pub fn set_viewport_size(&mut self, frame_id: u64, size: (u32, u32)) {
        if let Some(node) = self.nodes.get_mut(&frame_id) {
            node.viewport_size = (size.0.max(1), size.1.max(1));
        }
    }

    /// Return the content-box viewport `(width, height)` for `frame_id`.
    #[must_use]
    pub fn viewport_size(&self, frame_id: u64) -> (u32, u32) {
        self.nodes
            .get(&frame_id)
            .map_or((1280, 720), |n| n.viewport_size)
    }

    /// Set the policy-filtered referrer string for `frame_id`.
    pub fn set_referrer(&mut self, frame_id: u64, referrer: &str) {
        if let Some(node) = self.nodes.get_mut(&frame_id) {
            node.referrer.clear();
            node.referrer.push_str(referrer);
        }
    }

    /// Return the referrer string for `frame_id`, or `""` when unknown.
    #[must_use]
    pub fn referrer(&self, frame_id: u64) -> &str {
        self.nodes
            .get(&frame_id)
            .map_or("", |n| n.referrer.as_str())
    }

    /// Return the name of `frame_id`, or `""` when unknown.
    #[must_use]
    pub fn name(&self, frame_id: u64) -> &str {
        self.nodes.get(&frame_id).map_or("", |n| n.name.as_str())
    }

    /// Update navigation state on `frame_id` and return the incremented epoch (0 if missing).
    pub fn update_navigation(
        &mut self,
        frame_id: u64,
        url: &str,
        origin: &str,
        opaque_origin: bool,
        allow_scripts: bool,
    ) -> u64 {
        let Some(node) = self.nodes.get_mut(&frame_id) else {
            return 0;
        };
        node.url.clear();
        node.url.push_str(url);
        node.origin.clear();
        node.origin.push_str(origin);
        node.opaque_origin = opaque_origin;
        node.allow_scripts = allow_scripts;
        node.epoch = node.epoch.wrapping_add(1);
        node.epoch
    }

    /// Detach `frame_id` from local `by_doc_id` lookup while keeping its node in the tree.
    pub(crate) fn detach_local_doc(&mut self, frame_id: u64) {
        if let Some(node) = self.nodes.get(&frame_id)
            && self.by_doc_id.get(&node.doc_id).copied() == Some(frame_id)
        {
            self.by_doc_id.remove(&node.doc_id);
        }
    }

    /// Re-attach `frame_id` to local `by_doc_id` lookup (used for `A -> B -> A` navigations).
    pub(crate) fn attach_local_doc(&mut self, frame_id: u64, doc_id: u32) {
        if let Some(node) = self.nodes.get_mut(&frame_id) {
            node.doc_id = Some(doc_id);
            self.by_doc_id.insert(Some(doc_id), frame_id);
        }
    }

    /// Remove the child frame for `doc_id` and its entire subtree, returning removed `frame_id`s.
    pub fn remove_doc(&mut self, doc_id: u32) -> Vec<u64> {
        let Some(root_remove_id) = self.by_doc_id.remove(&Some(doc_id)) else {
            return Vec::new();
        };
        if let Some(parent_id) = self.nodes.get(&root_remove_id).and_then(|n| n.parent)
            && let Some(parent) = self.nodes.get_mut(&parent_id)
        {
            parent.children.retain(|&cid| cid != root_remove_id);
        }
        let mut stack = vec![root_remove_id];
        let mut removed = Vec::new();
        while let Some(fid) = stack.pop() {
            let Some(mut node) = self.nodes.remove(&fid) else {
                continue;
            };
            node.closed = true;
            if let Some(did) = node.doc_id {
                self.by_doc_id.remove(&Some(did));
            }
            if let Some(slot) = node.iframe_slot {
                let parent_doc_id = node
                    .parent
                    .and_then(|pid| self.nodes.get(&pid))
                    .and_then(|p| p.doc_id);
                self.by_parent_slot.remove(&(parent_doc_id, slot));
            }
            removed.push(fid);
            for child_id in node.children {
                stack.push(child_id);
            }
        }
        // Clean up any dangling by_parent_slot entries pointing at removed frame_ids.
        self.by_parent_slot
            .retain(|_, fid| self.nodes.contains_key(fid));
        removed
    }

    /// Return a serializable structural snapshot for `frame_id`, if present.
    #[must_use]
    pub fn snapshot(&self, frame_id: u64) -> Option<FrameTreeSnapshot> {
        let node = self.nodes.get(&frame_id)?;
        let children = node
            .children
            .iter()
            .filter_map(|&cid| self.nodes.get(&cid).map(|c| (cid, c.name.clone())))
            .collect();
        Some(FrameTreeSnapshot {
            frame_id: node.frame_id,
            parent: node.parent,
            top: self.root_frame_id,
            children,
            closed: node.closed,
        })
    }

    fn alloc_frame_id(&mut self) -> u64 {
        let mut id = self.next_frame_id;
        while self.nodes.contains_key(&id) {
            id = id.wrapping_add(1);
        }
        self.next_frame_id = id.wrapping_add(1);
        id
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attach_and_nested_doc_id_allocation() {
        let mut tree = EngineFrameTree::new(10, "https://top.example/");
        assert_eq!(tree.frame_id_for_doc(None), Some(10));
        assert_eq!(tree.doc_id_for_frame(10), Some(None));

        let (f1, d1) = tree.resolve_or_attach_child(None, 3, "first");
        assert_eq!(d1, 3);
        assert_eq!(tree.resolve_or_attach_child(None, 3, "ignored"), (f1, d1));
        assert_eq!(tree.lookup_parent_and_slot(d1), (None, 3));

        let (f2, d2) = tree.resolve_or_attach_child(Some(d1), 5, "nested-a");
        let (f3, d3) = tree.resolve_or_attach_child(Some(d1), 6, "nested-b");
        assert_eq!(d2, NESTED_DOC_ID_BASE);
        assert_eq!(d3, NESTED_DOC_ID_BASE + 1);
        assert_ne!(f2, f3);
        assert_eq!(tree.lookup_parent_and_slot(d2), (Some(d1), 5));
        assert_eq!(tree.lookup_parent_and_slot(d3), (Some(d1), 6));
        assert_eq!(tree.doc_id_for_parent_slot(Some(d1), 5), Some(d2));
    }

    #[test]
    fn parent_children_ordering_and_named_lookup() {
        let mut tree = EngineFrameTree::new(1, "https://top.example/");
        let (f1, _d1) = tree.resolve_or_attach_child(None, 1, "alpha");
        let (f2, _d2) = tree.resolve_or_attach_child(None, 2, "beta");
        let (f3, _d3) = tree.resolve_or_attach_child(None, 3, "");

        assert_eq!(tree.children_of(1), &[f1, f2, f3]);
        assert_eq!(tree.parent_of(f1), Some(1));
        assert_eq!(tree.parent_of(1), None);
        assert_eq!(tree.find_child_by_name(1, "alpha"), Some(f1));
        assert_eq!(tree.find_child_by_name(1, "beta"), Some(f2));
        assert_eq!(tree.find_child_by_name(1, ""), None);
        assert_eq!(tree.find_child_by_name(1, "missing"), None);

        tree.set_name(f3, "gamma");
        assert_eq!(tree.name(f3), "gamma");
        assert_eq!(tree.find_child_by_name(1, "gamma"), Some(f3));
    }

    #[test]
    fn navigation_bumps_epoch() {
        let mut tree = EngineFrameTree::new(1, "https://a.example/");
        let (f1, _d1) = tree.resolve_or_attach_child(None, 2, "sub");
        let e1 =
            tree.update_navigation(f1, "https://b.example/p", "https://b.example", false, true);
        let e2 = tree.update_navigation(f1, "https://c.example/q", "null", true, false);
        assert_eq!(e1, 2);
        assert_eq!(e2, 3);
        assert_eq!(
            tree.update_navigation(999, "https://x.example/", "https://x.example", false, true),
            0
        );
    }

    #[test]
    fn remove_doc_removes_subtree_and_snapshot_matches() {
        let mut tree = EngineFrameTree::new(1, "https://top.example/");
        let (f1, d1) = tree.resolve_or_attach_child(None, 1, "one");
        let (f2, d2) = tree.resolve_or_attach_child(None, 2, "two");
        let (f1a, d1a) = tree.resolve_or_attach_child(Some(d1), 10, "leaf");

        let snap = tree.snapshot(1).expect("root snapshot");
        assert_eq!(
            snap,
            FrameTreeSnapshot {
                frame_id: 1,
                parent: None,
                top: 1,
                children: vec![(f1, "one".to_owned()), (f2, "two".to_owned())],
                closed: false,
            }
        );

        let removed = tree.remove_doc(d1);
        assert!(removed.contains(&f1));
        assert!(removed.contains(&f1a));
        assert_eq!(tree.frame_id_for_doc(Some(d1)), None);
        assert_eq!(tree.frame_id_for_doc(Some(d1a)), None);
        assert_eq!(tree.doc_id_for_parent_slot(None, 1), None);
        assert_eq!(tree.doc_id_for_parent_slot(Some(d1), 10), None);
        assert_eq!(tree.children_of(1), &[f2]);
        assert_eq!(tree.frame_id_for_doc(Some(d2)), Some(f2));
        assert_eq!(tree.snapshot(f1), None);
    }
}
