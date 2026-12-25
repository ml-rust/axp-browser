//! Incremental `DomLookupIndex` update helpers and exact document-order insertion.

use std::borrow::Cow;
use std::cmp::Ordering;

use crate::dom::{NO_NODE, NodeKind, NodeSlot, ShadowMode, SlabDom};
use crate::dom_ops::DomIndexEvent;
use crate::js::dom_index::{DomLookupIndex, FxHashMap, is_connected_to_document};

const MAX_TRAVERSAL_NODES: usize = 65_536;
const PRUNE_MAP_THRESHOLD: usize = 256;

pub(super) fn lower_tag(tag: &str) -> Cow<'_, str> {
    if tag.bytes().any(|b| b.is_ascii_uppercase()) {
        Cow::Owned(tag.to_ascii_lowercase())
    } else {
        Cow::Borrowed(tag)
    }
}

pub(super) fn prune_if_sparse(map: &mut FxHashMap<String, Vec<u32>>) {
    if map.len() > PRUNE_MAP_THRESHOLD {
        let empty = map.values().filter(|v| v.is_empty()).count();
        if empty.saturating_mul(2) >= map.len() {
            map.retain(|_, v| !v.is_empty());
        }
    }
}

fn remove_from_map(map: &mut FxHashMap<String, Vec<u32>>, key: &str, slot: u32) {
    if let Some(list) = map.get_mut(key)
        && let Some(pos) = list.iter().position(|&s| s == slot)
    {
        list.remove(pos);
    }
}

fn fill_ancestor_path(dom: &SlabDom, start: u32, out: &mut Vec<u32>) -> bool {
    out.clear();
    let doc_slot = dom.document_slot();
    let max_hops = dom.slot_capacity().max(1);
    let mut cur = start;
    for _ in 0..max_hops {
        out.push(cur);
        if cur == doc_slot {
            return true;
        }
        let Some(node) = dom.get(cur) else {
            return false;
        };
        if node.parent == NO_NODE {
            return false;
        }
        cur = node.parent;
    }
    false
}

fn compare_document_order(
    dom: &SlabDom,
    a: u32,
    b: u32,
    path_a: &mut Vec<u32>,
    path_b: &mut Vec<u32>,
) -> Ordering {
    if a == b {
        return Ordering::Equal;
    }
    if !fill_ancestor_path(dom, a, path_a) || !fill_ancestor_path(dom, b, path_b) {
        return a.cmp(&b);
    }
    let mut ia = path_a.len();
    let mut ib = path_b.len();
    while ia > 0 && ib > 0 && path_a[ia - 1] == path_b[ib - 1] {
        ia -= 1;
        ib -= 1;
    }
    if ia == 0 {
        return Ordering::Less;
    }
    if ib == 0 {
        return Ordering::Greater;
    }
    let (lca, child_a, child_b) = (path_a[ia], path_a[ia - 1], path_b[ib - 1]);
    let Some(parent) = dom.get(lca) else {
        return a.cmp(&b);
    };
    for &c in &parent.children {
        if c == child_a {
            return Ordering::Less;
        }
        if c == child_b {
            return Ordering::Greater;
        }
    }
    a.cmp(&b)
}

fn insert_sorted_in_map(
    dom: &SlabDom,
    map: &mut FxHashMap<String, Vec<u32>>,
    key: &str,
    slot: u32,
    path_a: &mut Vec<u32>,
    path_b: &mut Vec<u32>,
) {
    let Some(bucket) = map.get_mut(key) else {
        map.insert(key.to_owned(), vec![slot]);
        return;
    };
    if let Some(&last) = bucket.last() {
        match compare_document_order(dom, last, slot, path_a, path_b) {
            Ordering::Less => {
                bucket.push(slot);
                return;
            }
            Ordering::Equal => return,
            Ordering::Greater => {}
        }
    } else {
        bucket.push(slot);
        return;
    }
    if let Err(pos) =
        bucket.binary_search_by(|&probe| compare_document_order(dom, probe, slot, path_a, path_b))
    {
        bucket.insert(pos, slot);
    }
}

