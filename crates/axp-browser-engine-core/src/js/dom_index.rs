//! Epoch-keyed DOM lookup index and indexed selector/descendant query helpers.

use std::borrow::Cow;
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

const FX_SEED: u64 = 0x517c_c1b7_2722_0a95;

/// Fast, non-cryptographic hasher for internal engine lookup tables.
#[derive(Default)]
pub(crate) struct FxHasher(u64);

impl FxHasher {
    #[inline]
    fn add_to_hash(&mut self, word: u64) {
        self.0 = (self.0.rotate_left(5) ^ word).wrapping_mul(FX_SEED);
    }
}

impl Hasher for FxHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let (chunks, rem) = bytes.as_chunks::<8>();
        for &chunk in chunks {
            self.add_to_hash(u64::from_ne_bytes(chunk));
        }
        if !rem.is_empty() {
            let mut buf = [0u8; 8];
            if let Some(dst) = buf.get_mut(..rem.len()) {
                dst.copy_from_slice(rem);
            }
            self.add_to_hash(u64::from_ne_bytes(buf));
        }
    }

    #[inline]
    fn write_u8(&mut self, i: u8) {
        self.add_to_hash(u64::from(i));
    }

    #[inline]
    fn write_u16(&mut self, i: u16) {
        self.add_to_hash(u64::from(i));
    }

    #[inline]
    fn write_u32(&mut self, i: u32) {
        self.add_to_hash(u64::from(i));
    }

    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.add_to_hash(i);
    }

    #[inline]
    fn write_usize(&mut self, i: usize) {
        self.add_to_hash(i as u64);
    }
}

/// [`BuildHasherDefault`] alias using [`FxHasher`].
pub(crate) type FxBuildHasher = BuildHasherDefault<FxHasher>;
/// [`HashMap`] alias using [`FxHasher`] for non-adversarial internal tables.
pub(crate) type FxHashMap<K, V> = HashMap<K, V, FxBuildHasher>;

use crate::css::{Selector, SelectorList, selector_list_matches_with_scope};
use crate::dom::{NO_NODE, NodeKind, NodeSlot, ShadowMode, SlabDom};
use crate::js::element::ElementHandle;

const MAX_TRAVERSAL_NODES: usize = 65_536;

/// Minimum live DOM node count at which [`DomLookupIndex`] builds on the first
/// query of an epoch and element-scoped queries use indexed candidate lookup.
pub(crate) const LARGE_DOM_INDEX_THRESHOLD: usize = 256;

/// Fast-path representation of a single simple CSS selector (`#id`, `.class`, or `tag`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SimpleSelector<'a> {
    Id(&'a str),
    Class(&'a str),
    Tag(&'a str),
}

/// Classify `sel` as a single simple selector when it contains only ASCII identifier chars.
#[must_use]
pub(crate) fn classify_simple_selector(sel: &str) -> Option<SimpleSelector<'_>> {
    let is_ident = |s: &str, allow_underscore: bool| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || (allow_underscore && b == b'_'))
    };
    if let Some(id) = sel.strip_prefix('#') {
        return is_ident(id, true).then_some(SimpleSelector::Id(id));
    }
    if let Some(cls) = sel.strip_prefix('.') {
        return is_ident(cls, true).then_some(SimpleSelector::Class(cls));
    }
    is_ident(sel, false).then_some(SimpleSelector::Tag(sel))
}

/// Match an element slot directly against a [`SimpleSelector`].
#[must_use]
#[inline]
pub(crate) fn simple_selector_matches(slot: &NodeSlot, simple: SimpleSelector<'_>) -> bool {
    match simple {
        SimpleSelector::Id(id) => slot.attr("id") == Some(id),
        SimpleSelector::Class(cls) => slot
            .attr("class")
            .is_some_and(|c| c.split_ascii_whitespace().any(|t| t == cls)),
        SimpleSelector::Tag(tag) => slot.tag().is_some_and(|t| t.eq_ignore_ascii_case(tag)),
    }
}

/// Convert a connected slot index into an [`ElementHandle`] scoped to `doc_id`.
#[must_use]
pub(crate) fn slot_to_handle(
    dom: &SlabDom,
    slot: u32,
    doc_id: Option<u32>,
) -> Option<ElementHandle> {
    let node = dom.get(slot)?;
    Some(ElementHandle {
        slot: node.slot_index,
        generation: node.generation,
        doc_id,
    })
}

