//! Additional Document and Node/Element DOM APIs required by jQuery, Sizzle,
//! Backbone, Vue, Angular, Lit, Preact, and CodeMirror.

use ecmar::{EcmaResult, JsValue, Vm};

use crate::dom::{NO_NODE, NodeKind, SlabDom, parse_html_chunked};
use crate::js::dom_bridge::{build_document_object_for, check_string_limit, with_bridge};
use crate::js::dom_constructors::upgrade_custom_elements_in_subtree;
use crate::js::ecmar_rt::{
    arg, arg_bool, arg_str, dom_exception, js_bool, js_null, js_str, js_undef, range_error,
    throw_dom_exception, type_error,
};
use crate::js::element::{
    ElementHandle, make_element_object, read_handle_from_value, require_live_handle,
};
use crate::js::iframe::{ChildFrameDoc, child_window_store_mut, read_doc_id, with_doc_dom};
use crate::js::web_apis::{
    SimpleSelector, arg_str_cow, find_all_matching, find_first_matching, slot_to_handle,
};

const MAX_QUERY_RESULTS: usize = 4_096;
const MAX_CLONE_DEPTH: usize = 64;
const MAX_ANCESTOR_STEPS: usize = 65_536;
const SYNTHETIC_DOC_ID_BASE: u32 = 0xC000_0000;

pub(crate) use super::node_position::el_compare_document_position;

fn handles_to_js_array(vm: &mut Vm, handles: Vec<ElementHandle>) -> EcmaResult<JsValue> {
    let mut vals = Vec::with_capacity(handles.len());
    for handle in handles {
        vals.push(JsValue::from_handle(make_element_object(handle, vm)?));
    }
    Ok(JsValue::from_handle(
        crate::js::class_list::alloc_dom_collection(vm, vals)?,
    ))
}

/// Implementation of the `document.head` getter.
pub(crate) fn document_get_head(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let found = with_doc_dom(vm, doc_id, |state| {
        find_first_matching(&state.dom, |slot| {
            slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("head"))
        })
        .map(|mut h| {
            h.doc_id = doc_id;
            h
        })
    })?;
    match found {
        Some(handle) => Ok(JsValue::from_handle(make_element_object(handle, vm)?)),
        None => Ok(js_null()),
    }
}

/// Implementation of `document.getElementsByTagName(tag)`.
pub(crate) fn document_get_elements_by_tag_name(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let tag = arg_str_cow(vm, args, 0);
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    check_string_limit(&tag, max_bytes, "tag name")?;
    let match_all = tag == "*";
    let handles = with_doc_dom(vm, doc_id, |state| {
        if !match_all
            && let Some(indexed) = state.with_dom_index_if_ready(doc_id, |dom, index| {
                index
                    .all_simple(SimpleSelector::Tag(tag.as_ref()), MAX_QUERY_RESULTS)
                    .iter()
                    .filter_map(|&slot| slot_to_handle(dom, slot, doc_id))
                    .collect::<Vec<_>>()
            })
        {
            return indexed;
        }
        find_all_matching(
            &state.dom,
            |slot| match_all || slot.tag().is_some_and(|t| t.eq_ignore_ascii_case(&tag)),
            MAX_QUERY_RESULTS,
        )
        .into_iter()
        .map(|mut h| {
            h.doc_id = doc_id;
            h
        })
        .collect::<Vec<_>>()
    })?;
    handles_to_js_array(vm, handles)
}

/// Implementation of `document.getElementsByClassName(names)`.
pub(crate) fn document_get_elements_by_class_name(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let raw = arg_str_cow(vm, args, 0);
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    check_string_limit(&raw, max_bytes, "class name")?;
    let wanted: Vec<&str> = raw.split_ascii_whitespace().collect();
    if wanted.is_empty() {
        return Ok(JsValue::from_handle(
            crate::js::class_list::alloc_dom_collection(vm, Vec::new())?,
        ));
    }
    let handles = with_doc_dom(vm, doc_id, |state| {
        if let [single] = wanted.as_slice()
            && let Some(indexed) = state.with_dom_index_if_ready(doc_id, |dom, index| {
                index
                    .all_simple(SimpleSelector::Class(single), MAX_QUERY_RESULTS)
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
                        .all(|w| cls.split_ascii_whitespace().any(|c| c == *w))
                })
            },
            MAX_QUERY_RESULTS,
        )
        .into_iter()
        .map(|mut h| {
            h.doc_id = doc_id;
            h
        })
        .collect::<Vec<_>>()
    })?;
    handles_to_js_array(vm, handles)
}

