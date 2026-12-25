//! Generational slab DOM and `64 KiB` chunked `html5ever` `TreeSink`.

use std::borrow::Cow;
use std::cell::RefCell;

use html5ever::parse_document;
use html5ever::tendril::TendrilSink;
use markup5ever::interface::tree_builder::{ElementFlags, NodeOrText, QuirksMode, TreeSink};
use markup5ever::{Attribute, LocalName, Namespace, QualName};
use tendril::StrTendril;

pub use crate::dom_offsets::{utf8_to_utf16_offset, utf16_to_utf8_offset};

/// Chunk size fed incrementally into `html5ever` (`64 KiB`).
pub const HTML_CHUNK_BYTES: usize = 64 * 1024;

/// Sentinel indicating no parent node slot.
pub const NO_NODE: u32 = u32::MAX;

/// Encapsulation mode for an attached shadow root.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShadowMode {
    /// Shadow root is exposed via `element.shadowRoot` and semantic projection.
    Open,
    /// Shadow root is hidden from `element.shadowRoot` and semantic projection.
    Closed,
}

/// Metadata describing an attached shadow root and its host element.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShadowRootMeta {
    /// Encapsulation mode (`open` or `closed`).
    pub mode: ShadowMode,
    /// Host element slot index owning this shadow root.
    pub host_slot: u32,
}

/// Structural node classification inside `SlabDom`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NodeKind {
    /// Root document node.
    Document,
    /// HTML element node with lowercase tag name.
    Element {
        /// Element tag name.
        tag: String,
    },
    /// Attached shadow root node with encapsulation mode.
    ShadowRoot(ShadowMode),
    /// Merged character data text node.
    Text(String),
    /// XML CDATA section node.
    CDataSection(String),
    /// Processing instruction node (`<?target data?>`).
    ProcessingInstruction {
        /// Processing instruction target name.
        target: String,
        /// Processing instruction data payload.
        data: String,
    },
    /// HTML comment node.
    Comment(String),
}

/// One generational slot inside `SlabDom`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeSlot {
    /// Dense slab slot index.
    pub slot_index: u32,
    /// Monotonic generation incremented every time the slot is reused.
    pub generation: u32,
    /// Parent slot index, or `NO_NODE` for the document root or detached nodes.
    pub parent: u32,
    /// Previous sibling slot index, or `NO_NODE` if first child or detached.
    pub prev_sibling: u32,
    /// Next sibling slot index, or `NO_NODE` if last child or detached.
    pub next_sibling: u32,
    /// Ordered child slot indices.
    pub children: Vec<u32>,
    /// Node kind and payload.
    pub kind: NodeKind,
    /// Element attributes as `(name, value)` pairs.
    pub attrs: Vec<(String, String)>,
    /// Live interactive control value for `<input>` or `<textarea>`.
    pub value: Option<String>,
    /// Whether the control is currently disabled.
    pub disabled: bool,
    /// Attached shadow root slot index, if this element is a shadow host.
    pub shadow_root: Option<u32>,
    /// Host element slot index, if this node is a shadow root.
    pub shadow_host: Option<u32>,
}

impl NodeSlot {
    /// Return the element tag name if this node is an element.
    #[must_use]
    pub fn tag(&self) -> Option<&str> {
        match &self.kind {
            NodeKind::Element { tag } => Some(tag.as_str()),
            _ => None,
        }
    }

