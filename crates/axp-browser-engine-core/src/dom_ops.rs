//! Read, ancestor-traversal, shadow-root, and text-extraction helpers for [`SlabDom`].

use html5ever::ParseOpts;
use html5ever::driver::parse_fragment_for_element;
use html5ever::tendril::TendrilSink;
use markup5ever::{LocalName, Namespace, QualName};

use crate::dom::{DomHandle, NO_NODE, NodeKind, NodeSlot, ShadowMode, SlabDom, SlabDomSink};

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

    pub(crate) fn note_child_inserted_for_style(&mut self, parent: u32, child: u32) {
        if !self.style_slots.is_empty()
            && self
                .get(parent)
                .is_some_and(|p| p.tag().is_some_and(|t| t.eq_ignore_ascii_case("style")))
            && self
                .get(child)
                .is_some_and(|c| matches!(c.kind, NodeKind::Element { .. }))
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
            NodeKind::Text(text) => return text.clone(),
            NodeKind::Comment(_) => return String::new(),
            NodeKind::Element { .. } | NodeKind::Document | NodeKind::ShadowRoot(_) => {
                match root.children.as_slice() {
                    [] => return String::new(),
                    [only] => {
                        if let Some(child) = self.get(*only)
                            && let NodeKind::Text(text) = &child.kind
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

const MAX_SIMPLE_HTML_BYTES: usize = 65_536;
const MAX_SIMPLE_HTML_DEPTH: usize = 128;

enum SimpleNode<'a> {
    Element {
        tag: &'static str,
        attrs: Vec<(String, &'a str)>,
        children: Vec<usize>,
    },
    Text(&'a str),
}

fn classify_safe_tag(raw: &str) -> Option<(&'static str, bool)> {
    const VOID_TAGS: &[&str] = &["input", "br", "hr", "img"];
    const CONTAINER_TAGS: &[&str] = &[
        "div", "span", "li", "ul", "ol", "label", "button", "a", "p", "header", "footer",
        "section", "main", "nav", "article", "aside", "h1", "h2", "h3", "h4", "h5", "h6", "strong",
        "em", "b", "i", "small", "code", "pre",
    ];
    for &tag in VOID_TAGS {
        if raw.eq_ignore_ascii_case(tag) {
            return Some((tag, true));
        }
    }
    for &tag in CONTAINER_TAGS {
        if raw.eq_ignore_ascii_case(tag) {
            return Some((tag, false));
        }
    }
    None
}

fn is_safe_fragment_context(context_tag: &str) -> bool {
    if context_tag.eq_ignore_ascii_case("body") || context_tag.eq_ignore_ascii_case("form") {
        return true;
    }
    matches!(classify_safe_tag(context_tag), Some((_, false)))
}

fn is_block_tag(tag: &str) -> bool {
    matches!(
        tag,
        "div"
            | "p"
            | "ul"
            | "ol"
            | "li"
            | "header"
            | "footer"
            | "section"
            | "main"
            | "nav"
            | "article"
            | "aside"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "pre"
            | "hr"
    )
}

fn is_heading_tag(tag: &str) -> bool {
    matches!(tag, "h1" | "h2" | "h3" | "h4" | "h5" | "h6")
}

fn node_tag<'a>(nodes: &'a [SimpleNode<'_>], idx: usize) -> Option<&'a str> {
    match nodes.get(idx)? {
        SimpleNode::Element { tag, .. } => Some(tag),
        SimpleNode::Text(_) => None,
    }
}

fn would_auto_close(open_stack: &[usize], nodes: &[SimpleNode<'_>], new_tag: &str) -> bool {
    if matches!(new_tag, "a" | "button") {
        return open_stack
            .iter()
            .any(|&idx| node_tag(nodes, idx) == Some(new_tag));
    }
    if new_tag == "li" {
        for &idx in open_stack.iter().rev() {
            match node_tag(nodes, idx) {
                Some("li") => return true,
                Some("ul" | "ol") => return false,
                _ => {}
            }
        }
        return false;
    }
    let Some(&top) = open_stack.last() else {
        return false;
    };
    let top_tag = node_tag(nodes, top);
    if top_tag == Some("p") && is_block_tag(new_tag) {
        return true;
    }
    is_heading_tag(new_tag) && top_tag.is_some_and(is_heading_tag)
}

fn skip_ascii_ws(bytes: &[u8], pos: &mut usize) {
    while let Some(&b) = bytes.get(*pos) {
        if matches!(b, b' ' | b'\t' | b'\n' | b'\x0c') {
            *pos = pos.saturating_add(1);
        } else {
            break;
        }
    }
}

fn parse_attr_name(bytes: &[u8], html: &str, pos: &mut usize) -> Option<String> {
    let start = *pos;
    let first = *bytes.get(start)?;
    if !(first.is_ascii_alphabetic() || first == b'_' || first == b':') {
        return None;
    }
    *pos = pos.saturating_add(1);
    while let Some(&b) = bytes.get(*pos) {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b':' | b'.') {
            *pos = pos.saturating_add(1);
        } else {
            break;
        }
    }
    let raw = html.get(start..*pos)?;
    if raw.bytes().any(|b| b.is_ascii_uppercase()) {
        Some(raw.to_ascii_lowercase())
    } else {
        Some(raw.to_owned())
    }
}

fn parse_simple_attrs<'a>(
    bytes: &[u8],
    html: &'a str,
    pos: &mut usize,
) -> Option<(Vec<(String, &'a str)>, bool)> {
    let mut attrs: Vec<(String, &'a str)> = Vec::new();
    loop {
        skip_ascii_ws(bytes, pos);
        let b = *bytes.get(*pos)?;
        if b == b'>' {
            *pos = pos.saturating_add(1);
            return Some((attrs, false));
        }
        if b == b'/' {
            if bytes.get(pos.saturating_add(1)) == Some(&b'>') {
                *pos = pos.saturating_add(2);
                return Some((attrs, true));
            }
            return None;
        }
        let name = parse_attr_name(bytes, html, pos)?;
        if attrs.iter().any(|(k, _)| k == &name) {
            return None;
        }
        skip_ascii_ws(bytes, pos);
        let value = if bytes.get(*pos) == Some(&b'=') {
            *pos = pos.saturating_add(1);
            skip_ascii_ws(bytes, pos);
            let quote = *bytes.get(*pos)?;
            if quote != b'"' && quote != b'\'' {
                return None;
            }
            *pos = pos.saturating_add(1);
            let val_start = *pos;
            while let Some(&vb) = bytes.get(*pos) {
                if vb == quote {
                    break;
                }
                *pos = pos.saturating_add(1);
            }
            let val = html.get(val_start..*pos)?;
            if bytes.get(*pos) != Some(&quote) {
                return None;
            }
            *pos = pos.saturating_add(1);
            if !matches!(
                bytes.get(*pos),
                Some(b' ' | b'\t' | b'\n' | b'\x0c' | b'>' | b'/')
            ) {
                return None;
            }
            val
        } else {
            ""
        };
        attrs.push((name, value));
    }
}

fn push_simple_child(
    nodes: &mut [SimpleNode<'_>],
    open_stack: &[usize],
    roots: &mut Vec<usize>,
    child_idx: usize,
) {
    if let Some(&parent_idx) = open_stack.last()
        && let Some(SimpleNode::Element { children, .. }) = nodes.get_mut(parent_idx)
    {
        children.push(child_idx);
    } else {
        roots.push(child_idx);
    }
}

fn parse_tag_name_end(bytes: &[u8], start: usize) -> usize {
    let mut end = start;
    while let Some(&b) = bytes.get(end) {
        if b.is_ascii_alphanumeric() {
            end = end.saturating_add(1);
        } else {
            break;
        }
    }
    end
}

fn parse_simple_close_tag(
    bytes: &[u8],
    html: &str,
    pos: &mut usize,
    nodes: &[SimpleNode<'_>],
    open_stack: &mut Vec<usize>,
) -> Option<()> {
    *pos = pos.saturating_add(2);
    let name_start = *pos;
    let name_end = parse_tag_name_end(bytes, name_start);
    if name_end == name_start {
        return None;
    }
    let raw_name = html.get(name_start..name_end)?;
    *pos = name_end;
    skip_ascii_ws(bytes, pos);
    if bytes.get(*pos) != Some(&b'>') {
        return None;
    }
    *pos = pos.saturating_add(1);
    let top_idx = open_stack.pop()?;
    let top_tag = node_tag(nodes, top_idx)?;
    if !raw_name.eq_ignore_ascii_case(top_tag) {
        return None;
    }
    Some(())
}

fn parse_simple_open_tag<'a>(
    bytes: &[u8],
    html: &'a str,
    pos: &mut usize,
    nodes: &mut Vec<SimpleNode<'a>>,
    open_stack: &mut Vec<usize>,
    roots: &mut Vec<usize>,
) -> Option<()> {
    let name_start = pos.saturating_add(1);
    let name_end = parse_tag_name_end(bytes, name_start);
    if name_end == name_start {
        return None;
    }
    let raw_name = html.get(name_start..name_end)?;
    let (tag, is_void) = classify_safe_tag(raw_name)?;
    *pos = name_end;
    let next_b = *bytes.get(*pos)?;
    if !(matches!(next_b, b' ' | b'\t' | b'\n' | b'\x0c' | b'>' | b'/')) {
        return None;
    }
    if would_auto_close(open_stack, nodes, tag) {
        return None;
    }
    let (attrs, self_closing) = parse_simple_attrs(bytes, html, pos)?;
    if self_closing && !is_void {
        return None;
    }
    if tag == "pre" && bytes.get(*pos) == Some(&b'\n') {
        return None;
    }
    if !is_void && open_stack.len() >= MAX_SIMPLE_HTML_DEPTH {
        return None;
    }
    let node_idx = nodes.len();
    nodes.push(SimpleNode::Element {
        tag,
        attrs,
        children: Vec::new(),
    });
    push_simple_child(nodes, open_stack, roots, node_idx);
    if !is_void {
        open_stack.push(node_idx);
    }
    Some(())
}

fn materialize_simple_nodes(
    dom: &mut SlabDom,
    nodes: &[SimpleNode<'_>],
    roots: &[usize],
    parent_slot: u32,
) -> Vec<u32> {
    let mut slot_map = Vec::with_capacity(nodes.len());
    for node in nodes {
        let slot = match node {
            SimpleNode::Element { tag, attrs, .. } => {
                let owned_attrs = attrs
                    .iter()
                    .map(|(k, v)| (k.clone(), (*v).to_owned()))
                    .collect();
                dom.alloc_slot(
                    NodeKind::Element {
                        tag: (*tag).to_owned(),
                    },
                    owned_attrs,
                )
            }
            SimpleNode::Text(text) => {
                dom.alloc_slot(NodeKind::Text((*text).to_owned()), Vec::new())
            }
        };
        slot_map.push(slot);
    }
    for (idx, node) in nodes.iter().enumerate() {
        if let SimpleNode::Element { children, .. } = node
            && let Some(&parent) = slot_map.get(idx)
        {
            for &child_idx in children {
                if let Some(&child_slot) = slot_map.get(child_idx) {
                    dom.append_child(parent, child_slot);
                }
            }
        }
    }
    let mut top_slots = Vec::with_capacity(roots.len());
    for &root_idx in roots {
        if let Some(&root_slot) = slot_map.get(root_idx) {
            if parent_slot != NO_NODE {
                dom.append_child(parent_slot, root_slot);
            }
            top_slots.push(root_slot);
        }
    }
    top_slots
}

/// Fast path for balanced ASCII HTML fragments without entities, comments, or
/// processing instructions.
///
/// Validates the entire fragment into a temporary arena before mutating `dom`.
/// Returns `None` on any bailout so the caller falls through to `html5ever`.
fn try_parse_simple_html_fragment(
    dom: &mut SlabDom,
    parent_slot: u32,
    html: &str,
) -> Option<Vec<u32>> {
    if html.len() > MAX_SIMPLE_HTML_BYTES
        || html.contains('&')
        || html.contains("<!")
        || html.contains("<?")
        || html.bytes().any(|b| b == b'\0' || b == b'\r')
    {
        return None;
    }
    let bytes = html.as_bytes();
    let mut nodes: Vec<SimpleNode<'_>> = Vec::new();
    let mut open_stack: Vec<usize> = Vec::new();
    let mut roots: Vec<usize> = Vec::new();
    let mut pos = 0usize;

    while pos < bytes.len() {
        if bytes.get(pos) == Some(&b'<') {
            if bytes.get(pos.saturating_add(1)) == Some(&b'/') {
                parse_simple_close_tag(bytes, html, &mut pos, &nodes, &mut open_stack)?;
            } else {
                parse_simple_open_tag(bytes, html, &mut pos, &mut nodes, &mut open_stack, &mut roots)?;
            }
        } else {
            let text_start = pos;
            while pos < bytes.len() && bytes.get(pos) != Some(&b'<') {
                pos = pos.saturating_add(1);
            }
            let text = html.get(text_start..pos)?;
            let idx = nodes.len();
            nodes.push(SimpleNode::Text(text));
            push_simple_child(&mut nodes, &open_stack, &mut roots, idx);
        }
    }

    if !open_stack.is_empty() {
        return None;
    }
    Some(materialize_simple_nodes(dom, &nodes, &roots, parent_slot))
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
}