/// Implementation of `document.getElementsByName(name)`.
pub(crate) fn document_get_elements_by_name(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let name = arg_str_cow(vm, args, 0);
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    check_string_limit(&name, max_bytes, "element name")?;
    let handles = with_doc_dom(vm, doc_id, |state| {
        find_all_matching(
            &state.dom,
            |slot| slot.attr("name") == Some(name.as_ref()),
            MAX_QUERY_RESULTS,
        )
        .into_iter()
        .map(|mut h| {
            h.doc_id = doc_id;
            h
        })
        .collect::<Vec<_>>()
    })?;
    handles_to_js_array(vm, handles)
}

/// Implementation of `document.implementation.createHTMLDocument(title?)`.
pub(crate) fn document_create_html_document(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let title = match args.first().copied() {
        Some(v) if !v.is_undefined() => {
            let s = vm.format_value(v);
            let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
            check_string_limit(&s, max_bytes, "document title")?;
            Some(s)
        }
        _ => None,
    };
    let (new_doc_id, owner_doc_id) = with_bridge(vm, |state| {
        let mut id = SYNTHETIC_DOC_ID_BASE;
        while state.child_frames.contains_key(&id) {
            id = id.wrapping_add(1).max(SYNTHETIC_DOC_ID_BASE);
        }
        let mut dom = parse_html_chunked(
            "<!doctype html><html><head><title></title></head><body></body></html>",
        );
        let title_slot = dom
            .iter_slots()
            .find(|s| s.tag().is_some_and(|t| t.eq_ignore_ascii_case("title")))
            .map(|s| s.slot_index);
        if let Some(title_text) = title
            && !title_text.is_empty()
            && let Some(slot) = title_slot
        {
            let txt = dom.alloc_slot(NodeKind::Text(title_text), Vec::new());
            dom.append_child(slot, txt);
        }
        state.child_frames.insert(
            id,
            ChildFrameDoc {
                dom,
                url: "about:blank".to_owned(),
                generation: 0,
                loaded: true,
                write_buf: String::new(),
                opaque_origin: false,
                allow_scripts: true,
                inherited_origin_url: None,
            },
        );
        (id, state.active_doc)
    })?;
    if let Some(store) = child_window_store_mut(vm) {
        store.synthetic_doc_owners.insert(new_doc_id, owner_doc_id);
    }
    let doc = build_document_object_for(vm, Some(new_doc_id))?;
    Ok(JsValue::from_handle(doc))
}

/// Implementation of `document.implementation.createDocumentType(name, publicId, systemId)`.
pub(crate) fn document_create_document_type(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let name = arg_str(vm, args, 0);
    let public_id = arg_str(vm, args, 1);
    let system_id = arg_str(vm, args, 2);
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    check_string_limit(&name, max_bytes, "doctype name")?;
    if !super::window::is_valid_xml_name(&name) {
        return Err(crate::js::ecmar_rt::throw_dom_exception(
            vm,
            "InvalidCharacterError",
            "invalid doctype name",
        ));
    }
    let doc_id = with_bridge(vm, |state| state.active_doc)?;
    let attrs = vec![
        ("name".to_owned(), name.clone()),
        ("publicId".to_owned(), public_id.clone()),
        ("systemId".to_owned(), system_id.clone()),
    ];
    let handle = with_doc_dom(vm, doc_id, |state| {
        let slot = state.dom.alloc_slot(
            NodeKind::Element {
                tag: "#doctype".to_owned(),
            },
            attrs,
        );
        let generation = state.dom.get(slot).map_or(0, |n| n.generation);
        state.dom_mutated = true;
        ElementHandle {
            slot,
            generation,
            doc_id,
        }
    })?;
    let dt = make_element_object(handle, vm)?;
    let (name_val, pub_val, sys_val) = (
        js_str(vm, &name)?,
        js_str(vm, &public_id)?,
        js_str(vm, &system_id)?,
    );
    for (k, v) in [
        ("name", name_val),
        ("publicId", pub_val),
        ("systemId", sys_val),
        ("nodeValue", js_null()),
    ] {
        let _ = crate::js::ecmar_rt::define_readonly_prop(vm, dt, k, v);
    }
    let _ = crate::js::ecmar_rt::define_stateless_method(
        vm,
        dt,
        "remove",
        crate::js::element::element_remove,
    );
    Ok(JsValue::from_handle(dt))
}