    /// Look up an attribute value by ASCII case-insensitive name.
    #[must_use]
    pub fn attr(&self, name: &str) -> Option<&str> {
        if self.attrs.is_empty() {
            return None;
        }
        self.attrs
            .iter()
            .find(|(k, _)| k.as_str() == name || k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// Insert or replace an attribute value and update derived flags.
    pub fn set_attr(&mut self, name: &str, value: String) {
        if name.eq_ignore_ascii_case("disabled") {
            self.disabled = true;
        }
        if name.eq_ignore_ascii_case("value") && self.value.is_none() {
            self.value = Some(value.clone());
        }
        if let Some((_, existing)) = self
            .attrs
            .iter_mut()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
        {
            *existing = value;
        } else {
            let key = if name.bytes().any(|b| b.is_ascii_uppercase()) {
                name.to_ascii_lowercase()
            } else {
                name.to_owned()
            };
            self.attrs.push((key, value));
        }
    }

    /// Remove an attribute by ASCII case-insensitive name and update derived flags.
    pub fn remove_attr(&mut self, name: &str) -> bool {
        let before = self.attrs.len();
        self.attrs.retain(|(k, _)| !k.eq_ignore_ascii_case(name));
        let removed = self.attrs.len() < before;
        if removed && name.eq_ignore_ascii_case("disabled") {
            self.disabled = false;
        }
        removed
    }
}

/// Generational slab-backed DOM tree with free-list slot reuse.
#[derive(Debug, Clone)]
pub struct SlabDom {
    pub(crate) slots: Vec<Option<NodeSlot>>,
    generations: Vec<u32>,
    free_list: Vec<u32>,
    document_slot: u32,
    live_count: usize,
    quirks_mode: QuirksMode,
    pub(crate) mutation_epoch: u64,
    pub(crate) style_slots: Vec<u32>,
    pub(crate) style_epoch: u64,
    pub(crate) has_element_in_style: bool,
    pub(crate) style_dirty_roots: Vec<u32>,
    pub(crate) style_full_dirty: bool,
    pub(crate) index_tracker: crate::dom_ops::DomIndexTracker,
}

impl Default for SlabDom {
    fn default() -> Self {
        Self::new()
    }
}

impl SlabDom {
    /// Create an empty `SlabDom` containing a single root `Document` node.
    #[must_use]
    pub fn new() -> Self {
        let mut dom = Self {
            slots: Vec::new(),
            generations: Vec::new(),
            free_list: Vec::new(),
            document_slot: 0,
            live_count: 0,
            quirks_mode: QuirksMode::NoQuirks,
            mutation_epoch: 0,
            style_slots: Vec::new(),
            style_epoch: 0,
            has_element_in_style: false,
            style_dirty_roots: Vec::new(),
            style_full_dirty: true,
            index_tracker: crate::dom_ops::DomIndexTracker::default(),
        };
        dom.document_slot = dom.alloc_slot(NodeKind::Document, Vec::new());
        dom
    }

    /// Return the root document slot index.
    #[must_use]
    pub fn document_slot(&self) -> u32 {
        self.document_slot
    }

    /// Return the number of live allocated nodes.
    #[must_use]
    pub fn len(&self) -> usize {
        self.live_count
    }

    /// Return the total number of backing slot entries, including freed slots.
    #[must_use]
    pub fn slot_capacity(&self) -> usize {
        self.slots.len()
    }

    /// Return `true` when zero live nodes are stored.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.live_count == 0
    }

    /// Return the current quirks mode recorded during parsing.
    #[must_use]
    pub fn quirks_mode(&self) -> QuirksMode {
        self.quirks_mode
    }

    /// Return the monotonic mutation epoch incremented on every DOM write.
    #[must_use]
    pub fn mutation_epoch(&self) -> u64 {
        self.mutation_epoch
    }

    /// Increment the monotonic mutation epoch to invalidate derived caches.
    pub fn bump_mutation_epoch(&mut self) {
        self.mutation_epoch = self.mutation_epoch.wrapping_add(1);
    }

    /// Return a reference to the live slot at `slot_index`.
    #[must_use]
    pub fn get(&self, slot_index: u32) -> Option<&NodeSlot> {
        self.slots.get(slot_index as usize)?.as_ref()
    }

    /// Return a mutable reference to the live slot at `slot_index`.
    #[must_use]
    pub fn get_mut(&mut self, slot_index: u32) -> Option<&mut NodeSlot> {
        let _ = self.slots.get(slot_index as usize)?.as_ref()?;
        let affects_style = !self.style_slots.is_empty() && self.slot_affects_style(slot_index);
        self.mutation_epoch = self.mutation_epoch.wrapping_add(1);
        if affects_style {
            self.style_epoch = self.style_epoch.wrapping_add(1);
            self.style_full_dirty = true;
            self.style_dirty_roots.clear();
        } else {
            self.mark_style_dirty(slot_index);
        }
        self.slots.get_mut(slot_index as usize)?.as_mut()
    }

    /// Return a reference to `slot_index` only when its live `generation` matches.
    #[must_use]
    pub fn get_checked(&self, slot_index: u32, generation: u32) -> Option<&NodeSlot> {
        let slot = self.get(slot_index)?;
        (slot.generation == generation).then_some(slot)
    }

    /// Allocate a new node slot, reusing a freed slot and bumping its generation when available.
    pub fn alloc_slot(&mut self, kind: NodeKind, attrs: Vec<(String, String)>) -> u32 {
        let is_style =
            matches!(&kind, NodeKind::Element { tag } if tag.eq_ignore_ascii_case("style"));
        let disabled = attrs
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("disabled"));
        let value = attrs
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("value"))
            .map(|(_, v)| v.clone());

