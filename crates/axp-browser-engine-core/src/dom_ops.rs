//! Read, ancestor-traversal, shadow-root, and text-extraction helpers for [`SlabDom`].

use html5ever::ParseOpts;
use html5ever::driver::parse_fragment_for_element;
use html5ever::tendril::TendrilSink;
use markup5ever::{LocalName, Namespace, QualName};

use crate::dom::{DomHandle, NO_NODE, NodeKind, NodeSlot, ShadowMode, SlabDom, SlabDomSink};
use crate::dom_simple_fragment::{is_safe_fragment_context, try_parse_simple_html_fragment};

impl NodeSlot {
    /// Return `true` when this node is a real DOM `Element` (`nodeType === 1`),
    /// excluding internal pseudo-element slots such as `#doctype` and `#fragment`.
    #[must_use]
    #[inline]
    pub fn is_real_element(&self) -> bool {
        matches!(&self.kind, NodeKind::Element { tag } if !tag.starts_with('#'))
    }

    /// Return the element tag name if this node is a real DOM `Element`
    /// (`nodeType === 1`), excluding `#doctype` and `#fragment`.
    #[must_use]
    #[inline]
    pub fn element_tag(&self) -> Option<&str> {
        match &self.kind {
            NodeKind::Element { tag } if !tag.starts_with('#') => Some(tag.as_str()),
            _ => None,
        }
    }
}

/// Return `true` when `slot` is a form-named element tag or has children that may contain one.
#[inline]
fn is_form_named_tag_or_has_children(slot: &NodeSlot) -> bool {
    if !slot.children.is_empty() {
        return true;
    }
    match &slot.kind {
        NodeKind::Element { tag } => {
            if tag.len() < 3 {
                return false;
            }
            tag.contains('-')
                || tag.eq_ignore_ascii_case("input")
                || tag.eq_ignore_ascii_case("button")
                || tag.eq_ignore_ascii_case("fieldset")
                || tag.eq_ignore_ascii_case("object")
                || tag.eq_ignore_ascii_case("output")
                || tag.eq_ignore_ascii_case("select")
                || tag.eq_ignore_ascii_case("textarea")
                || tag.eq_ignore_ascii_case("img")
        }
        _ => false,
    }
}

/// Maximum queued incremental index events before falling back to a full rebuild.
pub(crate) const MAX_INDEX_EVENTS: usize = 256;

/// One incremental mutation affecting `DomLookupIndex`.
#[derive(Debug, Clone)]
pub(crate) enum DomIndexEvent {
    /// Element subtree rooted at the given slot was inserted into the connected document.
    SubtreeInserted(u32),
    /// Connected element with its former `(tag, id, class)` was removed from the document.
    ElementRemoved {
        slot: u32,
        tag: String,
        id: Option<String>,
        class: Option<String>,
    },
    /// Connected element changed its `id` attribute from `old`.
    IdChanged { slot: u32, old: Option<String> },
    /// Connected element changed its `class` attribute from `old`.
    ClassChanged { slot: u32, old: Option<String> },
}

/// Per-`SlabDom` changelog tracking incremental updates for `DomLookupIndex`.
#[derive(Debug, Clone)]
pub(crate) struct DomIndexTracker {
    pub(crate) epoch: u64,
    pub(crate) events: Vec<DomIndexEvent>,
    pub(crate) full_dirty: bool,
}

impl Default for DomIndexTracker {
    fn default() -> Self {
        Self {
            epoch: 0,
            events: Vec::new(),
            full_dirty: true,
        }
    }
}

impl SlabDom {
    /// Return `true` when `slot` is live and reachable from [`Self::document_slot`]
    /// through parent / shadow-host links.
    #[must_use]
    pub fn is_connected(&self, slot: u32) -> bool {
        let mut cur = slot;
        let max_hops = self.slot_capacity().max(1);
        for _ in 0..max_hops {
            if cur == self.document_slot() {
                return true;
            }
            let Some(node) = self.get(cur) else {
                return false;
            };
            cur = if node.parent != NO_NODE {
                node.parent
            } else if let Some(host) = node.shadow_host {
                host
            } else {
                return false;
            };
        }
        false
    }