/// Implementation of `document.implementation.createDocument(namespaceURI, qualifiedName, doctype)`.
pub(crate) fn document_create_document(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let qname_raw = arg(args, 1);
    let qname = if qname_raw.is_nullish() {
        String::new()
    } else {
        let s = vm.format_value(qname_raw);
        let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
        check_string_limit(&s, max_bytes, "qualifiedName")?;
        if !s.is_empty() && !super::window::is_valid_xml_name(&s) {
            return Err(crate::js::ecmar_rt::throw_dom_exception(
                vm,
                "InvalidCharacterError",
                "invalid qualifiedName",
            ));
        }
        s
    };
    let doctype_val = if arg(args, 2).is_nullish() {
        js_null()
    } else {
        arg(args, 2)
    };
    let (new_doc_id, owner_doc_id) = with_bridge(vm, |state| {
        let mut id = SYNTHETIC_DOC_ID_BASE;
        while state.child_frames.contains_key(&id) {
            id = id.wrapping_add(1).max(SYNTHETIC_DOC_ID_BASE);
        }
        let mut dom = SlabDom::new();
        if !qname.is_empty() {
            let root = dom.alloc_slot(NodeKind::Element { tag: qname }, Vec::new());
            let doc_slot = dom.document_slot();
            dom.append_child(doc_slot, root);
        }
        state.xml_docs.insert(Some(id));
        state.child_frames.insert(
            id,
            ChildFrameDoc {
                dom,
                url: "about:blank".to_owned(),
                generation: 0,
                loaded: true,
                write_buf: String::new(),
                opaque_origin: false,
                allow_scripts: true,
                inherited_origin_url: None,
            },
        );
        (id, state.active_doc)
    })?;
    if let Some(store) = child_window_store_mut(vm) {
        store.synthetic_doc_owners.insert(new_doc_id, owner_doc_id);
    }
    let doc = build_document_object_for(vm, Some(new_doc_id))?;
    let _ = crate::js::ecmar_rt::define_readonly_prop(vm, doc, "doctype", doctype_val);
    if let Some(dt_h) = doctype_val.as_handle() {
        let _ = crate::js::ecmar_rt::define_readonly_prop(
            vm,
            dt_h,
            "ownerDocument",
            JsValue::from_handle(doc),
        );
    }
    Ok(JsValue::from_handle(doc))
}

fn clone_node_same_dom(
    dom: &mut SlabDom,
    src_idx: u32,
    deep: bool,
    depth: usize,
    remaining: &mut usize,
) -> Option<u32> {
    if depth > MAX_CLONE_DEPTH || *remaining == 0 {
        return None;
    }
    let (kind, attrs, children) = {
        let node = dom.get(src_idx)?;
        let cloned_kind = match &node.kind {
            NodeKind::Element { tag } => NodeKind::Element { tag: tag.clone() },
            NodeKind::Text(text) => NodeKind::Text(text.clone()),
            NodeKind::CDataSection(text) => NodeKind::CDataSection(text.clone()),
            NodeKind::ProcessingInstruction { target, data } => NodeKind::ProcessingInstruction {
                target: target.clone(),
                data: data.clone(),
            },
            NodeKind::Comment(text) => NodeKind::Comment(text.clone()),
            _ => return None,
        };
        let cloned_children = if deep {
            node.children.clone()
        } else {
            Vec::new()
        };
        (cloned_kind, node.attrs.clone(), cloned_children)
    };
    *remaining = remaining.saturating_sub(1);
    let new_slot = dom.alloc_slot(kind, attrs);
    for child in children {
        if let Some(child_clone) =
            clone_node_same_dom(dom, child, true, depth.saturating_add(1), remaining)
        {
            dom.append_child(new_slot, child_clone);
        }
    }
    Some(new_slot)
}

