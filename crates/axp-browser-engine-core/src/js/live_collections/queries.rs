//! Snapshot, named lookup, and query definitions for all live DOM collections.

use std::collections::HashSet;

use ecmar::{EcmaResult, Vm};

use crate::dom::{NodeKind, NodeSlot, SlabDom};
use crate::js::dom_index::{find_descendants, try_descendants_by_name_indexed};
use crate::js::element::ElementHandle;
use crate::js::focus_forms::collect_listed_form_controls;
use crate::js::iframe::with_doc_dom;
use crate::js::web_apis::{SimpleSelector, find_all_matching, slot_to_handle};

use super::proxy::LiveCollectionSpec;

const MAX_COLLECTION_RESULTS: usize = 16_384;
const MAX_TRAVERSAL_NODES: usize = 16_384;

/// Which live `Document` `HTMLCollection` is requested.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum DocCollectionKind {
    Images,
    Embeds,
    Links,
    Forms,
    Scripts,
    Anchors,
}

impl DocCollectionKind {
    fn matches(self, slot: &NodeSlot) -> bool {
        let tag_ci = |target: &str| slot.tag().is_some_and(|t| t.eq_ignore_ascii_case(target));
        match self {
            Self::Images => tag_ci("img"),
            Self::Embeds => tag_ci("embed"),
            Self::Links => (tag_ci("a") || tag_ci("area")) && slot.attr("href").is_some(),
            Self::Forms => tag_ci("form"),
            Self::Scripts => tag_ci("script"),
            Self::Anchors => tag_ci("a") && slot.attr("name").is_some(),
        }
    }

    pub(crate) fn cache_slot(self) -> LiveCollectionSlot {
        match self {
            Self::Images => LiveCollectionSlot::DocImages,
            Self::Embeds => LiveCollectionSlot::DocEmbeds,
            Self::Links => LiveCollectionSlot::DocLinks,
            Self::Forms => LiveCollectionSlot::DocForms,
            Self::Scripts => LiveCollectionSlot::DocScripts,
            Self::Anchors => LiveCollectionSlot::DocAnchors,
        }
    }
}

/// Cache slot key for parameter-free per-owner live collections.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub(crate) enum LiveCollectionSlot {
    ChildNodes = 0,
    Children = 1,
    FormElements = 2,
    SelectOptions = 3,
    SelectSelectedOptions = 4,
    TableRows = 5,
    TableTBodies = 6,
    TrCells = 7,
    DocImages = 8,
    DocEmbeds = 9,
    DocLinks = 10,
    DocForms = 11,
    DocScripts = 12,
    DocAnchors = 13,
}

impl LiveCollectionSlot {
    pub(crate) const COUNT: usize = 14;

    #[inline]
    pub(crate) const fn index(self) -> usize {
        self as usize
    }
}

/// Query definition backing a live `NodeList` or `HTMLCollection` proxy.
#[derive(Clone, Debug)]
pub(crate) enum LiveCollectionKind {
    /// `Node.prototype.childNodes` (`NodeList`).
    ChildNodes,
    /// `ParentNode.children` (`HTMLCollection`).
    Children,
    /// `Document.children` (`HTMLCollection`, direct element children of document).
    DocumentChildren,
    /// `document.getElementsByTagName(tag)` (`HTMLCollection`).
    DocByTagName(String),
    /// `element.getElementsByTagName(tag)` (`HTMLCollection`).
    ElByTagName(String),
    /// `document.getElementsByTagNameNS(ns, local)` (`HTMLCollection`).
    DocByTagNameNs { ns: Option<String>, local: String },
    /// `element.getElementsByTagNameNS(ns, local)` (`HTMLCollection`).
    ElByTagNameNs { ns: Option<String>, local: String },
    /// `document.getElementsByClassName(names)` (`HTMLCollection`).
    DocByClassName(Vec<String>),
    /// `element.getElementsByClassName(names)` (`HTMLCollection`).
    ElByClassName(Vec<String>),
    /// `document.getElementsByName(name)` (`NodeList`).
    DocByName(String),
    /// `form.elements` / `fieldset.elements` (`HTMLCollection`).
    FormElements,
    /// `form.elements.<name>` when multiple controls share a name or id (`RadioNodeList`).
    FormNamedControls(String),
    /// `select.options` (`HTMLCollection`).
    SelectOptions,
    /// `select.selectedOptions` (`HTMLCollection`).
    SelectSelectedOptions,
    /// `table.rows` / `tbody/thead/tfoot.rows` (`HTMLCollection`).
    TableRows,
    /// `table.tBodies` (`HTMLCollection`).
    TableTBodies,
    /// `tr.cells` (`HTMLCollection`).
    TrCells,
    /// `document.{images,embeds,plugins,links,forms,scripts,anchors}` (`HTMLCollection`).
    DocCollection(DocCollectionKind),
}