/// Return `true` when `slot` is reachable from `dom.document_slot()` via direct
/// parent links without crossing a closed shadow root.
#[must_use]
pub(crate) fn is_connected_to_document(dom: &SlabDom, slot: u32) -> bool {
    let doc_slot = dom.document_slot();
    let mut cur = slot;
    let max_hops = dom.slot_capacity().max(1);
    for _ in 0..max_hops {
        if cur == doc_slot {
            return true;
        }
        let Some(node) = dom.get(cur) else {
            return false;
        };
        if matches!(node.kind, NodeKind::ShadowRoot(ShadowMode::Closed)) || node.parent == NO_NODE {
            return false;
        }
        cur = node.parent;
    }
    false
}

/// Return `true` when `candidate` is a strict descendant of `root_slot` via
/// parent links (never `root_slot` itself and never crossing a closed shadow root).
#[must_use]
pub(crate) fn is_descendant_of(dom: &SlabDom, candidate: u32, root_slot: u32) -> bool {
    if candidate == root_slot {
        return false;
    }
    let Some(mut cur) = dom.get(candidate).map(|n| n.parent) else {
        return false;
    };
    let max_hops = dom.slot_capacity().max(1);
    for _ in 0..max_hops {
        if cur == NO_NODE {
            return false;
        }
        if cur == root_slot {
            return true;
        }
        let Some(node) = dom.get(cur) else {
            return false;
        };
        if matches!(node.kind, NodeKind::ShadowRoot(ShadowMode::Closed)) {
            return false;
        }
        cur = node.parent;
    }
    false
}

/// Lazy `mutation_epoch`-keyed lookup index for connected element nodes in document order.
#[derive(Debug, Default)]
pub(crate) struct DomLookupIndex {
    epoch: u64,
    doc_gen: Option<u32>,
    doc_slot: u32,
    built: bool,
    last_query_epoch: u64,
    queries_on_epoch: u32,
    stack: Vec<u32>,
    pub(crate) by_id: FxHashMap<String, Vec<u32>>,
    pub(crate) by_tag: FxHashMap<String, Vec<u32>>,
    pub(crate) by_class: FxHashMap<String, Vec<u32>>,
}

fn push_index_entry(map: &mut FxHashMap<String, Vec<u32>>, key: &str, idx: u32, dedup_last: bool) {
    if let Some(list) = map.get_mut(key) {
        if !dedup_last || list.last() != Some(&idx) {
            list.push(idx);
        }
    } else {
        map.insert(key.to_owned(), vec![idx]);
    }
}

const PRUNE_MAP_THRESHOLD: usize = 256;

fn prune_if_sparse(map: &mut FxHashMap<String, Vec<u32>>) {
    if map.len() > PRUNE_MAP_THRESHOLD {
        let empty = map.values().filter(|v| v.is_empty()).count();
        if empty.saturating_mul(2) >= map.len() {
            map.retain(|_, v| !v.is_empty());
        }
    }
}

impl DomLookupIndex {
    #[must_use]
    pub(crate) fn is_fresh(&self, epoch: u64, doc_gen: Option<u32>, doc_slot: u32) -> bool {
        self.built && self.epoch == epoch && self.doc_gen == doc_gen && self.doc_slot == doc_slot
    }

    pub(crate) fn prepare_query(&mut self, dom: &SlabDom, doc_gen: Option<u32>) -> bool {
        let (epoch, doc_slot) = (dom.mutation_epoch(), dom.document_slot());
        if self.is_fresh(epoch, doc_gen, doc_slot) {
            return true;
        }
        if self.last_query_epoch == epoch && self.doc_gen == doc_gen && self.doc_slot == doc_slot {
            self.queries_on_epoch = self.queries_on_epoch.saturating_add(1);
        } else {
            self.last_query_epoch = epoch;
            self.doc_gen = doc_gen;
            self.doc_slot = doc_slot;
            self.queries_on_epoch = 1;
        }
        if dom.len() < LARGE_DOM_INDEX_THRESHOLD && self.queries_on_epoch < 2 {
            return false;
        }
        self.rebuild(dom, doc_gen);
        true
    }