    /// Return the slot indices of all live `<style>` elements in this DOM.
    #[must_use]
    pub fn style_slots(&self) -> &[u32] {
        &self.style_slots
    }

    /// Return the monotonic stylesheet mutation epoch incremented when `<style>`
    /// elements or their descendants are created, removed, or mutated.
    #[must_use]
    pub fn style_epoch(&self) -> u64 {
        self.style_epoch
    }

    /// Add `(name, value)` attributes to `slot` when missing, tracking index changes.
    pub(crate) fn add_attrs_if_missing_slot(&mut self, slot: u32, attrs: Vec<(String, String)>) {
        for (name, value) in attrs {
            let missing = self.get(slot).is_some_and(|s| s.attr(&name).is_none());
            if missing && let Some(s) = self.get_mut(slot) {
                s.set_attr(&name, value.clone());
                self.note_index_attr_change(slot, &name, None, Some(value));
            }
        }
    }

    /// Return the monotonic DOM lookup index epoch incremented only when connected
    /// element structure or `id`/`class` attributes change.
    #[must_use]
    pub fn index_epoch(&self) -> u64 {
        self.index_tracker.epoch
    }

    /// Return `true` when the incremental index tracker already fell back to full rebuild.
    #[must_use]
    pub(crate) fn is_index_full_dirty(&self) -> bool {
        self.index_tracker.full_dirty
    }
}

impl NodeSlot {
    /// Insert or replace an attribute value from a borrowed `&str`, reusing the
    /// existing `String` buffer when the attribute is already present.
    pub fn set_attr_str(&mut self, name: &str, value: &str) {
        if name.eq_ignore_ascii_case("disabled") {
            self.disabled = true;
        }
        if name.eq_ignore_ascii_case("value") && self.value.is_none() {
            self.value = Some(value.to_owned());
        }
        if let Some((_, existing)) = self
            .attrs
            .iter_mut()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
        {
            existing.clear();
            existing.push_str(value);
        } else {
            let key = if name.bytes().any(|b| b.is_ascii_uppercase()) {
                name.to_ascii_lowercase()
            } else {
                name.to_owned()
            };
            self.attrs.push((key, value.to_owned()));
        }
    }
}

impl SlabDom {
    /// Return `true` when `slot` is reachable from `document_slot()` via direct
    /// parent links without crossing a closed shadow root.
    pub(crate) fn is_index_connected(&self, slot: u32) -> bool {
        let doc_slot = self.document_slot();
        let mut cur = slot;
        let max_hops = self.slot_capacity().max(1);
        for _ in 0..max_hops {
            if cur == doc_slot {
                return true;
            }
            let Some(node) = self.get(cur) else {
                return false;
            };
            if matches!(node.kind, NodeKind::ShadowRoot(ShadowMode::Closed))
                || node.parent == NO_NODE
            {
                return false;
            }
            cur = node.parent;
        }
        false
    }

    /// Return `true` when `root` is an element or has any light-DOM element descendant
    /// (stopping at closed shadow roots).
    fn subtree_has_element(&self, root: u32) -> bool {
        let Some(node) = self.get(root) else {
            return false;
        };
        if node.is_real_element() {
            return true;
        }
        if matches!(
            node.kind,
            NodeKind::Text(_)
                | NodeKind::CDataSection(_)
                | NodeKind::Comment(_)
                | NodeKind::ProcessingInstruction { .. }
                | NodeKind::ShadowRoot(ShadowMode::Closed)
        ) || node.children.is_empty()
        {
            return false;
        }
        let mut stack: Vec<u32> = node.children.clone();
        while let Some(idx) = stack.pop() {
            let Some(n) = self.get(idx) else {
                continue;
            };
            if n.is_real_element() {
                return true;
            }
            if !matches!(n.kind, NodeKind::ShadowRoot(ShadowMode::Closed)) {
                stack.extend(n.children.iter().copied());
            }
        }
        false
    }