        let (slot_index, generation) = if let Some(reused) = self.free_list.pop() {
            let gen_entry = &mut self.generations[reused as usize];
            *gen_entry = gen_entry.saturating_add(1);
            (reused, *gen_entry)
        } else {
            let idx = self.slots.len() as u32;
            self.slots.push(None);
            self.generations.push(1);
            (idx, 1)
        };

        self.slots[slot_index as usize] = Some(NodeSlot {
            slot_index,
            generation,
            parent: NO_NODE,
            prev_sibling: NO_NODE,
            next_sibling: NO_NODE,
            children: Vec::new(),
            kind,
            attrs,
            value,
            disabled,
            shadow_root: None,
            shadow_host: None,
        });
        self.live_count = self.live_count.saturating_add(1);
        if is_style {
            self.register_style_slot(slot_index);
        }
        self.bump_mutation_epoch();
        slot_index
    }

    /// Append `child` as the last child of `parent`, detaching from any previous parent.
    pub fn append_child(&mut self, parent: u32, child: u32) {
        let Some(child_parent) = self.get(child).map(|c| c.parent) else {
            return;
        };
        if self.get(parent).is_none() {
            return;
        }
        if child_parent != NO_NODE {
            self.detach(child);
        }
        self.insert_child_at(parent, child, usize::MAX);
    }

    fn slot_links(&self, slot: u32) -> Option<(u32, u32, u32)> {
        self.get(slot)
            .map(|s| (s.parent, s.prev_sibling, s.next_sibling))
    }

    fn endpoint_pos(parent: &NodeSlot, target: u32, prev: u32, next: u32) -> Option<usize> {
        if prev == NO_NODE && parent.children.first() == Some(&target) {
            Some(0)
        } else if next == NO_NODE && parent.children.last() == Some(&target) {
            parent.children.len().checked_sub(1)
        } else {
            None
        }
    }

    fn resolve_insert_positions(
        pslot: &NodeSlot,
        before: u32,
        b_ends: (u32, u32),
        child: Option<(u32, u32, u32)>,
    ) -> (Option<usize>, Option<usize>) {
        let mut bpos = Self::endpoint_pos(pslot, before, b_ends.0, b_ends.1);
        let mut cpos = child.and_then(|(c, p, n)| Self::endpoint_pos(pslot, c, p, n));
        if bpos.is_some() && (child.is_none() || cpos.is_some()) {
            return (bpos, cpos);
        }
        for (idx, &c) in pslot.children.iter().enumerate() {
            if bpos.is_none() && c == before {
                bpos = Some(idx);
            } else if let Some((ch, _, _)) = child
                && cpos.is_none()
                && c == ch
            {
                cpos = Some(idx);
            }
            if bpos.is_some() && (child.is_none() || cpos.is_some()) {
                break;
            }
        }
        (bpos, cpos)
    }

    /// Insert `child` immediately before direct child `before` under `parent`.
    ///
    /// Returns `false` if `child` is missing or `before` is not a direct child of `parent`,
    /// leaving the DOM unchanged.
    pub fn insert_before(&mut self, parent: u32, child: u32, before: u32) -> bool {
        let (Some((cp, cprev, cnext)), Some((bp, bprev, bnext))) =
            (self.slot_links(child), self.slot_links(before))
        else {
            return false;
        };
        if bp != parent {
            return false;
        }
        if child == before || (cp == parent && cnext == before) {
            return true;
        }
        let Some(pslot) = self.get(parent) else {
            return false;
        };
        let same = (cp == parent).then_some((child, cprev, cnext));
        let (Some(mut pos), cpos) =
            Self::resolve_insert_positions(pslot, before, (bprev, bnext), same)
        else {
            return false;
        };
        if let Some(old_pos) = cpos {
            pos = if old_pos < pos { pos - 1 } else { pos };
            self.note_subtree_removed_for_index(parent, child);
            self.unlink_siblings(cprev, cnext);
            if let Some(ps) = self.get_mut(parent)
                && ps.children.get(old_pos) == Some(&child)
            {
                ps.children.remove(old_pos);
            }
            self.set_links(child, NO_NODE, NO_NODE, NO_NODE);
        } else if cp != NO_NODE {
            self.detach(child);
        }
        self.insert_child_at(parent, child, pos);
        true
    }

    fn insert_child_at(&mut self, parent: u32, child: u32, pos: usize) {
        self.note_child_inserted_for_style(parent, child);
        let Some(parent_slot) = self.slots.get_mut(parent as usize).and_then(Option::as_mut) else {
            return;
        };
        let clamped = pos.min(parent_slot.children.len());
        let prev = clamped
            .checked_sub(1)
            .and_then(|i| parent_slot.children.get(i).copied())
            .unwrap_or(NO_NODE);
        let next = parent_slot
            .children
            .get(clamped)
            .copied()
            .unwrap_or(NO_NODE);
        parent_slot.children.insert(clamped, child);
        if prev != NO_NODE
            && let Some(s) = self.slots.get_mut(prev as usize).and_then(Option::as_mut)
        {
            s.next_sibling = child;
        }
        if next != NO_NODE
            && let Some(s) = self.slots.get_mut(next as usize).and_then(Option::as_mut)
        {
            s.prev_sibling = child;
        }
        self.set_links(child, parent, prev, next);
        self.mark_style_dirty(child);
        if prev != NO_NODE || next != NO_NODE {
            self.mark_style_dirty(parent);
        }
    }

    /// Detach `child` from its current parent without freeing it.
    pub fn detach(&mut self, child: u32) {
        let Some((parent, prev, next)) = self.slot_links(child) else {
            return;
        };
        if parent == NO_NODE && prev == NO_NODE && next == NO_NODE {
            return;
        }
        self.unlink_siblings(prev, next);
        if parent != NO_NODE
            && let Some(parent_slot) = self.slots.get_mut(parent as usize).and_then(Option::as_mut)
        {
            if parent_slot.children.last() == Some(&child) {
                parent_slot.children.pop();
            } else if prev == NO_NODE && parent_slot.children.first() == Some(&child) {
                parent_slot.children.remove(0);
            } else if let Some(pos) = parent_slot.children.iter().position(|&c| c == child) {
                parent_slot.children.remove(pos);
            }
            self.mutation_epoch = self.mutation_epoch.wrapping_add(1);
            self.mark_style_dirty(parent);
            self.note_subtree_removed_for_index(parent, child);
        }
        self.set_links(child, NO_NODE, NO_NODE, NO_NODE);
    }

    /// Detach all direct children of `parent` in one pass and return their slot indices.
    pub fn clear_children(&mut self, parent: u32) -> Vec<u32> {
        self.note_children_cleared_for_index(parent);
        let Some(p) = self.slots.get_mut(parent as usize).and_then(Option::as_mut) else {
            return Vec::new();
        };
        let children = std::mem::take(&mut p.children);
        for &child in &children {
            if let Some(s) = self.slots.get_mut(child as usize).and_then(Option::as_mut) {
                (s.parent, s.prev_sibling, s.next_sibling) = (NO_NODE, NO_NODE, NO_NODE);
            }
        }
        if !children.is_empty() {
            self.note_children_cleared_for_style(parent);
            self.mark_style_dirty(parent);
            self.bump_mutation_epoch();
        }
        children
    }

    /// Detach and recursively free `root` and all descendants into the generational free-list.
    pub fn remove_subtree(&mut self, root: u32) -> usize {
        if root == self.document_slot {
            return 0;
        }
        self.detach(root);
        let mut stack = vec![root];
        let mut removed = 0usize;
        while let Some(slot_index) = stack.pop() {
            let Some(slot) = self
                .slots
                .get_mut(slot_index as usize)
                .and_then(Option::take)
            else {
                continue;
            };
            self.note_slot_removed_for_style(&slot, slot_index);
            if let Some(sr) = slot.shadow_root {
                stack.push(sr);
            }
            stack.extend(slot.children);
            self.free_list.push(slot_index);
            self.live_count = self.live_count.saturating_sub(1);
            removed = removed.saturating_add(1);
        }
        if removed > 0 {
            self.bump_mutation_epoch();
        }
        removed
    }

    /// Iterate over all live slots in ascending slot-index order.
    pub fn iter_slots(&self) -> impl Iterator<Item = &NodeSlot> {
        self.slots.iter().filter_map(Option::as_ref)
    }

    fn insert_before_sibling(&mut self, sibling: u32, child: NodeOrText<DomHandle>) {
        let parent = self.get(sibling).map_or(NO_NODE, |s| s.parent);
        if parent == NO_NODE {
            return;
        }

        let (child_slot, insert_at) = match child {
            NodeOrText::AppendNode(handle) => {
                self.detach(handle.slot);
                let Some(pos) = self
                    .get(parent)
                    .and_then(|p| p.children.iter().position(|&c| c == sibling))
                else {
                    return;
                };
                (handle.slot, pos)
            }
            NodeOrText::AppendText(tendril) => {
                let prev_idx = self.get(sibling).map_or(NO_NODE, |s| s.prev_sibling);
                if prev_idx != NO_NODE
                    && let Some(prev_slot) = self.get_mut(prev_idx)
                    && let NodeKind::Text(existing) = &mut prev_slot.kind
                {
                    existing.push_str(&tendril);
                    return;
                }
                let Some(pos) = self
                    .get(parent)
                    .and_then(|p| p.children.iter().position(|&c| c == sibling))
                else {
                    return;
                };
                (
                    self.alloc_slot(NodeKind::Text(tendril.to_string()), Vec::new()),
                    pos,
                )
            }
        };

        self.insert_child_at(parent, child_slot, insert_at);
    }
}