impl LiveCollectionKind {
    /// Return `true` for `HTMLCollection` kinds, `false` for `NodeList` kinds.
    pub(crate) fn is_html_collection(&self) -> bool {
        !matches!(
            self,
            Self::ChildNodes | Self::DocByName(_) | Self::FormNamedControls(_)
        )
    }
}

fn direct_children_by_pred(
    dom: &SlabDom,
    parent_slot: u32,
    doc_id: Option<u32>,
    pred: impl Fn(&str) -> bool,
) -> Vec<ElementHandle> {
    let Some(parent) = dom.get(parent_slot) else {
        return Vec::new();
    };
    parent
        .children
        .iter()
        .filter_map(|&idx| {
            let n = dom.get(idx)?;
            n.tag().is_some_and(&pred).then_some(ElementHandle {
                slot: n.slot_index,
                generation: n.generation,
                doc_id,
            })
        })
        .collect()
}

fn collect_ordered_table_rows(
    dom: &SlabDom,
    table_slot: u32,
    doc_id: Option<u32>,
) -> Vec<ElementHandle> {
    let Some(table) = dom.get(table_slot) else {
        return Vec::new();
    };
    let mut head_rows = Vec::new();
    let mut body_rows = Vec::new();
    let mut foot_rows = Vec::new();
    for &child in &table.children {
        let Some(tag) = dom.get(child).and_then(|n| n.tag()) else {
            continue;
        };
        if tag.eq_ignore_ascii_case("thead") {
            head_rows.extend(direct_children_by_pred(dom, child, doc_id, |t| {
                t.eq_ignore_ascii_case("tr")
            }));
        } else if tag.eq_ignore_ascii_case("tbody") {
            body_rows.extend(direct_children_by_pred(dom, child, doc_id, |t| {
                t.eq_ignore_ascii_case("tr")
            }));
        } else if tag.eq_ignore_ascii_case("tr") {
            if let Some(n) = dom.get(child) {
                body_rows.push(ElementHandle {
                    slot: n.slot_index,
                    generation: n.generation,
                    doc_id,
                });
            }
        } else if tag.eq_ignore_ascii_case("tfoot") {
            foot_rows.extend(direct_children_by_pred(dom, child, doc_id, |t| {
                t.eq_ignore_ascii_case("tr")
            }));
        }
    }
    head_rows.extend(body_rows);
    head_rows.extend(foot_rows);
    head_rows
}

fn collect_select_options(dom: &SlabDom, root: u32, doc_id: Option<u32>) -> Vec<ElementHandle> {
    let mut out = Vec::new();
    let Some(start) = dom.get(root) else {
        return out;
    };
    let mut stack: Vec<u32> = start.children.iter().rev().copied().collect();
    let mut seen = 0usize;
    while let Some(slot) = stack.pop() {
        seen += 1;
        if seen > MAX_TRAVERSAL_NODES {
            break;
        }
        let Some(node) = dom.get(slot) else {
            continue;
        };
        if node.tag().is_some_and(|t| t.eq_ignore_ascii_case("option")) {
            out.push(ElementHandle {
                slot,
                generation: node.generation,
                doc_id,
            });
        }
        stack.extend(node.children.iter().rev().copied());
    }
    out
}

fn has_tag_ci(dom: &SlabDom, slot: u32, tag: &str) -> bool {
    dom.get(slot)
        .and_then(|n| n.tag())
        .is_some_and(|t| t.eq_ignore_ascii_case(tag))
}