/// Implementation of `node.cloneNode(deep?)`.
pub(super) fn el_clone_node(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let deep = arg_bool(vm, args, 0);
    let cloned = with_doc_dom(vm, handle.doc_id, |state| {
        state.dom.get_checked(handle.slot, handle.generation)?;
        let budget = state
            .limits
            .max_created_elements
            .saturating_sub(state.created_elements);
        if budget == 0 {
            return None;
        }
        let mut remaining = budget;
        let new_slot = clone_node_same_dom(&mut state.dom, handle.slot, deep, 0, &mut remaining)?;
        state.created_elements = state
            .created_elements
            .saturating_add(budget.saturating_sub(remaining));
        let generation = state.dom.get(new_slot).map_or(0, |n| n.generation);
        state.dom_mutated = true;
        Some(ElementHandle {
            slot: new_slot,
            generation,
            doc_id: handle.doc_id,
        })
    })?
    .ok_or_else(|| range_error("cloneNode failed or limit exceeded"))?;
    upgrade_custom_elements_in_subtree(vm, cloned.clone())?;
    Ok(JsValue::from_handle(make_element_object(cloned, vm)?))
}

/// Implementation of `node.contains(other)`.
pub(super) fn el_contains(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let Some(other) = read_handle_from_value(vm, arg(args, 0)) else {
        return Ok(js_bool(false));
    };
    if handle.doc_id != other.doc_id {
        return Ok(js_bool(false));
    }
    if handle.slot == other.slot && handle.generation == other.generation {
        return Ok(js_bool(true));
    }
    let contains = with_doc_dom(vm, handle.doc_id, |state| {
        if state
            .dom
            .get_checked(handle.slot, handle.generation)
            .is_none()
            || state
                .dom
                .get_checked(other.slot, other.generation)
                .is_none()
        {
            return false;
        }
        let mut cur = other.slot;
        for _ in 0..MAX_ANCESTOR_STEPS {
            let Some(node) = state.dom.get(cur) else {
                return false;
            };
            if node.parent == NO_NODE {
                return false;
            }
            if node.parent == handle.slot {
                return true;
            }
            cur = node.parent;
        }
        false
    })?;
    Ok(js_bool(contains))
}

pub(super) fn root_to_node_chain(dom: &SlabDom, slot: u32) -> Vec<u32> {
    let mut chain = Vec::new();
    let mut cur = slot;
    for _ in 0..MAX_ANCESTOR_STEPS {
        chain.push(cur);
        let Some(node) = dom.get(cur) else {
            break;
        };
        if node.parent == NO_NODE {
            break;
        }
        cur = node.parent;
    }
    chain.reverse();
    chain
}

/// Implementation of `node.isSameNode(other)`.
pub(super) fn el_is_same_node(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let Some(other) = read_handle_from_value(vm, arg(args, 0)) else {
        return Ok(js_bool(false));
    };
    Ok(js_bool(
        handle.doc_id == other.doc_id
            && handle.slot == other.slot
            && handle.generation == other.generation,
    ))
}

fn nodes_equal_same_dom(dom: &SlabDom, a_slot: u32, b_slot: u32, depth: usize) -> bool {
    if depth > 256 {
        return false;
    }
    if a_slot == b_slot {
        return true;
    }
    let (Some(a), Some(b)) = (dom.get(a_slot), dom.get(b_slot)) else {
        return false;
    };
    if a.kind != b.kind || a.attrs.len() != b.attrs.len() || a.children.len() != b.children.len() {
        return false;
    }
    for (k, v) in &a.attrs {
        if !b.attrs.iter().any(|(bk, bv)| bk == k && bv == v) {
            return false;
        }
    }
    for (&ac, &bc) in a.children.iter().zip(b.children.iter()) {
        if !nodes_equal_same_dom(dom, ac, bc, depth + 1) {
            return false;
        }
    }
    true
}