/// Parse an HTML document in `64 KiB` UTF-8 boundary-aligned chunks into a `SlabDom`.
#[must_use]
pub fn parse_html_chunked(html: &str) -> SlabDom {
    let mut dom = SlabDom::new();
    let sink = SlabDomSink::for_document(&mut dom);
    let mut parser = parse_document(sink, html5ever::ParseOpts::default());
    let mut start = 0usize;
    while start < html.len() {
        let mut end = start.saturating_add(HTML_CHUNK_BYTES).min(html.len());
        while end < html.len() && !html.is_char_boundary(end) {
            end = end.saturating_sub(1);
        }
        if end == start {
            break;
        }
        parser.process(StrTendril::from(&html[start..end]));
        start = end;
    }
    parser.finish();
    dom
}

#[derive(Clone, Debug)]
pub(crate) struct DomHandle {
    pub(crate) slot: u32,
    qual_name: QualName,
}

impl DomHandle {
    pub(crate) fn new(slot: u32, qual_name: QualName) -> Self {
        Self { slot, qual_name }
    }
}

fn empty_qual_name() -> QualName {
    QualName::new(None, Namespace::default(), LocalName::from(""))
}

pub(crate) struct SlabDomSink<'a> {
    dom: RefCell<&'a mut SlabDom>,
    document: DomHandle,
    is_fragment: bool,
}