fn collect_ns_matches(
    state: &crate::js::dom_bridge::DomBridgeState,
    start_children: Vec<u32>,
    doc_id: Option<u32>,
    ns_filter: Option<&str>,
    local_name: &str,
) -> Vec<ElementHandle> {
    let ns_star = ns_filter == Some("*");
    let local_star = local_name == "*";
    let mut out = Vec::new();
    let mut stack = start_children;
    while let Some(slot) = stack.pop() {
        if out.len() >= MAX_COLLECTION_RESULTS {
            break;
        }
        let Some(node) = state.dom.get(slot) else {
            continue;
        };
        if node.is_real_element()
            && let Some(tag) = node.tag()
        {
            let el_local = tag.split_once(':').map_or(tag, |(_, l)| l);
            if local_star || el_local == local_name {
                let ns_ok = if ns_star {
                    true
                } else {
                    let el_ns = crate::js::dom_extras::inferred_element_ns(
                        &state.dom,
                        &state.element_namespaces,
                        doc_id,
                        slot,
                    );
                    el_ns.as_deref() == ns_filter
                };
                if ns_ok {
                    out.push(ElementHandle {
                        slot,
                        generation: node.generation,
                        doc_id,
                    });
                }
            }
        }
        stack.extend(node.children.iter().rev().copied());
    }
    out
}

fn snapshot_by_class_doc(
    state: &mut crate::js::dom_bridge::DomBridgeState,
    doc_id: Option<u32>,
    wanted: &[String],
) -> Vec<ElementHandle> {
    if wanted.is_empty() {
        return Vec::new();
    }
    if let [single] = wanted
        && let Some(indexed) = state.with_dom_index_if_ready(doc_id, |dom, index| {
            index
                .all_simple(
                    SimpleSelector::Class(single.as_str()),
                    MAX_COLLECTION_RESULTS,
                )
                .iter()
                .filter_map(|&slot| slot_to_handle(dom, slot, doc_id))
                .collect::<Vec<_>>()
        })
    {
        return indexed;
    }
    find_all_matching(
        &state.dom,
        |slot| {
            slot.attr("class").is_some_and(|cls| {
                wanted
                    .iter()
                    .all(|w| cls.split_ascii_whitespace().any(|c| c == w.as_str()))
            })
        },
        MAX_COLLECTION_RESULTS,
    )
    .into_iter()
    .map(|mut h| {
        h.doc_id = doc_id;
        h
    })
    .collect()
}

fn snapshot_by_class_el(
    state: &mut crate::js::dom_bridge::DomBridgeState,
    root_slot: u32,
    doc_id: Option<u32>,
    wanted: &[String],
) -> Vec<ElementHandle> {
    if wanted.is_empty() {
        return Vec::new();
    }
    let refs: Vec<&str> = wanted.iter().map(String::as_str).collect();
    if let Some(indexed) = try_descendants_by_name_indexed(
        state,
        root_slot,
        doc_id,
        "",
        &refs,
        true,
        MAX_COLLECTION_RESULTS,
    ) {
        return indexed;
    }
    find_descendants(
        &state.dom,
        root_slot,
        doc_id,
        MAX_COLLECTION_RESULTS,
        |slot| {
            slot.attr("class").is_some_and(|cls| {
                refs.iter()
                    .all(|w| cls.split_ascii_whitespace().any(|c| c == *w))
            })
        },
    )
}

fn snapshot_by_tag_doc(
    state: &mut crate::js::dom_bridge::DomBridgeState,
    doc_id: Option<u32>,
    tag: &str,
) -> Vec<ElementHandle> {
    let match_all = tag == "*";
    if !match_all
        && let Some(indexed) = state.with_dom_index_if_ready(doc_id, |dom, index| {
            index
                .all_simple(SimpleSelector::Tag(tag), MAX_COLLECTION_RESULTS)
                .iter()
                .filter_map(|&slot| slot_to_handle(dom, slot, doc_id))
                .collect::<Vec<_>>()
        })
    {
        return indexed;
    }
    find_all_matching(
        &state.dom,
        |slot| match_all || slot.tag().is_some_and(|t| t.eq_ignore_ascii_case(tag)),
        MAX_COLLECTION_RESULTS,
    )
    .into_iter()
    .map(|mut h| {
        h.doc_id = doc_id;
        h
    })
    .collect()
}

fn snapshot_by_tag_el(
    state: &mut crate::js::dom_bridge::DomBridgeState,
    root_slot: u32,
    doc_id: Option<u32>,
    tag: &str,
) -> Vec<ElementHandle> {
    let match_all = tag == "*";
    if !match_all
        && let Some(indexed) = try_descendants_by_name_indexed(
            state,
            root_slot,
            doc_id,
            tag,
            &[],
            false,
            MAX_COLLECTION_RESULTS,
        )
    {
        return indexed;
    }
    find_descendants(
        &state.dom,
        root_slot,
        doc_id,
        MAX_COLLECTION_RESULTS,
        |slot| match_all || slot.tag().is_some_and(|t| t.eq_ignore_ascii_case(tag)),
    )
}