/// Implementation of `node.isEqualNode(other)`.
pub(super) fn el_is_equal_node(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let Some(other) = read_handle_from_value(vm, arg(args, 0)) else {
        return Ok(js_bool(false));
    };
    if handle.doc_id == other.doc_id
        && handle.slot == other.slot
        && handle.generation == other.generation
    {
        return Ok(js_bool(true));
    }
    if handle.doc_id != other.doc_id {
        return Ok(js_bool(false));
    }
    let eq = with_doc_dom(vm, handle.doc_id, |state| {
        if state
            .dom
            .get_checked(handle.slot, handle.generation)
            .is_none()
            || state
                .dom
                .get_checked(other.slot, other.generation)
                .is_none()
        {
            return false;
        }
        nodes_equal_same_dom(&state.dom, handle.slot, other.slot, 0)
    })?;
    Ok(js_bool(eq))
}

fn adjacent_insert_target(
    dom: &SlabDom,
    slot: u32,
    parent_slot: u32,
    position: &str,
) -> Option<(u32, Option<u32>)> {
    match position {
        "beforeend" => Some((slot, None)),
        "afterbegin" => {
            let first = dom.get(slot).and_then(|n| n.children.first().copied());
            Some((slot, first))
        }
        "beforebegin" if parent_slot != NO_NODE => Some((parent_slot, Some(slot))),
        "afterend" if parent_slot != NO_NODE => {
            let next = dom.get(parent_slot).and_then(|p| {
                let pos = p.children.iter().position(|&c| c == slot)?;
                p.children.get(pos + 1).copied()
            });
            Some((parent_slot, next))
        }
        _ => None,
    }
}

pub(super) fn el_insert_adjacent_html(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let position = arg_str(vm, args, 0).to_ascii_lowercase();
    if !matches!(
        position.as_str(),
        "beforebegin" | "afterbegin" | "beforeend" | "afterend"
    ) {
        return Err(dom_exception(
            "SyntaxError",
            "invalid insertAdjacentHTML position",
        ));
    }
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    let html = arg_str_cow(vm, args, 1);
    check_string_limit(&html, max_bytes, "insertAdjacentHTML")?;
    let outcome = with_doc_dom(vm, handle.doc_id, |st| {
        let Some(node) = st.dom.get_checked(handle.slot, handle.generation) else {
            return Ok(());
        };
        let parent_slot = node.parent;
        let Some((target_parent, before)) =
            adjacent_insert_target(&st.dom, handle.slot, parent_slot, position.as_str())
        else {
            return Err("NoModificationAllowedError");
        };
        if html.is_empty() {
            return Ok(());
        }
        if !html.contains('<') && !html.contains('&') {
            let txt_slot = st
                .dom
                .alloc_slot(NodeKind::Text(html.into_owned()), Vec::new());
            match before {
                Some(anchor) => {
                    st.dom.insert_before(target_parent, txt_slot, anchor);
                }
                None => st.dom.append_child(target_parent, txt_slot),
            }
            st.dom_mutated = true;
            return Ok(());
        }
        let mut tag_buf = [0u8; 32];
        let mut tag_owned = String::new();
        let context_tag = {
            let raw = st
                .dom
                .get(target_parent)
                .and_then(|n| n.tag())
                .unwrap_or("div");
            if let Some(dst) = tag_buf.get_mut(..raw.len()) {
                dst.copy_from_slice(raw.as_bytes());
                std::str::from_utf8(dst).unwrap_or("div")
            } else {
                tag_owned.push_str(raw);
                tag_owned.as_str()
            }
        };
        let parsed = st
            .dom
            .parse_html_fragment_into(NO_NODE, context_tag, html.as_ref());
        match before {
            Some(anchor) => {
                for slot in parsed {
                    st.dom.insert_before(target_parent, slot, anchor);
                }
            }
            None => {
                for slot in parsed {
                    st.dom.append_child(target_parent, slot);
                }
            }
        }
        st.dom_mutated = true;
        Ok(())
    })?;
    outcome.map_err(|name| throw_dom_exception(vm, name, "The element has no parent."))?;
    Ok(js_undef())
}