    /// Record insertion of `child` under `parent` for incremental `DomLookupIndex` updates.
    pub(crate) fn note_subtree_inserted_for_index(&mut self, parent: u32, child: u32) {
        if self.index_tracker.full_dirty {
            return;
        }
        if !self.is_index_connected(parent) || !self.subtree_has_element(child) {
            return;
        }
        self.index_tracker.epoch = self.index_tracker.epoch.wrapping_add(1);
        if self.index_tracker.events.len() >= MAX_INDEX_EVENTS {
            self.index_tracker.full_dirty = true;
            self.index_tracker.events.clear();
            return;
        }
        self.index_tracker
            .events
            .push(DomIndexEvent::SubtreeInserted(child));
    }

    /// Record removal of `child` (and its element descendants) from connected `parent`.
    pub(crate) fn note_subtree_removed_for_index(&mut self, parent: u32, child: u32) {
        if self.index_tracker.full_dirty || parent == NO_NODE {
            return;
        }
        if !self.is_index_connected(parent) {
            return;
        }
        let Some(root_node) = self.get(child) else {
            return;
        };
        if matches!(
            root_node.kind,
            NodeKind::Text(_)
                | NodeKind::CDataSection(_)
                | NodeKind::Comment(_)
                | NodeKind::ProcessingInstruction { .. }
                | NodeKind::ShadowRoot(ShadowMode::Closed)
        ) {
            return;
        }
        let mut stack = vec![child];
        let mut logged_any = false;
        while let Some(idx) = stack.pop() {
            let Some(slot) = self.get(idx) else {
                continue;
            };
            if matches!(slot.kind, NodeKind::ShadowRoot(ShadowMode::Closed)) {
                continue;
            }
            let event = slot.element_tag().map(|tag| DomIndexEvent::ElementRemoved {
                slot: idx,
                tag: tag.to_owned(),
                id: slot.attr("id").map(str::to_owned),
                class: slot.attr("class").map(str::to_owned),
            });
            stack.extend(slot.children.iter().copied());
            if let Some(ev) = event {
                if self.index_tracker.events.len() >= MAX_INDEX_EVENTS {
                    self.index_tracker.full_dirty = true;
                    self.index_tracker.events.clear();
                    self.index_tracker.epoch = self.index_tracker.epoch.wrapping_add(1);
                    return;
                }
                self.index_tracker.events.push(ev);
                logged_any = true;
            }
        }
        if logged_any {
            self.index_tracker.epoch = self.index_tracker.epoch.wrapping_add(1);
        }
    }

    /// Record removal of all direct children of `parent` before `clear_children` detaches them.
    pub(crate) fn note_children_cleared_for_index(&mut self, parent: u32) {
        if self.index_tracker.full_dirty || !self.is_index_connected(parent) {
            return;
        }
        let Some(children) = self.get(parent).map(|p| p.children.clone()) else {
            return;
        };
        for child in children {
            self.note_subtree_removed_for_index(parent, child);
            if self.index_tracker.full_dirty {
                break;
            }
        }
    }