impl DomLookupIndex {
    fn index_element_sorted(&mut self, dom: &SlabDom, idx: u32, tag: &str, slot: &NodeSlot) {
        let lower = lower_tag(tag);
        insert_sorted_in_map(
            dom,
            &mut self.by_tag,
            lower.as_ref(),
            idx,
            &mut self.order_a,
            &mut self.order_b,
        );
        if let Some(id) = slot.attr("id") {
            insert_sorted_in_map(
                dom,
                &mut self.by_id,
                id,
                idx,
                &mut self.order_a,
                &mut self.order_b,
            );
        }
        if let Some(cls) = slot.attr("class") {
            for token in cls.split_ascii_whitespace() {
                insert_sorted_in_map(
                    dom,
                    &mut self.by_class,
                    token,
                    idx,
                    &mut self.order_a,
                    &mut self.order_b,
                );
            }
        }
    }

    fn apply_subtree_inserted(&mut self, dom: &SlabDom, root: u32) {
        if !is_connected_to_document(dom, root) {
            return;
        }
        self.stack.clear();
        self.stack.push(root);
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
                self.index_element_sorted(dom, idx, tag, slot);
            }
            self.stack.extend(slot.children.iter().rev().copied());
        }
    }

    fn reinsert_dirty_ids(&mut self, dom: &SlabDom, slots: &mut Vec<u32>) {
        if slots.len() > 1 {
            slots.sort_unstable();
            slots.dedup();
        }
        for slot in slots.drain(..) {
            if !is_connected_to_document(dom, slot) {
                continue;
            }
            let Some(id_val) = dom
                .get(slot)
                .filter(|n| matches!(n.kind, NodeKind::Element { .. }))
                .and_then(|n| n.attr("id"))
            else {
                continue;
            };
            insert_sorted_in_map(
                dom,
                &mut self.by_id,
                id_val,
                slot,
                &mut self.order_a,
                &mut self.order_b,
            );
        }
    }

    fn reinsert_dirty_classes(&mut self, dom: &SlabDom, slots: &mut Vec<u32>) {
        if slots.len() > 1 {
            slots.sort_unstable();
            slots.dedup();
        }
        for slot in slots.drain(..) {
            if !is_connected_to_document(dom, slot) {
                continue;
            }
            let Some(cls_val) = dom
                .get(slot)
                .filter(|n| matches!(n.kind, NodeKind::Element { .. }))
                .and_then(|n| n.attr("class"))
            else {
                continue;
            };
            for token in cls_val.split_ascii_whitespace() {
                insert_sorted_in_map(
                    dom,
                    &mut self.by_class,
                    token,
                    slot,
                    &mut self.order_a,
                    &mut self.order_b,
                );
            }
        }
    }

    /// Apply queued incremental [`DomIndexEvent`]s in exact document order.
    ///
    /// Runs in two phases so every bucket holds only live, connected nodes at
    /// their final document positions before any `compare_document_order` call:
    /// 1. Remove all deleted, moved, and mutated keys.
    /// 2. Re-insert surviving connected subtrees and updated `id`/`class` keys.
    pub(super) fn sync_incremental(&mut self, dom: &mut SlabDom) {
        let events = std::mem::take(&mut dom.index_tracker.events);
        let mut inserted_roots: Vec<u32> = Vec::new();
        let mut dirty_id_slots: Vec<u32> = Vec::new();
        let mut dirty_class_slots: Vec<u32> = Vec::new();

        // Phase 1: apply all removals before any document-order comparison.
        for event in events {
            match event {
                DomIndexEvent::SubtreeInserted(root) => inserted_roots.push(root),
                DomIndexEvent::ElementRemoved {
                    slot,
                    tag,
                    id,
                    class,
                } => {
                    remove_from_map(&mut self.by_tag, lower_tag(&tag).as_ref(), slot);
                    if let Some(id_val) = id.as_deref() {
                        remove_from_map(&mut self.by_id, id_val, slot);
                    }
                    if let Some(cls_val) = class.as_deref() {
                        for token in cls_val.split_ascii_whitespace() {
                            remove_from_map(&mut self.by_class, token, slot);
                        }
                    }
                }
                DomIndexEvent::IdChanged { slot, old, .. } => {
                    if let Some(old_id) = old.as_deref() {
                        remove_from_map(&mut self.by_id, old_id, slot);
                    }
                    dirty_id_slots.push(slot);
                }
                DomIndexEvent::ClassChanged { slot, old, .. } => {
                    if let Some(old_cls) = old.as_deref() {
                        for token in old_cls.split_ascii_whitespace() {
                            remove_from_map(&mut self.by_class, token, slot);
                        }
                    }
                    dirty_class_slots.push(slot);
                }
            }
        }

        // Phase 2: insert all surviving connected nodes against final DOM order.
        if inserted_roots.len() > 1 {
            inserted_roots.sort_unstable();
            inserted_roots.dedup();
        }
        for root in inserted_roots {
            self.apply_subtree_inserted(dom, root);
        }
        self.reinsert_dirty_ids(dom, &mut dirty_id_slots);
        self.reinsert_dirty_classes(dom, &mut dirty_class_slots);

        self.epoch = dom.index_tracker.epoch;
        self.incremental_sync_count = self.incremental_sync_count.saturating_add(1);
        prune_if_sparse(&mut self.by_id);
        prune_if_sparse(&mut self.by_tag);
        prune_if_sparse(&mut self.by_class);
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::rc::Rc;

    use ecmar::Realm;

    use crate::dom::{NodeKind, parse_html_chunked};
    use crate::js::backend::JsLimits;
    use crate::js::dom_bridge::{DomBridgeState, install_dom_globals};
    use crate::js::dom_index::{DomLookupIndex, LARGE_DOM_INDEX_THRESHOLD, SimpleSelector};
    use crate::js::ecmar_rt::make_vm_config;

    fn collect_dfs_elements(dom: &crate::dom::SlabDom) -> Vec<u32> {
        let mut out = Vec::new();
        let mut stack = vec![dom.document_slot()];
        while let Some(idx) = stack.pop() {
            let Some(slot) = dom.get(idx) else {
                continue;
            };
            if matches!(
                slot.kind,
                NodeKind::ShadowRoot(crate::dom::ShadowMode::Closed)
            ) {
                continue;
            }
            if matches!(slot.kind, NodeKind::Element { .. }) {
                out.push(idx);
            }
            stack.extend(slot.children.iter().rev().copied());
        }
        out
    }

    fn assert_index_matches_dfs(dom: &crate::dom::SlabDom, index: &DomLookupIndex, step: &str) {
        let dfs = collect_dfs_elements(dom);
        for tag in ["div", "span", "p", "a", "input", "form"] {
            let want: Vec<u32> = dfs
                .iter()
                .copied()
                .filter(|&s| {
                    dom.get(s)
                        .and_then(|n| n.tag())
                        .is_some_and(|t| t.eq_ignore_ascii_case(tag))
                })
                .collect();
            assert_eq!(
                index.all_simple(SimpleSelector::Tag(tag), usize::MAX),
                want.as_slice(),
                "tag={tag} mismatch at {step}"
            );
        }
        for id in ["a", "b", "c", "d", "e"] {
            let want: Vec<u32> = dfs
                .iter()
                .copied()
                .filter(|&s| dom.get(s).and_then(|n| n.attr("id")) == Some(id))
                .collect();
            assert_eq!(
                index.all_simple(SimpleSelector::Id(id), usize::MAX),
                want.as_slice(),
                "id={id} mismatch at {step}"
            );
        }
        for cls in ["c1", "c2", "c3", "C1"] {
            let want: Vec<u32> = dfs
                .iter()
                .copied()
                .filter(|&s| {
                    dom.get(s)
                        .and_then(|n| n.attr("class"))
                        .is_some_and(|c| c.split_ascii_whitespace().any(|t| t == cls))
                })
                .collect();
            assert_eq!(
                index.all_simple(SimpleSelector::Class(cls), usize::MAX),
                want.as_slice(),
                "class={cls} mismatch at {step}"
            );
        }
    }

    #[test]
    fn two_phase_sync_handles_insert_before_remove_and_slot_reuse() {
        let mut html = String::from("<!doctype html><html><body><div id=\"root\">");
        for i in 0..90 {
            html.push_str(&format!(
                "<div id=\"a\" class=\"c1\"><span id=\"b\" class=\"c2\">item {i}</span></div>"
            ));
        }
        html.push_str("</div></body></html>");
        let mut dom = parse_html_chunked(&html);
        assert!(dom.len() >= LARGE_DOM_INDEX_THRESHOLD);

        let mut index = DomLookupIndex::default();
        assert!(index.prepare_query(&mut dom, None));
        assert_index_matches_dfs(&dom, &index, "initial");

        let root = index.first_simple(SimpleSelector::Id("root")).unwrap();
        let first = dom.get(root).unwrap().children[0];
        let last = *dom.get(root).unwrap().children.last().unwrap();

        // Simulate outerHTML order: insert new nodes before removing & freeing old node,
        // then reuse the freed slot inside the same incremental batch.
        let new_a = dom.alloc_slot(
            NodeKind::Element {
                tag: "div".to_owned(),
            },
            vec![
                ("id".to_owned(), "a".to_owned()),
                ("class".to_owned(), "c1".to_owned()),
            ],
        );
        let new_b = dom.alloc_slot(
            NodeKind::Element {
                tag: "div".to_owned(),
            },
            vec![
                ("id".to_owned(), "a".to_owned()),
                ("class".to_owned(), "c1".to_owned()),
            ],
        );
        assert!(dom.insert_before(root, new_a, first));
        assert!(dom.insert_before(root, new_b, last));
        dom.remove_subtree(first);
        let reused = dom.alloc_slot(
            NodeKind::Element {
                tag: "span".to_owned(),
            },
            vec![
                ("id".to_owned(), "c".to_owned()),
                ("class".to_owned(), "c3".to_owned()),
            ],
        );
        dom.append_child(root, reused);
        assert!(dom.insert_before(root, last, new_a));

        assert!(index.prepare_query(&mut dom, None));
        assert_index_matches_dfs(&dom, &index, "after insert+remove+reuse+move");
    }

    const LOOKUP_INDEX_FUZZ_JS: &str = r#"
                function run(seed) {
                    var s = seed >>> 0;
                    function R(n) { s = (Math.imul(s, 1664525) + 1013904223) >>> 0; return (s >>> 8) % n; }
                    var ids = ['a', 'b', 'c', 'd', 'e', ''];
                    var cl = ['c1', 'c2', 'c3', 'C1', ''];
                    var tags = ['div', 'span', 'p', 'A', 'input', 'form'];
                    var names = ['n1', 'n2', 'n3'];
                    var root = document.getElementById('root');
                    root.textContent = '';
                    var det = [], bad = [], frag = document.createDocumentFragment();
                    var other = document.implementation.createHTMLDocument('o');
                    function all(n, o) {
                        for (var c = n.firstChild; c; c = c.nextSibling) {
                            if (c.nodeType === 1) { o.push(c); all(c, o); }
                        }
                        return o;
                    }
                    function pick() { var l = all(root, [root]); return l[R(l.length)]; }
                    function mk(d) {
                        var e = (d || document).createElement(tags[R(6)]);
                        if (R(2)) e.id = ids[R(6)];
                        if (R(2)) e.className = cl[R(5)] + ' ' + cl[R(5)];
                        if (R(3) == 0) e.setAttribute('name', names[R(3)]);
                        return e;
                    }
                    function html() {
                        var o = '';
                        for (var i = 0; i < 1 + R(3); i++) {
                            o += '<div id="' + ids[R(6)] + '" class="' + cl[R(5)] + '"><span name="' + names[R(3)] + '" class="' + cl[R(5)] + ' x">t</span></div>';
                        }
                        return o;
                    }
                    function same(l, m, w) {
                        l = Array.from(l);
                        if (l.length !== m.length || l.some(function(x, i) { return x !== m[i]; })) {
                            var j = 0;
                            while (l[j] === m[j]) j++;
                            var P = function(e) {
                                if (!e) return '-';
                                var r = [];
                                for (; e && e !== root; e = e.parentNode) {
                                    var i = 0, q = e;
                                    while (q = q.previousElementSibling) i++;
                                    r.unshift(e.localName + i);
                                }
                                return r.join('/');
                            };
                            bad.push(w + ' ' + l.length + '/' + m.length + ' at' + j + ' got ' + P(l[j]) + ' want ' + P(m[j]));
                        }
                    }
                    function check(op) {
                        var A = all(document.documentElement, [document.documentElement]);
                        ids.forEach(function(i) {
                            if (!i) return;
                            var m = A.filter(function(e) { return e.getAttribute('id') === i; });
                            if (document.getElementById(i) !== (m[0] || null)) bad.push(op + ' gid ' + i);
                            same(document.querySelectorAll('#' + i), m, op + ' qid ' + i);
                            if (document.querySelector('#' + i) !== (m[0] || null)) bad.push(op + ' q1 ' + i);
                            same(root.querySelectorAll('#' + i), all(root, []).filter(function(e) { return e.getAttribute('id') === i; }), op + ' rq ' + i);
                        });
                        cl.forEach(function(k) {
                            if (!k) return;
                            var f = function(e) { return (e.getAttribute('class') || '').split(/\s+/).indexOf(k) >= 0; };
                            same(document.getElementsByClassName(k), A.filter(f), op + ' cls ' + k);
                            same(document.querySelectorAll('.' + k), A.filter(f), op + ' qcls ' + k);
                            same(root.querySelectorAll('div.' + k), all(root, []).filter(function(e) { return f(e) && e.localName === 'div'; }), op + ' rdiv ' + k);
                        });
                        ['div', 'span', 'p', 'a', 'form'].forEach(function(t) {
                            same(document.getElementsByTagName(t), A.filter(function(e) { return e.localName === t; }), op + ' tag ' + t);
                            same(document.querySelectorAll(t), A.filter(function(e) { return e.localName === t; }), op + ' qtag ' + t);
                        });
                        names.forEach(function(n) {
                            same(document.getElementsByName(n), A.filter(function(e) { return e.getAttribute('name') === n; }), op + ' name ' + n);
                            same(document.querySelectorAll('[name=' + n + ']'), A.filter(function(e) { return e.getAttribute('name') === n; }), op + ' qname ' + n);
                        });
                    }
                    for (var i = 0; i < 120; i++) {
                        var op = R(20), t = pick(), nr = (t === root) ? null : t;
                        try {
                            switch (op) {
                                case 0: t.appendChild(mk()); break;
                                case 1: t.insertBefore(mk(), t.firstChild); break;
                                case 2: if (nr) { det.push(nr); nr.remove(); } break;
                                case 3: if (det.length) t.appendChild(det.splice(R(det.length), 1)[0]); break;
                                case 4: if (nr) nr.id = ids[R(6)]; break;
                                case 5: if (nr) nr.className = cl[R(5)]; break;
                                case 6: if (nr) nr.classList.toggle(cl[R(4)]); break;
                                case 7: if (nr) nr.removeAttribute(['id', 'class', 'name'][R(3)]); break;
                                case 8: t.innerHTML = html(); break;
                                case 9: t.insertAdjacentHTML(['afterbegin', 'beforeend'][R(2)], html()); break;
                                case 10: if (nr) nr.outerHTML = html(); break;
                                case 11: if (nr) nr.replaceWith(mk(), mk()); break;
                                case 12: t.replaceChildren(mk(), mk()); break;
                                case 13: frag.appendChild(mk()); frag.appendChild(mk()).appendChild(mk()); t.appendChild(frag); break;
                                case 14: var o = mk(other); o.appendChild(mk(other)); other.body.appendChild(o); t.appendChild(o); break;
                                case 15: if (nr) { other.body.appendChild(nr); } break;
                                case 16: if (det.length) { var x = det[R(det.length)]; x.id = ids[R(6)]; x.className = cl[R(5)]; } break;
                                case 17: t.appendChild(t.cloneNode(true)); break;
                                case 18: var q = pick(); if (q !== root && !q.contains(t)) t.insertBefore(q, t.firstChild); break;
                                case 19: if (nr) nr.setAttributeNS(null, 'id', ids[R(6)]); else t.textContent = ''; break;
                            }
                        } catch (e) {
                            if (!/Hierarchy|contains/.test(e.name + e.message)) bad.push('op' + op + ' threw ' + e);
                        }
                        if (all(root, []).length > 150) root.textContent = '';
                        check('op' + op);
                        if (bad.length > 5) break;
                    }
                    return bad.slice(0, 3).join('; ');
                }
                "#;

    #[test]
    fn fuzz_lookup_index_document_order_across_40_seeds() {
        let html = "<!doctype html><html><head><title>x</title></head>\
            <body><div id=\"root\"></div></body></html>";
        let dom = parse_html_chunked(html);
        let limits = JsLimits::benchmark();
        let state = Rc::new(RefCell::new(DomBridgeState::new(
            dom,
            limits,
            Some("http://127.0.0.1:8080/".to_owned()),
            crate::js::FetchCacheMap::default(),
            HashMap::new(),
            HashMap::new(),
        )));
        let mut realm = Realm::with_config(make_vm_config(limits)).unwrap();
        let _ = install_dom_globals(realm.vm_mut(), Rc::clone(&state)).unwrap();
        let _ = realm.eval(LOOKUP_INDEX_FUZZ_JS).unwrap();
        let mut failures = Vec::new();
        for seed in 1..=40 {
            let val = realm.eval(&format!("run({seed})")).unwrap();
            let out = realm.format_value(val);
            if !out.is_empty() {
                failures.push(format!("{seed}: {out}"));
            }
        }
        assert!(
            failures.is_empty(),
            "lookup index fuzz failures: {}",
            failures.join(" | ")
        );
        let guard = state.borrow();
        let idx = guard.dom_indices.get(&None).expect("dom index built");
        assert!(
            idx.incremental_sync_count > 0,
            "fuzz test must exercise incremental sync"
        );
    }
}