pub(super) fn el_insert_adjacent_text(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    if args.len() < 2 {
        return Err(type_error("insertAdjacentText requires 2 arguments"));
    }
    let position = arg_str(vm, args, 0).to_ascii_lowercase();
    if !matches!(
        position.as_str(),
        "beforebegin" | "afterbegin" | "beforeend" | "afterend"
    ) {
        return Err(throw_dom_exception(
            vm,
            "SyntaxError",
            "invalid insertAdjacentText position",
        ));
    }
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    let data = arg_str_cow(vm, args, 1);
    check_string_limit(&data, max_bytes, "insertAdjacentText")?;
    let outcome = with_doc_dom(vm, handle.doc_id, |st| {
        let Some(node) = st.dom.get_checked(handle.slot, handle.generation) else {
            return Ok(());
        };
        let parent_slot = node.parent;
        let Some((target_parent, before)) =
            adjacent_insert_target(&st.dom, handle.slot, parent_slot, position.as_str())
        else {
            return Ok(());
        };
        if st
            .dom
            .get(target_parent)
            .is_some_and(|p| matches!(p.kind, NodeKind::Document))
        {
            return Err("cannot insert Text node as a child of Document");
        }
        let txt_slot = st
            .dom
            .alloc_slot(NodeKind::Text(data.into_owned()), Vec::new());
        match before {
            Some(anchor) => {
                st.dom.insert_before(target_parent, txt_slot, anchor);
            }
            None => st.dom.append_child(target_parent, txt_slot),
        }
        st.dom_mutated = true;
        Ok(())
    })?;
    outcome.map_err(|msg| throw_dom_exception(vm, "HierarchyRequestError", msg))?;
    Ok(js_undef())
}

pub(crate) use super::node_editable::{
    element_get_content_editable, element_is_content_editable, element_set_content_editable,
    node_normalize,
};

#[cfg(test)]
mod tests {

    use crate::dom::parse_html_chunked;
    use crate::js::backend::JsLimits;
    use crate::js::realm::FrameJsRealm;