    /// Record an attribute change on `slot` for incremental `DomLookupIndex` updates.
    ///
    /// Ignores attributes other than `id` and `class`, no-op writes, and detached or
    /// non-element slots.
    pub(crate) fn note_index_attr_change(
        &mut self,
        slot: u32,
        name: &str,
        old_val: Option<String>,
        new_val: Option<String>,
    ) {
        if old_val == new_val {
            return;
        }
        let is_id = name.eq_ignore_ascii_case("id");
        let is_class = !is_id && name.eq_ignore_ascii_case("class");
        if is_id || name.eq_ignore_ascii_case("name") || name.eq_ignore_ascii_case("form") {
            self.mutation_epoch = self.mutation_epoch.wrapping_add(1);
            self.form_named_epoch = self.form_named_epoch.wrapping_add(1);
        }
        if !is_id && !is_class {
            return;
        }
        if self.index_tracker.full_dirty {
            return;
        }
        if !self.is_index_connected(slot) || !self.get(slot).is_some_and(NodeSlot::is_real_element)
        {
            return;
        }
        self.index_tracker.epoch = self.index_tracker.epoch.wrapping_add(1);
        if self.index_tracker.events.len() >= MAX_INDEX_EVENTS {
            self.index_tracker.full_dirty = true;
            self.index_tracker.events.clear();
            return;
        }
        let event = if is_id {
            DomIndexEvent::IdChanged { slot, old: old_val }
        } else {
            DomIndexEvent::ClassChanged { slot, old: old_val }
        };
        self.index_tracker.events.push(event);
    }

    /// Mark `slot_index` as needing an incremental style restyle.
    ///
    /// Switches to full restyle when deduplicated dirty roots reach `2048`.
    pub fn mark_style_dirty(&mut self, slot_index: u32) {
        const MAX_DIRTY_ROOTS: usize = 2048;
        let roots = &mut self.style_dirty_roots;
        if self.style_full_dirty || roots.last() == Some(&slot_index) {
            return;
        }
        if roots.len() <= 32 && roots.contains(&slot_index) {
            return;
        }
        if roots.len() >= MAX_DIRTY_ROOTS {
            roots.sort_unstable();
            roots.dedup();
            if roots.binary_search(&slot_index).is_ok() {
                return;
            }
            if roots.len() >= MAX_DIRTY_ROOTS {
                self.style_full_dirty = true;
                roots.clear();
                return;
            }
        }
        roots.push(slot_index);
    }

    /// Force the next style pass to recompute styles for the full document.
    pub fn mark_full_style_dirty(&mut self) {
        self.style_full_dirty = true;
        self.style_dirty_roots.clear();
    }

    /// Clear all pending incremental and full style dirty flags.
    pub fn clear_style_dirty(&mut self) {
        self.style_full_dirty = false;
        self.style_dirty_roots.clear();
    }

    /// Take `(full_dirty, dirty_roots)` and clear the pending dirty state.
    pub fn take_style_dirty(&mut self) -> (bool, Vec<u32>) {
        let full = self.style_full_dirty;
        self.style_full_dirty = false;
        let mut roots = std::mem::take(&mut self.style_dirty_roots);
        if roots.len() > 1 {
            roots.sort_unstable();
            roots.dedup();
        }
        (full, roots)
    }

    /// Return `true` when the next style pass must perform a full restyle.
    #[must_use]
    pub fn is_style_full_dirty(&self) -> bool {
        self.style_full_dirty
    }

    /// Return the currently queued incremental style dirty roots.
    #[must_use]
    pub fn style_dirty_roots(&self) -> &[u32] {
        &self.style_dirty_roots
    }

    pub(crate) fn set_links(&mut self, slot: u32, parent: u32, prev: u32, next: u32) {
        if let Some(s) = self.slots.get_mut(slot as usize).and_then(Option::as_mut) {
            (s.parent, s.prev_sibling, s.next_sibling) = (parent, prev, next);
            self.mutation_epoch = self.mutation_epoch.wrapping_add(1);
        }
    }

    pub(crate) fn unlink_siblings(&mut self, prev: u32, next: u32) {
        if prev != NO_NODE
            && let Some(s) = self.slots.get_mut(prev as usize).and_then(Option::as_mut)
        {
            s.next_sibling = next;
            self.mutation_epoch = self.mutation_epoch.wrapping_add(1);
        }
        if next != NO_NODE
            && let Some(s) = self.slots.get_mut(next as usize).and_then(Option::as_mut)
        {
            s.prev_sibling = prev;
            self.mutation_epoch = self.mutation_epoch.wrapping_add(1);
        }
    }