impl<'a> SlabDomSink<'a> {
    pub(crate) fn for_document(dom: &'a mut SlabDom) -> Self {
        let doc_slot = dom.document_slot();
        Self {
            dom: RefCell::new(dom),
            document: DomHandle::new(doc_slot, empty_qual_name()),
            is_fragment: false,
        }
    }

    pub(crate) fn for_fragment(dom: &'a mut SlabDom, frag_root: u32) -> Self {
        Self {
            dom: RefCell::new(dom),
            document: DomHandle::new(frag_root, empty_qual_name()),
            is_fragment: true,
        }
    }
}

fn convert_attrs(attrs: Vec<Attribute>) -> Vec<(String, String)> {
    attrs
        .into_iter()
        .map(|attr| {
            (
                AsRef::<str>::as_ref(&attr.name.local).to_ascii_lowercase(),
                attr.value.to_string(),
            )
        })
        .collect()
}

impl TreeSink for SlabDomSink<'_> {
    type Handle = DomHandle;
    type Output = ();
    type ElemName<'b>
        = &'b QualName
    where
        Self: 'b;

    fn finish(self) -> Self::Output {}

    fn parse_error(&self, _msg: Cow<'static, str>) {}

    fn get_document(&self) -> Self::Handle {
        self.document.clone()
    }

    fn elem_name<'a>(&'a self, target: &'a Self::Handle) -> Self::ElemName<'a> {
        &target.qual_name
    }

    fn create_element(
        &self,
        name: QualName,
        attrs: Vec<Attribute>,
        _flags: ElementFlags,
    ) -> Self::Handle {
        let tag = AsRef::<str>::as_ref(&name.local).to_ascii_lowercase();
        let slot = self
            .dom
            .borrow_mut()
            .alloc_slot(NodeKind::Element { tag }, convert_attrs(attrs));
        DomHandle {
            slot,
            qual_name: name,
        }
    }

    fn create_comment(&self, text: StrTendril) -> Self::Handle {
        let slot = self
            .dom
            .borrow_mut()
            .alloc_slot(NodeKind::Comment(text.to_string()), Vec::new());
        DomHandle {
            slot,
            qual_name: empty_qual_name(),
        }
    }

    fn create_pi(&self, target: StrTendril, data: StrTendril) -> Self::Handle {
        let kind = NodeKind::ProcessingInstruction {
            target: target.to_string(),
            data: data.to_string(),
        };
        let slot = self.dom.borrow_mut().alloc_slot(kind, Vec::new());
        DomHandle {
            slot,
            qual_name: empty_qual_name(),
        }
    }

    fn append(&self, parent: &Self::Handle, child: NodeOrText<Self::Handle>) {
        let mut dom = self.dom.borrow_mut();
        match child {
            NodeOrText::AppendNode(handle) => dom.append_child(parent.slot, handle.slot),
            NodeOrText::AppendText(text) => {
                if let Some(last) = dom
                    .get(parent.slot)
                    .and_then(|p| p.children.last().copied())
                    && let Some(slot) = dom.get_mut(last)
                    && let NodeKind::Text(existing) = &mut slot.kind
                {
                    existing.push_str(&text);
                } else {
                    let slot = dom.alloc_slot(NodeKind::Text(text.to_string()), Vec::new());
                    dom.append_child(parent.slot, slot);
                }
            }
        }
    }

    fn append_based_on_parent_node(
        &self,
        element: &Self::Handle,
        prev_element: &Self::Handle,
        child: NodeOrText<Self::Handle>,
    ) {
        let has_parent = self
            .dom
            .borrow()
            .get(element.slot)
            .is_some_and(|s| s.parent != NO_NODE);
        if has_parent {
            self.append_before_sibling(element, child);
        } else {
            self.append(prev_element, child);
        }
    }

    fn append_doctype_to_document(
        &self,
        name: StrTendril,
        public_id: StrTendril,
        system_id: StrTendril,
    ) {
        if !self.is_fragment {
            self.dom
                .borrow_mut()
                .append_doctype(&name, &public_id, &system_id);
        }
    }

    fn get_template_contents(&self, target: &Self::Handle) -> Self::Handle {
        target.clone()
    }

    fn same_node(&self, x: &Self::Handle, y: &Self::Handle) -> bool {
        x.slot == y.slot
    }

    fn set_quirks_mode(&self, mode: QuirksMode) {
        if self.is_fragment {
            return;
        }
        let mut dom = self.dom.borrow_mut();
        dom.quirks_mode = mode;
        dom.bump_mutation_epoch();
    }

    fn append_before_sibling(&self, sibling: &Self::Handle, new_node: NodeOrText<Self::Handle>) {
        self.dom
            .borrow_mut()
            .insert_before_sibling(sibling.slot, new_node);
    }

    fn add_attrs_if_missing(&self, target: &Self::Handle, attrs: Vec<Attribute>) {
        self.dom
            .borrow_mut()
            .add_attrs_if_missing_slot(target.slot, convert_attrs(attrs));
    }

    fn remove_from_parent(&self, target: &Self::Handle) {
        self.dom.borrow_mut().detach(target.slot);
    }

    fn reparent_children(&self, node: &Self::Handle, new_parent: &Self::Handle) {
        let mut dom = self.dom.borrow_mut();
        let children = dom
            .get(node.slot)
            .map_or_else(Vec::new, |slot| slot.children.clone());
        for child in children {
            dom.append_child(new_parent.slot, child);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_siblings_consistent(dom: &SlabDom, parent: u32) {
        let children = dom.get(parent).expect("parent exists").children.clone();
        for (idx, &child) in children.iter().enumerate() {
            let node = dom.get(child).expect("child exists");
            assert_eq!(node.parent, parent, "parent mismatch for slot {child}");
            let expected_prev = idx.checked_sub(1).map_or(NO_NODE, |i| children[i]);
            let expected_next = children.get(idx + 1).copied().unwrap_or(NO_NODE);
            assert_eq!(
                node.prev_sibling, expected_prev,
                "prev_sibling mismatch for slot {child} under parent {parent}"
            );
            assert_eq!(
                node.next_sibling, expected_next,
                "next_sibling mismatch for slot {child} under parent {parent}"
            );
        }
    }

    fn assert_tree_consistent(dom: &SlabDom) {
        for slot in dom.iter_slots() {
            assert_siblings_consistent(dom, slot.slot_index);
        }
    }

    fn alloc_el(dom: &mut SlabDom, tag: &str) -> u32 {
        dom.alloc_slot(
            NodeKind::Element {
                tag: tag.to_string(),
            },
            Vec::new(),
        )
    }

    #[test]
    fn sibling_links_append_and_insert_before() {
        let mut dom = SlabDom::new();
        let parent = alloc_el(&mut dom, "div");
        let a = alloc_el(&mut dom, "a");
        let b = alloc_el(&mut dom, "b");
        let c = alloc_el(&mut dom, "c");
        let d = alloc_el(&mut dom, "d");
        let e = alloc_el(&mut dom, "e");

        dom.append_child(parent, b);
        assert_siblings_consistent(&dom, parent);
        dom.append_child(parent, d);
        assert_siblings_consistent(&dom, parent);

        assert!(dom.insert_before(parent, a, b));
        assert!(dom.insert_before(parent, c, d));
        assert!(dom.insert_before(parent, e, a));
        dom.append_child(parent, e);

        assert_eq!(
            dom.get(parent).expect("parent").children,
            vec![a, b, c, d, e]
        );
        assert_siblings_consistent(&dom, parent);
    }

    #[test]
    fn sibling_links_detach_remove_and_reparent() {
        let mut dom = SlabDom::new();
        let p1 = alloc_el(&mut dom, "div");
        let p2 = alloc_el(&mut dom, "section");
        let a = alloc_el(&mut dom, "a");
        let b = alloc_el(&mut dom, "b");
        let c = alloc_el(&mut dom, "c");
        let d = alloc_el(&mut dom, "d");

        for &node in &[a, b, c, d] {
            dom.append_child(p1, node);
        }

        // Remove middle (b), start (a), end (d).
        dom.detach(b);
        assert_eq!(dom.get(b).expect("b").prev_sibling, NO_NODE);
        assert_eq!(dom.get(b).expect("b").next_sibling, NO_NODE);
        assert_eq!(dom.get(b).expect("b").parent, NO_NODE);
        assert_siblings_consistent(&dom, p1);

        dom.detach(a);
        assert_eq!(dom.get(a).expect("a").next_sibling, NO_NODE);
        assert_siblings_consistent(&dom, p1);

        dom.remove_subtree(d);
        assert_siblings_consistent(&dom, p1);

        // Re-parent remaining child (c) and re-insert detached nodes into p2.
        dom.append_child(p2, a);
        dom.append_child(p2, c);
        assert!(dom.insert_before(p2, b, c));
        assert_eq!(dom.get(p1).expect("p1").children, Vec::<u32>::new());
        assert_eq!(dom.get(p2).expect("p2").children, vec![a, b, c]);
        assert_tree_consistent(&dom);

        // Re-parenting a node from middle to end of same parent.
        dom.append_child(p2, b);
        assert_eq!(dom.get(p2).expect("p2").children, vec![a, c, b]);
        assert_siblings_consistent(&dom, p2);
    }

    #[test]
    fn sibling_links_after_parse_html_chunked() {
        let html = "<!doctype html><html><body><div><p>one<span>two</span>three</p><!--c--><ul><li>1</li><li>2</li><li>3</li></ul><table><tr><td>cell</td></tr><p>fostered</p></table></div></body></html>";
        let dom = parse_html_chunked(html);
        assert_tree_consistent(&dom);
    }
}