fn snapshot_selected_options(dom: &SlabDom, slot: u32, doc_id: Option<u32>) -> Vec<ElementHandle> {
    if !has_tag_ci(dom, slot, "select") {
        return Vec::new();
    }
    let multiple = dom.get(slot).is_some_and(|n| n.attr("multiple").is_some());
    let opts = collect_select_options(dom, slot, doc_id);
    let explicitly: Vec<ElementHandle> = opts
        .iter()
        .filter(|oh| {
            dom.get_checked(oh.slot, oh.generation)
                .is_some_and(|n| n.attr("selected").is_some())
        })
        .cloned()
        .collect();
    if !explicitly.is_empty() || multiple {
        explicitly
    } else {
        opts.into_iter().take(1).collect()
    }
}

fn snapshot_direct_children(
    dom: &SlabDom,
    slot: u32,
    generation: Option<u32>,
    doc_id: Option<u32>,
    mode: u8,
) -> Vec<ElementHandle> {
    let node = match generation {
        Some(g) => dom.get_checked(slot, g),
        None => dom.get(slot),
    };
    let Some(node) = node else {
        return Vec::new();
    };
    node.children
        .iter()
        .filter_map(|&idx| {
            let s = dom.get(idx)?;
            let keep = match mode {
                0 => true,
                1 => matches!(s.kind, NodeKind::Element { .. }),
                _ => s.is_real_element(),
            };
            keep.then_some(ElementHandle {
                slot: s.slot_index,
                generation: s.generation,
                doc_id,
            })
        })
        .take(if mode == 1 {
            MAX_COLLECTION_RESULTS
        } else {
            usize::MAX
        })
        .collect()
}

/// Produce the current live snapshot of DOM handles matching `spec`.
pub(super) fn snapshot_handles(
    vm: &mut Vm,
    spec: &LiveCollectionSpec,
) -> EcmaResult<Vec<ElementHandle>> {
    let doc_id = spec.doc_id;
    with_doc_dom(vm, doc_id, |state| match &spec.kind {
        LiveCollectionKind::ChildNodes => {
            snapshot_direct_children(&state.dom, spec.slot, Some(spec.generation), doc_id, 0)
        }
        LiveCollectionKind::Children => {
            snapshot_direct_children(&state.dom, spec.slot, Some(spec.generation), doc_id, 1)
        }
        LiveCollectionKind::DocumentChildren => {
            let doc_slot = state.dom.document_slot();
            snapshot_direct_children(&state.dom, doc_slot, None, doc_id, 2)
        }
        LiveCollectionKind::DocByTagName(tag) => snapshot_by_tag_doc(state, doc_id, tag),
        LiveCollectionKind::ElByTagName(tag) => snapshot_by_tag_el(state, spec.slot, doc_id, tag),
        LiveCollectionKind::DocByTagNameNs { ns, local } => {
            let start = vec![state.dom.document_slot()];
            collect_ns_matches(state, start, doc_id, ns.as_deref(), local)
        }
        LiveCollectionKind::ElByTagNameNs { ns, local } => {
            let Some(root) = state.dom.get_checked(spec.slot, spec.generation) else {
                return Vec::new();
            };
            let start: Vec<u32> = root.children.iter().rev().copied().collect();
            collect_ns_matches(state, start, doc_id, ns.as_deref(), local)
        }
        LiveCollectionKind::DocByClassName(wanted) => snapshot_by_class_doc(state, doc_id, wanted),
        LiveCollectionKind::ElByClassName(wanted) => {
            snapshot_by_class_el(state, spec.slot, doc_id, wanted)
        }
        LiveCollectionKind::DocByName(name) => find_all_matching(
            &state.dom,
            |slot| slot.attr("name") == Some(name.as_str()),
            MAX_COLLECTION_RESULTS,
        )
        .into_iter()
        .map(|mut h| {
            h.doc_id = doc_id;
            h
        })
        .collect(),
        LiveCollectionKind::FormElements if has_tag_ci(&state.dom, spec.slot, "form") => {
            collect_listed_form_controls(&state.dom, spec.slot, doc_id)
                .into_iter()
                .map(|(h, _, _)| h)
                .collect()
        }
        LiveCollectionKind::FormElements => Vec::new(),
        LiveCollectionKind::FormNamedControls(name)
            if has_tag_ci(&state.dom, spec.slot, "form") =>
        {
            collect_listed_form_controls(&state.dom, spec.slot, doc_id)
                .into_iter()
                .filter(|(_, ctrl_name, ctrl_id)| {
                    ctrl_name.as_deref() == Some(name.as_str())
                        || ctrl_id.as_deref() == Some(name.as_str())
                })
                .map(|(h, _, _)| h)
                .collect()
        }
        LiveCollectionKind::FormNamedControls(_) => Vec::new(),
        LiveCollectionKind::SelectOptions if has_tag_ci(&state.dom, spec.slot, "select") => {
            collect_select_options(&state.dom, spec.slot, doc_id)
        }
        LiveCollectionKind::SelectOptions => Vec::new(),
        LiveCollectionKind::SelectSelectedOptions => {
            snapshot_selected_options(&state.dom, spec.slot, doc_id)
        }
        LiveCollectionKind::TableRows if has_tag_ci(&state.dom, spec.slot, "table") => {
            collect_ordered_table_rows(&state.dom, spec.slot, doc_id)
        }
        LiveCollectionKind::TableRows => {
            direct_children_by_pred(&state.dom, spec.slot, doc_id, |t| {
                t.eq_ignore_ascii_case("tr")
            })
        }
        LiveCollectionKind::TableTBodies => {
            direct_children_by_pred(&state.dom, spec.slot, doc_id, |t| {
                t.eq_ignore_ascii_case("tbody")
            })
        }
        LiveCollectionKind::TrCells if has_tag_ci(&state.dom, spec.slot, "tr") => {
            direct_children_by_pred(&state.dom, spec.slot, doc_id, |t| {
                t.eq_ignore_ascii_case("td") || t.eq_ignore_ascii_case("th")
            })
        }
        LiveCollectionKind::TrCells => Vec::new(),
        LiveCollectionKind::DocCollection(kind) => find_all_matching(
            &state.dom,
            |slot| kind.matches(slot),
            MAX_COLLECTION_RESULTS,
        )
        .into_iter()
        .map(|mut h| {
            h.doc_id = doc_id;
            h
        })
        .collect(),
    })
}