    fn index_element(&mut self, idx: u32, tag: &str, slot: &NodeSlot) {
        let lower: Cow<'_, str> = if tag.bytes().any(|b| b.is_ascii_uppercase()) {
            Cow::Owned(tag.to_ascii_lowercase())
        } else {
            Cow::Borrowed(tag)
        };
        push_index_entry(&mut self.by_tag, lower.as_ref(), idx, false);
        if let Some(id) = slot.attr("id") {
            push_index_entry(&mut self.by_id, id, idx, false);
        }
        if let Some(cls) = slot.attr("class") {
            for token in cls.split_ascii_whitespace() {
                push_index_entry(&mut self.by_class, token, idx, true);
            }
        }
    }

    pub(crate) fn rebuild(&mut self, dom: &SlabDom, doc_gen: Option<u32>) {
        self.epoch = dom.mutation_epoch();
        self.doc_gen = doc_gen;
        self.doc_slot = dom.document_slot();
        self.built = true;
        self.by_id.values_mut().for_each(Vec::clear);
        self.by_tag.values_mut().for_each(Vec::clear);
        self.by_class.values_mut().for_each(Vec::clear);

        self.stack.clear();
        self.stack.push(self.doc_slot);
        let mut visited = 0usize;
        while let Some(idx) = self.stack.pop() {
            if visited >= MAX_TRAVERSAL_NODES {
                break;
            }
            let Some(slot) = dom.get(idx) else {
                continue;
            };
            visited = visited.saturating_add(1);
            if matches!(slot.kind, NodeKind::ShadowRoot(ShadowMode::Closed)) {
                continue;
            }
            if let NodeKind::Element { tag } = &slot.kind {
                self.index_element(idx, tag, slot);
            }
            self.stack.extend(slot.children.iter().rev().copied());
        }
        prune_if_sparse(&mut self.by_id);
        prune_if_sparse(&mut self.by_tag);
        prune_if_sparse(&mut self.by_class);
    }

    #[must_use]
    pub(crate) fn first_simple(&self, simple: SimpleSelector<'_>) -> Option<u32> {
        self.all_simple(simple, 1).first().copied()
    }

    #[must_use]
    pub(crate) fn all_simple(&self, simple: SimpleSelector<'_>, limit: usize) -> &[u32] {
        let slice = match simple {
            SimpleSelector::Id(id) => self.by_id.get(id).map_or(&[][..], Vec::as_slice),
            SimpleSelector::Class(cls) => self.by_class.get(cls).map_or(&[][..], Vec::as_slice),
            SimpleSelector::Tag(tag) => {
                let key = if tag.bytes().any(|b| b.is_ascii_uppercase()) {
                    Cow::Owned(tag.to_ascii_lowercase())
                } else {
                    Cow::Borrowed(tag)
                };
                self.by_tag.get(key.as_ref()).map_or(&[][..], Vec::as_slice)
            }
        };
        &slice[..slice.len().min(limit)]
    }

    /// Return the smallest `by_class` candidate slice among `classes` (in document order).
    #[must_use]
    pub(crate) fn smallest_class_bucket(&self, classes: &[&str]) -> &[u32] {
        let mut best: Option<&[u32]> = None;
        for &cls in classes {
            let slice = self.by_class.get(cls).map_or(&[][..], Vec::as_slice);
            if slice.is_empty() {
                return &[];
            }
            if best.is_none_or(|b| slice.len() < b.len()) {
                best = Some(slice);
            }
        }
        best.unwrap_or(&[])
    }

    /// Return a document-ordered candidate slice for `sel`'s right-most compound,
    /// or `None` when the subject has no indexable `#id`, `.class`, or `tag`.
    #[must_use]
    pub(crate) fn candidates_for_selector(&self, sel: &Selector) -> Option<&[u32]> {
        let subject = &sel.subject;
        if subject.never_match || sel.is_after_pseudo {
            return Some(&[]);
        }
        if let Some(id) = subject.id.as_deref() {
            return Some(self.by_id.get(id).map_or(&[][..], Vec::as_slice));
        }
        if !subject.classes.is_empty() {
            let mut best: Option<&[u32]> = None;
            for cls in &subject.classes {
                let slice = self
                    .by_class
                    .get(cls.as_str())
                    .map_or(&[][..], Vec::as_slice);
                if slice.is_empty() {
                    return Some(&[]);
                }
                if best.is_none_or(|b| slice.len() < b.len()) {
                    best = Some(slice);
                }
            }
            return best;
        }
        if let Some(tag) = subject.tag.as_deref() {
            return Some(self.all_simple(SimpleSelector::Tag(tag), usize::MAX));
        }
        None
    }

    /// Return a document-ordered candidate slice for a single-selector list,
    /// or `None` when the list has multiple selectors or no indexable subject key.
    #[must_use]
    pub(crate) fn candidates_for_list(&self, list: &SelectorList) -> Option<&[u32]> {
        match list.selectors.as_slice() {
            [sel] => self.candidates_for_selector(sel),
            _ => None,
        }
    }
}

