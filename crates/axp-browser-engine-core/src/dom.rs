//! Generational slab DOM and `64 KiB` chunked `html5ever` `TreeSink`.

use std::borrow::Cow;
use std::cell::RefCell;

use html5ever::parse_document;
use html5ever::tendril::TendrilSink;
use markup5ever::interface::tree_builder::{ElementFlags, NodeOrText, QuirksMode, TreeSink};
use markup5ever::{Attribute, LocalName, Namespace, QualName};
use tendril::StrTendril;

/// Chunk size fed incrementally into `html5ever` (`64 KiB`).
pub const HTML_CHUNK_BYTES: usize = 64 * 1024;

/// Sentinel indicating no parent node slot.
pub const NO_NODE: u32 = u32::MAX;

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
    /// Merged character data text node.
    Text(String),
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
        self.attrs
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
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
            self.attrs.push((name.to_ascii_lowercase(), value));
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
    slots: Vec<Option<NodeSlot>>,
    generations: Vec<u32>,
    free_list: Vec<u32>,
    document_slot: u32,
    live_count: usize,
    quirks_mode: QuirksMode,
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

    /// Return a reference to the live slot at `slot_index`.
    #[must_use]
    pub fn get(&self, slot_index: u32) -> Option<&NodeSlot> {
        self.slots.get(slot_index as usize)?.as_ref()
    }

    /// Return a mutable reference to the live slot at `slot_index`.
    #[must_use]
    pub fn get_mut(&mut self, slot_index: u32) -> Option<&mut NodeSlot> {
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
            children: Vec::new(),
            kind,
            attrs,
            value,
            disabled,
        });
        self.live_count = self.live_count.saturating_add(1);
        slot_index
    }

    /// Append `child` as the last child of `parent`, detaching from any previous parent.
    pub fn append_child(&mut self, parent: u32, child: u32) {
        self.detach(child);
        if let Some(child_slot) = self.get_mut(child) {
            child_slot.parent = parent;
        }
        if let Some(parent_slot) = self.get_mut(parent) {
            parent_slot.children.push(child);
        }
    }

    /// Insert `child` immediately before direct child `before` under `parent`.
    ///
    /// Returns `false` if `child` is missing or `before` is not a direct child of `parent`,
    /// leaving the DOM unchanged.
    pub fn insert_before(&mut self, parent: u32, child: u32, before: u32) -> bool {
        if self.get(child).is_none() {
            return false;
        }
        let Some(before_is_child) = self.get(parent).map(|p| p.children.contains(&before)) else {
            return false;
        };
        if !before_is_child {
            return false;
        }
        if child == before {
            return true;
        }
        self.detach(child);
        let Some(pos) = self
            .get(parent)
            .and_then(|p| p.children.iter().position(|&c| c == before))
        else {
            return false;
        };
        if let Some(child_slot) = self.get_mut(child) {
            child_slot.parent = parent;
        }
        if let Some(parent_slot) = self.get_mut(parent) {
            let clamped = pos.min(parent_slot.children.len());
            parent_slot.children.insert(clamped, child);
        }
        true
    }

    /// Detach `child` from its current parent without freeing it.
    pub fn detach(&mut self, child: u32) {
        let parent = self.get(child).map_or(NO_NODE, |slot| slot.parent);
        if parent != NO_NODE
            && let Some(parent_slot) = self.get_mut(parent)
        {
            parent_slot.children.retain(|&c| c != child);
        }
        if let Some(child_slot) = self.get_mut(child) {
            child_slot.parent = NO_NODE;
        }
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
            stack.extend(slot.children);
            self.free_list.push(slot_index);
            self.live_count = self.live_count.saturating_sub(1);
            removed = removed.saturating_add(1);
        }
        removed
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
                NodeKind::Element { .. } | NodeKind::Document => {
                    for &child in slot.children.iter().rev() {
                        stack.push(child);
                    }
                }
                NodeKind::Comment(_) => {}
            }
        }
        out
    }

    /// Iterate over all live slots in ascending slot-index order.
    pub fn iter_slots(&self) -> impl Iterator<Item = &NodeSlot> {
        self.slots.iter().filter_map(Option::as_ref)
    }

    /// Find the last child of `parent` if it is a text node and append `text` to it.
    fn try_merge_tail_text(&mut self, parent: u32, text: &str) -> bool {
        let last_child = self.get(parent).and_then(|p| p.children.last().copied());
        if let Some(last_idx) = last_child
            && let Some(slot) = self.get_mut(last_idx)
            && let NodeKind::Text(existing) = &mut slot.kind
        {
            existing.push_str(text);
            return true;
        }
        false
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
                let Some(pos) = self
                    .get(parent)
                    .and_then(|p| p.children.iter().position(|&c| c == sibling))
                else {
                    return;
                };
                if pos > 0
                    && let Some(prev_idx) = self.get(parent).map(|p| p.children[pos - 1])
                    && let Some(prev_slot) = self.get_mut(prev_idx)
                    && let NodeKind::Text(existing) = &mut prev_slot.kind
                {
                    existing.push_str(&tendril);
                    return;
                }
                (
                    self.alloc_slot(NodeKind::Text(tendril.to_string()), Vec::new()),
                    pos,
                )
            }
        };

        if let Some(slot) = self.get_mut(child_slot) {
            slot.parent = parent;
        }
        if let Some(parent_slot) = self.get_mut(parent) {
            let clamped = insert_at.min(parent_slot.children.len());
            parent_slot.children.insert(clamped, child_slot);
        }
    }
}