/// Find the first element in `spec` whose `id` or `name` equals `name`.
pub(super) fn find_named_handle(
    vm: &mut Vm,
    spec: &LiveCollectionSpec,
    name: &str,
) -> EcmaResult<Option<ElementHandle>> {
    if name.is_empty() || !spec.kind.is_html_collection() {
        return Ok(None);
    }
    let list = snapshot_handles(vm, spec)?;
    with_doc_dom(vm, spec.doc_id, |state| {
        list.into_iter().find(|h| {
            state
                .dom
                .get_checked(h.slot, h.generation)
                .is_some_and(|slot| {
                    slot.attr("id") == Some(name) || slot.attr("name") == Some(name)
                })
        })
    })
}

/// Collect unique `id` / `name` keys exposed by an `HTMLCollection`, preserving tree order.
pub(super) fn collect_named_keys(
    vm: &mut Vm,
    spec: &LiveCollectionSpec,
) -> EcmaResult<Vec<String>> {
    if !spec.kind.is_html_collection() {
        return Ok(Vec::new());
    }
    let list = snapshot_handles(vm, spec)?;
    with_doc_dom(vm, spec.doc_id, |state| {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for h in list {
            let Some(slot) = state.dom.get_checked(h.slot, h.generation) else {
                continue;
            };
            for attr in ["id", "name"] {
                if let Some(val) = slot.attr(attr)
                    && !val.is_empty()
                    && seen.insert(val.to_owned())
                {
                    out.push(val.to_owned());
                }
            }
        }
        out
    })
}

/// Compute `selectedIndex` for a `<select>` element (used by `select.options.selectedIndex`).
pub(super) fn select_selected_index(vm: &mut Vm, spec: &LiveCollectionSpec) -> EcmaResult<i32> {
    with_doc_dom(vm, spec.doc_id, |state| {
        if !has_tag_ci(&state.dom, spec.slot, "select") {
            return -1;
        }
        let multiple = state
            .dom
            .get(spec.slot)
            .is_some_and(|n| n.attr("multiple").is_some());
        let opts = collect_select_options(&state.dom, spec.slot, spec.doc_id);
        if opts.is_empty() {
            return -1;
        }
        opts.iter()
            .position(|h| {
                state
                    .dom
                    .get_checked(h.slot, h.generation)
                    .is_some_and(|n| n.attr("selected").is_some())
            })
            .and_then(|i| i32::try_from(i).ok())
            .unwrap_or(if multiple { -1 } else { 0 })
    })
}