    #[test]
    fn document_and_element_node_ops_support_sizzle_and_jquery_checks() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><head><title>T</title></head><body><div id="a" class="x y"><span id="b" class="x">hi</span></div><p id="c"></p><div id="out"></div></body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                r#"
                var docMeta = [document.nodeType, document.nodeName, document.compatMode, !!document.head, document.activeElement.nodeName === "BODY"].join(",");
                var byTag = document.getElementsByTagName("span").length;
                var byAll = document.getElementsByTagName("*").length > 3;
                var byCls = document.getElementsByClassName("x").length;
                var byMulti = document.getElementsByClassName("y x").length;
                var sub = document.implementation.createHTMLDocument("Sub");
                var subOk = sub.nodeType === 9 && sub.title === "Sub" && !!sub.head && !!sub.body && sub.getElementsByTagName("span").length === 0;
                var a = document.getElementById("a");
                var b = document.getElementById("b");
                var c = document.getElementById("c");
                var detached = document.createElement("div");
                var shallow = a.cloneNode(false);
                var deep = a.cloneNode(true);
                var cloneOk = shallow.id === "a" && shallow.childNodes.length === 0 && deep.childNodes.length === 1 && deep.firstChild.textContent === "hi";
                var containsOk = a.contains(a) && a.contains(b) && !a.contains(c) && !a.contains(detached) && !a.contains(null);
                var cmp = [
                    a.compareDocumentPosition(a),
                    a.compareDocumentPosition(b),
                    b.compareDocumentPosition(a),
                    a.compareDocumentPosition(c),
                    c.compareDocumentPosition(a),
                    a.compareDocumentPosition(detached)
                ].join(",");
                document.getElementById("out").textContent = [docMeta, byTag, byAll, byCls, byMulti, subOk, cloneOk, containsOk, cmp].join("|");
                "#,
                JsLimits::default(),
                Some("http://127.0.0.1:8080/index.html"),
                None,
                &cache,
            )
            .expect("eval document and node ops");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(
            dom.text_content(out_slot.slot_index),
            "9,#document,CSS1Compat,true,true|1|true|2|1|true|true|true|0,20,10,4,2,37"
        );
    }

    #[test]
    fn node_normalize_merges_adjacent_text_and_removes_empty_recursively() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><body><div id="root"><span id="nested"></span></div><div id="out"></div></body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                r#"
                var root = document.getElementById("root");
                var nested = document.getElementById("nested");
                root.appendChild(document.createTextNode(""));
                var first = document.createTextNode("a");
                root.appendChild(first);
                root.appendChild(document.createTextNode(""));
                root.appendChild(document.createTextNode("b"));
                nested.appendChild(document.createTextNode(""));
                nested.appendChild(document.createTextNode("x"));
                nested.appendChild(document.createTextNode("y"));
                nested.appendChild(document.createTextNode(""));
                root.normalize();
                var out = [
                    root.childNodes.length,
                    nested.childNodes.length,
                    nested.firstChild.nodeValue,
                    root.childNodes[1].nodeValue,
                    first.nodeValue
                ].join("|");
                document.getElementById("out").textContent = out;
                "#,
                JsLimits::default(),
                Some("http://127.0.0.1:8080/index.html"),
                None,
                &cache,
            )
            .expect("eval normalize");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(dom.text_content(out_slot.slot_index), "2|1|xy|ab|ab");
    }

    #[test]
    fn get_elements_by_name_returns_matches_in_tree_order() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><body><div id="d1" name="target"><input id="i1" name="target" /><span id="s1" name="TARGET"></span><p id="p1" name="other"></p></div><button id="b1" name="target"></button><div id="out"></div></body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                r#"
                var hits = document.getElementsByName("target");
                var order = [];
                hits.forEach(function(el) { order.push(el.id); });
                var iterIds = [];
                for (var el of hits) { iterIds.push(el.id); }
                var missing = document.getElementsByName("missing");
                var empty = document.getElementsByName("");
                var sub = document.implementation.createHTMLDocument("Sub");
                var subEl = sub.createElement("input");
                subEl.setAttribute("name", "target");
                sub.body.appendChild(subEl);
                var subHits = sub.getElementsByName("target");
                document.getElementById("out").textContent = [
                    hits.length,
                    hits[0].id,
                    hits.item(1).id,
                    hits.item(2).id,
                    hits.item(3) === null,
                    order.join(","),
                    iterIds.join(","),
                    missing.length,
                    empty.length,
                    subHits.length
                ].join("|");
                "#,
                JsLimits::default(),
                Some("http://127.0.0.1:8080/index.html"),
                None,
                &cache,
            )
            .expect("eval getElementsByName");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(
            dom.text_content(out_slot.slot_index),
            "3|d1|i1|b1|true|d1,i1,b1|d1,i1,b1|0|0|1"
        );
    }

    #[test]
    fn element_insert_adjacent_text_positions_case_detached_and_errors() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><body><div id="parent"><span id="target">mid</span></div><div id="out"></div></body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                r#"
                var parent = document.getElementById("parent");
                var target = document.getElementById("target");
                target.insertAdjacentText("BEFOREBEGIN", "1");
                target.insertAdjacentText("AfterBegin", "2");
                target.insertAdjacentText("beforeEnd", "3");
                target.insertAdjacentText("afterEnd", "4");

                var order = [];
                for (var i = 0; i < parent.childNodes.length; i++) {
                    var n = parent.childNodes[i];
                    order.push(n.nodeType + ":" + (n.nodeType === 3 ? n.nodeValue : n.textContent));
                }

                var detached = document.createElement("div");
                var r1 = detached.insertAdjacentText("beforebegin", "x");
                var r2 = detached.insertAdjacentText("afterend", "y");
                var detachedOk = r1 === undefined && r2 === undefined && detached.parentNode === null && detached.childNodes.length === 0;

                detached.insertAdjacentText("beforeend", undefined);
                var undefOk = detached.textContent === "undefined";

                var emptyHolder = document.createElement("div");
                emptyHolder.insertAdjacentText("beforeend", "");
                var emptyTextOk = emptyHolder.childNodes.length === 1 && emptyHolder.firstChild.nodeType === 3 && emptyHolder.firstChild.nodeValue === "";

                var invalidName = "";
                try {
                    target.insertAdjacentText("invalid", "x");
                } catch (e) {
                    invalidName = e.name;
                }

                var hierarchyName = "";
                try {
                    document.documentElement.insertAdjacentText("beforebegin", "x");
                } catch (e) {
                    hierarchyName = e.name;
                }

                var arityOk = false;
                try {
                    target.insertAdjacentText("beforeend");
                } catch (e) {
                    arityOk = e.name === "TypeError";
                }

                document.getElementById("out").textContent = [
                    order.join(","),
                    detachedOk,
                    undefOk,
                    emptyTextOk,
                    invalidName,
                    hierarchyName,
                    arityOk
                ].join("|");
                "#,
                JsLimits::default(),
                Some("http://127.0.0.1:8080/index.html"),
                None,
                &cache,
            )
            .expect("eval insertAdjacentText");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(
            dom.text_content(out_slot.slot_index),
            "3:1,1:2mid3,3:4|true|true|true|SyntaxError|HierarchyRequestError|true"
        );
    }

    #[test]
    fn create_document_type_is_slab_backed_and_appendable() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><body><div id="box"></div><div id="out"></div></body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                r#"
                var dt = document.implementation.createDocumentType("svg", "-//W3C//DTD SVG 1.1//EN", "http://www.w3.org/Graphics/SVG/1.1/DTD/svg11.dtd");
                var meta = [
                    dt instanceof DocumentType,
                    dt.nodeType === 10,
                    dt.nodeName === "svg",
                    dt.name === "svg",
                    dt.publicId === "-//W3C//DTD SVG 1.1//EN",
                    dt.systemId === "http://www.w3.org/Graphics/SVG/1.1/DTD/svg11.dtd",
                    dt.ownerDocument === document,
                    dt.parentNode === null
                ].every(Boolean);
                var box = document.getElementById("box");
                box.appendChild(dt);
                var appended = dt.parentNode === box && box.firstChild === dt;
                dt.remove();
                var removed = dt.parentNode === null && box.childNodes.length === 0;
                document.getElementById("out").textContent = [meta, appended, removed].join("|");
                "#,
                JsLimits::default(),
                Some("http://127.0.0.1:8080/index.html"),
                None,
                &cache,
            )
            .expect("eval createDocumentType");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(dom.text_content(out_slot.slot_index), "true|true|true");
    }

    #[test]
    fn node_is_equal_node_and_insert_adjacent_html_detached_error() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><body><div id="a"><span>x</span></div><div id="b"><span>x</span></div><div id="out"></div></body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                r#"
                var a = document.getElementById("a");
                var b = document.getElementById("b");
                var t1 = document.createTextNode("hi");
                var t2 = document.createTextNode("hi");
                var c1 = document.createComment("c");
                var c2 = document.createComment("c");
                var eqOk = !a.isEqualNode(b) && a.isEqualNode(a.cloneNode(true)) && t1.isEqualNode(t2) && c1.isEqualNode(c2) && !t1.isEqualNode(c1);
                var detached = document.createElement("div");
                var errName = "none";
                try { detached.insertAdjacentHTML("beforebegin", "<b>x</b>"); } catch (e) { errName = e.name; }
                document.getElementById("out").textContent = [eqOk, errName].join("|");
                "#,
                JsLimits::default(),
                Some("http://127.0.0.1:8080/index.html"),
                None,
                &cache,
            )
            .expect("eval isEqualNode and detached insertAdjacentHTML");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(
            dom.text_content(out_slot.slot_index),
            "true|NoModificationAllowedError"
        );
    }
}