    pub(crate) fn slot_affects_style(&self, slot_index: u32) -> bool {
        let Some(slot) = self.get(slot_index) else {
            return false;
        };
        if slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("style")) {
            return true;
        }
        if slot.parent == NO_NODE {
            return false;
        }
        if self
            .get(slot.parent)
            .is_some_and(|p| p.tag().is_some_and(|t| t.eq_ignore_ascii_case("style")))
        {
            return true;
        }
        if !self.has_element_in_style {
            return false;
        }
        let mut cur = slot.parent;
        let mut hops = 0usize;
        while cur != NO_NODE && hops < 256 {
            let Some(node) = self.get(cur) else {
                return false;
            };
            if node.tag().is_some_and(|t| t.eq_ignore_ascii_case("style")) {
                return true;
            }
            cur = node.parent;
            hops = hops.saturating_add(1);
        }
        false
    }

    pub(crate) fn register_style_slot(&mut self, slot_index: u32) {
        self.style_slots.push(slot_index);
        self.style_epoch = self.style_epoch.wrapping_add(1);
        self.mark_full_style_dirty();
    }

    pub(crate) fn note_child_form_named_change(&mut self, child: u32) {
        if self
            .get(child)
            .is_some_and(is_form_named_tag_or_has_children)
        {
            self.form_named_epoch = self.form_named_epoch.wrapping_add(1);
        }
    }

    pub(crate) fn note_children_cleared_for_form_named(&mut self, parent: u32) {
        let any = self.get(parent).is_some_and(|p| {
            p.children.iter().any(|&child| {
                self.get(child)
                    .is_some_and(is_form_named_tag_or_has_children)
            })
        });
        if any {
            self.form_named_epoch = self.form_named_epoch.wrapping_add(1);
        }
    }

    pub(crate) fn note_child_inserted_for_style(&mut self, parent: u32, child: u32) {
        self.note_subtree_inserted_for_index(parent, child);
        if !self.style_slots.is_empty()
            && self
                .get(parent)
                .is_some_and(|p| p.tag().is_some_and(|t| t.eq_ignore_ascii_case("style")))
            && self.get(child).is_some_and(NodeSlot::is_real_element)
        {
            self.has_element_in_style = true;
            self.style_epoch = self.style_epoch.wrapping_add(1);
            self.mark_full_style_dirty();
        }
    }

    pub(crate) fn note_children_cleared_for_style(&mut self, parent: u32) {
        if !self.style_slots.is_empty() && self.slot_affects_style(parent) {
            self.style_epoch = self.style_epoch.wrapping_add(1);
            self.mark_full_style_dirty();
        }
    }

    pub(crate) fn note_slot_removed_for_style(&mut self, slot: &NodeSlot, slot_index: u32) {
        if slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("style")) {
            self.style_slots.retain(|&s| s != slot_index);
            self.style_epoch = self.style_epoch.wrapping_add(1);
            self.mark_full_style_dirty();
        }
    }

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
        if !host.is_real_element() || host.shadow_root.is_some() {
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

    /// Parse an HTML fragment directly into this `SlabDom` using `context_tag`.
    ///
    /// When `parent_slot` is not [`NO_NODE`], top-level parsed nodes are appended to
    /// `parent_slot`. When `parent_slot` is [`NO_NODE`], they are returned detached.
    pub fn parse_html_fragment_into(
        &mut self,
        parent_slot: u32,
        context_tag: &str,
        html: &str,
    ) -> Vec<u32> {
        if is_safe_fragment_context(context_tag)
            && let Some(nodes) = try_parse_simple_html_fragment(self, parent_slot, html)
        {
            return nodes;
        }
        let frag_root = self.alloc_slot(NodeKind::Document, Vec::new());
        let local = if context_tag.bytes().any(|b| b.is_ascii_uppercase()) {
            LocalName::from(context_tag.to_ascii_lowercase())
        } else {
            LocalName::from(context_tag)
        };
        let context_name =
            QualName::new(None, Namespace::from("http://www.w3.org/1999/xhtml"), local);
        let context_elem = DomHandle::new(NO_NODE, context_name);
        {
            let sink = SlabDomSink::for_fragment(self, frag_root);
            let parser =
                parse_fragment_for_element(sink, ParseOpts::default(), context_elem, false, None);
            parser.one(html);
        }
        let root_children = self.clear_children(frag_root);
        let mut nodes = Vec::new();
        for child in root_children {
            let is_html = self
                .get(child)
                .and_then(|s| s.tag())
                .is_some_and(|t| t.eq_ignore_ascii_case("html"));
            if is_html {
                nodes.extend(self.clear_children(child));
                self.remove_subtree(child);
            } else {
                nodes.push(child);
            }
        }
        self.remove_subtree(frag_root);
        if parent_slot != NO_NODE {
            for &node in &nodes {
                self.append_child(parent_slot, node);
            }
        }
        nodes
    }

    /// Collect concatenated descendant text content for `slot_index`.
    #[must_use]
    pub fn text_content(&self, slot_index: u32) -> String {
        let Some(root) = self.get(slot_index) else {
            return String::new();
        };
        match &root.kind {
            NodeKind::Text(text)
            | NodeKind::CDataSection(text)
            | NodeKind::Comment(text)
            | NodeKind::ProcessingInstruction { data: text, .. } => {
                return text.clone();
            }
            NodeKind::Element { .. } | NodeKind::Document | NodeKind::ShadowRoot(_) => {
                match root.children.as_slice() {
                    [] => return String::new(),
                    [only] => {
                        if let Some(child) = self.get(*only)
                            && let NodeKind::Text(text) | NodeKind::CDataSection(text) = &child.kind
                        {
                            return text.clone();
                        }
                    }
                    _ => {}
                }
            }
        }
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
                NodeKind::Text(text) | NodeKind::CDataSection(text) => out.push_str(text),
                NodeKind::Element { .. } | NodeKind::Document | NodeKind::ShadowRoot(_) => {
                    for &child in slot.children.iter().rev() {
                        stack.push(child);
                    }
                }
                NodeKind::Comment(_) | NodeKind::ProcessingInstruction { .. } => {}
            }
        }
        out
    }

    /// Append a parsed `#doctype` node to the document root.
    pub(crate) fn append_doctype(&mut self, name: &str, public_id: &str, system_id: &str) {
        let doc_slot = self.document_slot();
        let attrs = vec![
            ("name".to_owned(), name.to_owned()),
            ("publicId".to_owned(), public_id.to_owned()),
            ("systemId".to_owned(), system_id.to_owned()),
        ];
        let slot = self.alloc_slot(
            NodeKind::Element {
                tag: "#doctype".to_owned(),
            },
            attrs,
        );
        self.append_child(doc_slot, slot);
        self.bump_mutation_epoch();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_with_html5ever(dom: &mut SlabDom, context_tag: &str, html: &str) -> Vec<u32> {
        let frag_root = dom.alloc_slot(NodeKind::Document, Vec::new());
        let context_name = QualName::new(
            None,
            Namespace::from("http://www.w3.org/1999/xhtml"),
            LocalName::from(context_tag),
        );
        let context_elem = DomHandle::new(NO_NODE, context_name);
        {
            let sink = SlabDomSink::for_fragment(dom, frag_root);
            let parser =
                parse_fragment_for_element(sink, ParseOpts::default(), context_elem, false, None);
            parser.one(html);
        }
        let root_children = dom.clear_children(frag_root);
        let mut nodes = Vec::new();
        for child in root_children {
            let is_html = dom
                .get(child)
                .and_then(|s| s.tag())
                .is_some_and(|t| t.eq_ignore_ascii_case("html"));
            if is_html {
                nodes.extend(dom.clear_children(child));
                dom.remove_subtree(child);
            } else {
                nodes.push(child);
            }
        }
        dom.remove_subtree(frag_root);
        nodes
    }

    fn assert_subtrees_equal(dom_a: &SlabDom, slot_a: u32, dom_b: &SlabDom, slot_b: u32) {
        let a = dom_a.get(slot_a).expect("slot_a exists");
        let b = dom_b.get(slot_b).expect("slot_b exists");
        assert_eq!(a.kind, b.kind, "node kind mismatch");
        assert_eq!(a.attrs, b.attrs, "attrs mismatch");
        assert_eq!(a.value, b.value, "value mismatch");
        assert_eq!(a.disabled, b.disabled, "disabled mismatch");
        assert_eq!(a.children.len(), b.children.len(), "children len mismatch");
        for (&ca, &cb) in a.children.iter().zip(b.children.iter()) {
            assert_subtrees_equal(dom_a, ca, dom_b, cb);
        }
    }

    #[test]
    fn simple_fragment_fast_path_matches_html5ever_on_todomvc_item() {
        let snippet = r#"<li class="completed" data-id="42"><div class="view"><input class="toggle" type="checkbox" checked><label>Buy milk</label><button class="destroy"></button></div><input class="edit" value="Buy milk"></li>"#;
        let mut fast_dom = SlabDom::new();
        let fast_roots = fast_dom.parse_html_fragment_into(NO_NODE, "ul", snippet);
        let mut ref_dom = SlabDom::new();
        let ref_roots = parse_with_html5ever(&mut ref_dom, "ul", snippet);

        assert_eq!(fast_roots.len(), ref_roots.len());
        for (a, b) in fast_roots.into_iter().zip(ref_roots) {
            assert_subtrees_equal(&fast_dom, a, &ref_dom, b);
        }
    }

    #[test]
    fn simple_fragment_fast_path_bails_out_without_mutating_dom() {
        let bail_cases = [
            "<div>a &amp; b</div>",
            "<div><!-- comment -->ok</div>",
            "<div><?pi data?>ok</div>",
            "<div><span>unclosed</div>",
            "<table><tr><td>x</td></tr></table>",
            "<div id=unquoted></div>",
            "<div class=\"a\" class=\"b\"></div>",
            "<div/>",
            "<p>one<div>two</div></p>",
            "<pre>\ncode</pre>",
        ];
        for html in bail_cases {
            let mut dom = SlabDom::new();
            let before_len = dom.len();
            let before_epoch = dom.mutation_epoch();
            let res = try_parse_simple_html_fragment(&mut dom, NO_NODE, html);
            assert!(res.is_none(), "expected bailout for: {html}");
            assert_eq!(dom.len(), before_len, "DOM mutated on bailout: {html}");
            assert_eq!(
                dom.mutation_epoch(),
                before_epoch,
                "epoch changed on bailout: {html}"
            );
        }
    }

    #[test]
    fn comment_text_content_returns_data_while_element_excludes_comments() {
        let mut dom = SlabDom::new();
        let div = dom.alloc_slot(
            NodeKind::Element {
                tag: "div".to_owned(),
            },
            Vec::new(),
        );
        let before = dom.alloc_slot(NodeKind::Text("hello ".to_owned()), Vec::new());
        let comment = dom.alloc_slot(NodeKind::Comment("nghm".to_owned()), Vec::new());
        let after = dom.alloc_slot(NodeKind::Text("world".to_owned()), Vec::new());
        dom.append_child(div, before);
        dom.append_child(div, comment);
        dom.append_child(div, after);

        assert_eq!(dom.text_content(comment), "nghm");
        assert_eq!(dom.text_content(div), "hello world");
    }
}