/// Convert a UTF-16 code-unit offset inside `text` into its exact UTF-8 byte offset.
///
/// Returns `None` if `utf16_offset` splits a surrogate pair or exceeds the string length.
#[must_use]
pub fn utf16_to_utf8_offset(text: &str, utf16_offset: usize) -> Option<usize> {
    let mut units = 0usize;
    for (byte_idx, ch) in text.char_indices() {
        if units == utf16_offset {
            return Some(byte_idx);
        }
        units = units.saturating_add(ch.len_utf16());
        if units > utf16_offset {
            return None;
        }
    }
    (units == utf16_offset).then_some(text.len())
}

/// Convert a UTF-8 byte offset inside `text` into its exact UTF-16 code-unit offset.
///
/// Returns `None` if `utf8_offset` is out of bounds or not on a UTF-8 char boundary.
#[must_use]
pub fn utf8_to_utf16_offset(text: &str, utf8_offset: usize) -> Option<usize> {
    let prefix = text.get(..utf8_offset)?;
    Some(prefix.encode_utf16().count())
}

/// Parse an HTML document in `64 KiB` UTF-8 boundary-aligned chunks into a `SlabDom`.
#[must_use]
pub fn parse_html_chunked(html: &str) -> SlabDom {
    let sink = SlabTreeSink::new();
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
    parser.finish()
}

#[derive(Clone, Debug)]
struct DomHandle {
    slot: u32,
    qual_name: QualName,
}

fn empty_qual_name() -> QualName {
    QualName::new(None, Namespace::default(), LocalName::from(""))
}

struct SlabTreeSink {
    dom: RefCell<SlabDom>,
    document: DomHandle,
}

impl SlabTreeSink {
    fn new() -> Self {
        let dom = SlabDom::new();
        let document = DomHandle {
            slot: dom.document_slot(),
            qual_name: empty_qual_name(),
        };
        Self {
            dom: RefCell::new(dom),
            document,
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

impl TreeSink for SlabTreeSink {
    type Handle = DomHandle;
    type Output = SlabDom;
    type ElemName<'a> = &'a QualName;

    fn finish(self) -> Self::Output {
        self.dom.into_inner()
    }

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
        let slot = self
            .dom
            .borrow_mut()
            .alloc_slot(NodeKind::Comment(format!("{target} {data}")), Vec::new());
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
                if !dom.try_merge_tail_text(parent.slot, &text) {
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
        _name: StrTendril,
        _public_id: StrTendril,
        _system_id: StrTendril,
    ) {
    }

    fn get_template_contents(&self, target: &Self::Handle) -> Self::Handle {
        target.clone()
    }

    fn same_node(&self, x: &Self::Handle, y: &Self::Handle) -> bool {
        x.slot == y.slot
    }

    fn set_quirks_mode(&self, mode: QuirksMode) {
        self.dom.borrow_mut().quirks_mode = mode;
    }

    fn append_before_sibling(&self, sibling: &Self::Handle, new_node: NodeOrText<Self::Handle>) {
        self.dom
            .borrow_mut()
            .insert_before_sibling(sibling.slot, new_node);
    }

    fn add_attrs_if_missing(&self, target: &Self::Handle, attrs: Vec<Attribute>) {
        let mut dom = self.dom.borrow_mut();
        if let Some(slot) = dom.get_mut(target.slot) {
            for attr in attrs {
                let name = AsRef::<str>::as_ref(&attr.name.local).to_ascii_lowercase();
                if slot.attr(&name).is_none() {
                    slot.set_attr(&name, attr.value.to_string());
                }
            }
        }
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