/// Filter document-ordered `candidates` to strict descendants of `root_slot` matching `predicate`.
#[must_use]
pub(crate) fn filter_descendant_slots(
    dom: &SlabDom,
    candidates: &[u32],
    root_slot: u32,
    doc_id: Option<u32>,
    limit: usize,
    mut predicate: impl FnMut(&NodeSlot) -> bool,
) -> Vec<ElementHandle> {
    let mut results = Vec::new();
    for &slot_idx in candidates {
        if results.len() >= limit {
            break;
        }
        if !is_descendant_of(dom, slot_idx, root_slot) {
            continue;
        }
        let Some(node) = dom.get(slot_idx) else {
            continue;
        };
        if predicate(node) {
            results.push(ElementHandle {
                slot: node.slot_index,
                generation: node.generation,
                doc_id,
            });
        }
    }
    results
}

/// Evaluate a parsed `SelectorList` using `index` candidates in exact document order.
///
/// Returns `None` when `list` has no single indexable right-most key, signalling the
/// caller to fall back to a full DFS traversal.
#[must_use]
pub(crate) fn query_list_indexed(
    dom: &SlabDom,
    index: &DomLookupIndex,
    list: &SelectorList,
    root_slot: Option<u32>,
    doc_id: Option<u32>,
    limit: usize,
) -> Option<Vec<ElementHandle>> {
    let candidates = index.candidates_for_list(list)?;
    let mut results = Vec::new();
    for &slot_idx in candidates {
        if results.len() >= limit {
            break;
        }
        if let Some(root) = root_slot
            && !is_descendant_of(dom, slot_idx, root)
        {
            continue;
        }
        if selector_list_matches_with_scope(dom, slot_idx, list, root_slot)
            && let Some(handle) = slot_to_handle(dom, slot_idx, doc_id)
        {
            results.push(handle);
        }
    }
    Some(results)
}

/// Query strict descendants of `root_slot` for a `SimpleSelector` using `DomLookupIndex`
/// when the DOM is large and `root_slot` is connected to the document root.
#[must_use]
pub(crate) fn try_descendants_simple_indexed(
    state: &mut crate::js::dom_bridge::DomBridgeState,
    root_slot: u32,
    doc_id: Option<u32>,
    simple: SimpleSelector<'_>,
    limit: usize,
) -> Option<Vec<ElementHandle>> {
    if state.dom.len() < LARGE_DOM_INDEX_THRESHOLD
        || !is_connected_to_document(&state.dom, root_slot)
    {
        return None;
    }
    state.with_dom_index_if_ready(doc_id, |dom, index| {
        filter_descendant_slots(
            dom,
            index.all_simple(simple, usize::MAX),
            root_slot,
            doc_id,
            limit,
            |_| true,
        )
    })
}

/// Query strict descendants of `root_slot` for a parsed `SelectorList` using `DomLookupIndex`
/// when the DOM is large, `root_slot` is connected, and the selector has an indexable subject.
#[must_use]
pub(crate) fn try_descendants_list_indexed(
    state: &mut crate::js::dom_bridge::DomBridgeState,
    root_slot: u32,
    doc_id: Option<u32>,
    list: &SelectorList,
    limit: usize,
) -> Option<Vec<ElementHandle>> {
    if state.dom.len() < LARGE_DOM_INDEX_THRESHOLD
        || !is_connected_to_document(&state.dom, root_slot)
    {
        return None;
    }
    state
        .with_dom_index_if_ready(doc_id, |dom, index| {
            query_list_indexed(dom, index, list, Some(root_slot), doc_id, limit)
        })
        .flatten()
}