/// Find all listed form controls matching `name` by `id` or `name`.
pub(super) fn find_named_form_controls(
    vm: &mut Vm,
    spec: &LiveCollectionSpec,
    name: &str,
) -> EcmaResult<Vec<ElementHandle>> {
    if name.is_empty() {
        return Ok(Vec::new());
    }
    with_doc_dom(vm, spec.doc_id, |state| {
        if !has_tag_ci(&state.dom, spec.slot, "form") {
            return Vec::new();
        }
        collect_listed_form_controls(&state.dom, spec.slot, spec.doc_id)
            .into_iter()
            .filter(|(_, ctrl_name, ctrl_id)| {
                ctrl_name.as_deref() == Some(name) || ctrl_id.as_deref() == Some(name)
            })
            .map(|(h, _, _)| h)
            .collect()
    })
}

/// Replace or append an `<option>` at `idx` in `select.options`, or remove when `opt` is `None`.
pub(super) fn select_set_option_at(
    vm: &mut Vm,
    spec: &LiveCollectionSpec,
    idx: usize,
    opt: Option<ElementHandle>,
) -> EcmaResult<bool> {
    with_doc_dom(vm, spec.doc_id, |state| {
        if !has_tag_ci(&state.dom, spec.slot, "select") {
            return false;
        }
        let opts = collect_select_options(&state.dom, spec.slot, spec.doc_id);
        match opt {
            None => {
                if let Some(target) = opts.get(idx) {
                    state.dom.detach(target.slot);
                    state.dom_mutated = true;
                }
                true
            }
            Some(opt_h) => {
                let is_opt = state
                    .dom
                    .get_checked(opt_h.slot, opt_h.generation)
                    .is_some_and(|n| n.tag().is_some_and(|t| t.eq_ignore_ascii_case("option")));
                if !is_opt {
                    return false;
                }
                if let Some(old) = opts.get(idx) {
                    if old.slot == opt_h.slot {
                        return true;
                    }
                    let parent = state.dom.get(old.slot).map(|n| n.parent);
                    state.dom.detach(opt_h.slot);
                    if let Some(p) = parent {
                        let _ = state.dom.insert_before(p, opt_h.slot, old.slot);
                        state.dom.detach(old.slot);
                    }
                } else {
                    state.dom.detach(opt_h.slot);
                    state.dom.append_child(spec.slot, opt_h.slot);
                }
                state.dom_mutated = true;
                true
            }
        }
    })
}

/// Set `select.options.length = target_len`, truncating or appending empty `<option>` elements.
pub(super) fn select_set_options_length(
    vm: &mut Vm,
    spec: &LiveCollectionSpec,
    raw_len: f64,
) -> EcmaResult<()> {
    let target = if raw_len.is_finite() && raw_len >= 0.0 {
        (raw_len.trunc() as usize).min(10_000)
    } else {
        0
    };
    with_doc_dom(vm, spec.doc_id, |state| {
        if !has_tag_ci(&state.dom, spec.slot, "select") {
            return;
        }
        let opts = collect_select_options(&state.dom, spec.slot, spec.doc_id);
        if target < opts.len() {
            for oh in &opts[target..] {
                state.dom.detach(oh.slot);
            }
            state.dom_mutated = true;
        } else if target > opts.len() {
            for _ in opts.len()..target {
                let opt = state.dom.alloc_slot(
                    NodeKind::Element {
                        tag: "option".to_owned(),
                    },
                    Vec::new(),
                );
                state.dom.append_child(spec.slot, opt);
            }
            state.dom_mutated = true;
        }
    })
}

/// Update `selectedIndex` for a `<select>` element (used by `select.options.selectedIndex = n`).
pub(super) fn set_select_selected_index(
    vm: &mut Vm,
    spec: &LiveCollectionSpec,
    raw_idx: f64,
) -> EcmaResult<()> {
    let target = (raw_idx.is_finite() && raw_idx >= 0.0).then_some(raw_idx.trunc() as usize);
    with_doc_dom(vm, spec.doc_id, |state| {
        if !has_tag_ci(&state.dom, spec.slot, "select") {
            return;
        }
        let opts = collect_select_options(&state.dom, spec.slot, spec.doc_id);
        for (i, h) in opts.into_iter().enumerate() {
            if let Some(node) = state
                .dom
                .get_mut(h.slot)
                .filter(|n| n.generation == h.generation)
            {
                crate::js::element::set_presence_attr(node, "selected", target == Some(i));
            }
        }
        state.dom_mutated = true;
    })
}