/// Query strict descendants of `root_slot` by tag name or class list using `DomLookupIndex`
/// when the DOM is large and `root_slot` is connected to the document root.
#[must_use]
pub(crate) fn try_descendants_by_name_indexed(
    state: &mut crate::js::dom_bridge::DomBridgeState,
    root_slot: u32,
    doc_id: Option<u32>,
    raw: &str,
    wanted: &[&str],
    by_class: bool,
    limit: usize,
) -> Option<Vec<ElementHandle>> {
    if state.dom.len() < LARGE_DOM_INDEX_THRESHOLD
        || !is_connected_to_document(&state.dom, root_slot)
    {
        return None;
    }
    state.with_dom_index_if_ready(doc_id, |dom, index| {
        let candidates = if by_class {
            index.smallest_class_bucket(wanted)
        } else {
            index.all_simple(SimpleSelector::Tag(raw), usize::MAX)
        };
        filter_descendant_slots(dom, candidates, root_slot, doc_id, limit, |slot| {
            !by_class
                || wanted.len() <= 1
                || slot.attr("class").is_some_and(|cls| {
                    wanted
                        .iter()
                        .all(|w| cls.split_ascii_whitespace().any(|c| c == *w))
                })
        })
    })
}

/// DFS pre-order traversal over strict descendants of `root_slot` matching `predicate`.
#[must_use]
pub(crate) fn find_descendants(
    dom: &SlabDom,
    root_slot: u32,
    doc_id: Option<u32>,
    limit: usize,
    predicate: impl Fn(&NodeSlot) -> bool,
) -> Vec<ElementHandle> {
    let mut results = Vec::new();
    let Some(root) = dom.get(root_slot) else {
        return results;
    };
    let mut stack: Vec<u32> = root.children.iter().rev().copied().collect();
    let mut visited = 0usize;
    while let Some(idx) = stack.pop() {
        if visited >= MAX_TRAVERSAL_NODES || results.len() >= limit {
            break;
        }
        let Some(slot) = dom.get(idx) else {
            continue;
        };
        visited = visited.saturating_add(1);
        if matches!(slot.kind, NodeKind::ShadowRoot(ShadowMode::Closed)) {
            continue;
        }
        if matches!(slot.kind, NodeKind::Element { .. }) && predicate(slot) {
            results.push(ElementHandle {
                slot: slot.slot_index,
                generation: slot.generation,
                doc_id,
            });
            if results.len() >= limit {
                break;
            }
        }
        for &child in slot.children.iter().rev() {
            stack.push(child);
        }
    }
    results
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::rc::Rc;

    use ecmar::Realm;

    use crate::dom::parse_html_chunked;
    use crate::js::backend::JsLimits;
    use crate::js::dom_bridge::{DomBridgeState, install_dom_globals};
    use crate::js::ecmar_rt::make_vm_config;

    use super::*;

    fn build_large_list_html(item_count: usize) -> String {
        let mut html = String::from(
            "<!doctype html><html><body>\
             <div id=\"outside\" class=\"item toggle\">outside</div>\
             <section id=\"scope\" class=\"list item\">\
             <ul class=\"todo-list\">",
        );
        for i in 1..=item_count {
            html.push_str(&format!(
                "<li id=\"li-{i}\" class=\"row\">\
                 <input id=\"t-{i}\" class=\"toggle\" type=\"checkbox\">\
                 <span id=\"s-{i}\" class=\"item label\">item {i}</span>\
                 <button id=\"d-{i}\" class=\"destroy\">x</button>\
                 </li>"
            ));
        }
        html.push_str("</ul></section></body></html>");
        html
    }

    fn eval_on_html(html: &str, script: &str) -> String {
        let dom = parse_html_chunked(html);
        assert!(
            dom.len() >= LARGE_DOM_INDEX_THRESHOLD,
            "test DOM should exceed LARGE_DOM_INDEX_THRESHOLD (got {})",
            dom.len()
        );
        let state = Rc::new(RefCell::new(DomBridgeState::new(
            dom,
            JsLimits::default(),
            Some("http://127.0.0.1:8080/".to_owned()),
            crate::js::FetchCacheMap::default(),
            HashMap::new(),
            HashMap::new(),
        )));
        let mut realm = Realm::with_config(make_vm_config(JsLimits::default())).unwrap();
        let _ = install_dom_globals(realm.vm_mut(), Rc::clone(&state)).unwrap();
        let val = realm.eval(script).unwrap();
        realm.format_value(val)
    }

    #[test]
    fn large_dom_rebuilds_index_on_first_query_and_extracts_rightmost_key() {
        let html = build_large_list_html(80);
        let dom = parse_html_chunked(&html);
        assert!(dom.len() >= LARGE_DOM_INDEX_THRESHOLD);

        let mut index = DomLookupIndex::default();
        assert!(index.prepare_query(&dom, None));
        assert!(index.is_fresh(dom.mutation_epoch(), None, dom.document_slot()));

        let list = crate::css::parse_selector_list_strict("li:nth-child(2) .toggle").unwrap();
        let candidates = index.candidates_for_list(&list).unwrap();
        assert_eq!(candidates.len(), 81);
        let matched = query_list_indexed(&dom, &index, &list, None, None, 16).unwrap();
        assert_eq!(matched.len(), 1);
        assert_eq!(dom.get(matched[0].slot).unwrap().attr("id"), Some("t-2"));
    }

    #[test]
    fn complex_descendant_selectors_document_and_element_order() {
        let html = build_large_list_html(80);
        let out = eval_on_html(
            &html,
            r#"
            var docFirst = document.querySelector("li:nth-child(2) .toggle").id;
            var docAll = Array.from(document.querySelectorAll(".list .item"))
                .slice(0, 4)
                .map(function(el) { return el.id; })
                .join(",");
            var scope = document.getElementById("scope");
            var elFirst = scope.querySelector("li:nth-child(2) .toggle").id;
            var elAll = Array.from(scope.querySelectorAll(".list .item"))
                .slice(0, 4)
                .map(function(el) { return el.id; })
                .join(",");
            var elCount = scope.querySelectorAll(".list .item").length;
            [docFirst, docAll, elFirst, elAll, elCount].join("|");
            "#,
        );
        assert_eq!(out, "t-2|s-1,s-2,s-3,s-4|t-2|s-1,s-2,s-3,s-4|80");
    }

    #[test]
    fn element_queries_return_only_strict_descendants() {
        let html = build_large_list_html(80);
        let out = eval_on_html(
            &html,
            r#"
            var scope = document.getElementById("scope");
            // scope itself has class="list item", and #outside is a sibling with class="item toggle".
            var q1 = scope.querySelector(".item").id;
            var qAllIds = Array.from(scope.querySelectorAll(".item"))
                .map(function(el) { return el.id; });
            var byCls = Array.from(scope.getElementsByClassName("item"))
                .map(function(el) { return el.id; });
            var byTag = Array.from(scope.getElementsByTagName("section"))
                .map(function(el) { return el.id; });
            var bySpan = Array.from(scope.getElementsByTagName("span"))
                .slice(0, 3)
                .map(function(el) { return el.id; })
                .join(",");
            var hasScope = qAllIds.indexOf("scope") !== -1 || byCls.indexOf("scope") !== -1;
            var hasOutside = qAllIds.indexOf("outside") !== -1 || byCls.indexOf("outside") !== -1;
            [q1, qAllIds.length, byCls.length, byTag.length, bySpan, hasScope, hasOutside].join("|");
            "#,
        );
        assert_eq!(out, "s-1|80|80|0|s-1,s-2,s-3|false|false");
    }

    #[test]
    fn detached_element_queries_still_work_when_document_is_large() {
        let html = build_large_list_html(80);
        let out = eval_on_html(
            &html,
            r#"
            var frag = document.createElement("div");
            frag.setAttribute("class", "item");
            var child = document.createElement("span");
            child.setAttribute("id", "detached-child");
            child.setAttribute("class", "item");
            frag.appendChild(child);
            var q = frag.querySelector(".item").id;
            var cls = frag.getElementsByClassName("item").length;
            var tag = frag.getElementsByTagName("span").length;
            [q, cls, tag].join("|");
            "#,
        );
        assert_eq!(out, "detached-child|1|1");
    }
}
