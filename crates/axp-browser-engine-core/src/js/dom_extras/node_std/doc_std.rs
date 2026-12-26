//! Standard `Document.prototype` members and document cloning helpers.

use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::dom::{NO_NODE, NodeKind, NodeSlot, SlabDom};
use crate::js::class_list::alloc_html_collection;
use crate::js::dom_bridge::{build_document_object_for, check_string_limit, with_bridge};
use crate::js::ecmar_rt::{
    StatelessMethodFn, arg, arg_str, define_stateless_accessor, define_stateless_method,
    get_vm_data, get_vm_data_mut, js_bool, js_null, js_num, js_str, js_undef, range_error,
    set_prop, set_vm_data, throw_dom_exception, type_error,
};
use crate::js::element::{
    ElementHandle, is_ancestor_or_too_deep, make_element_object, read_handle_from_value,
};
use crate::js::iframe::{ChildFrameDoc, child_window_store_mut, read_doc_id, with_doc_dom};
use crate::js::web_apis::arg_str_cow;

use super::doc_collections::{DocCollectionKind, alloc_doc_all, live_doc_collection};
use super::node_ns::inferred_element_ns;

const MAX_COLLECTION_RESULTS: usize = 16_384;
const MAX_CLONE_DEPTH: usize = 64;
const SYNTHETIC_DOC_ID_BASE: u32 = 0xC000_0000;

#[derive(Default)]
struct DesignModeStore {
    by_doc: HashMap<Option<u32>, bool>,
}

/// Install standard `Document.prototype` members so `document`, `newdoc`,
/// `new Document()`, and iframe documents share one implementation.
pub(super) fn install_document_std_proto(vm: &mut Vm, proto: Handle) -> EcmaResult<()> {
    let getters: [(&str, StatelessMethodFn); 18] = [
        ("doctype", doc_get_doctype),
        ("characterSet", doc_get_utf8),
        ("charset", doc_get_utf8),
        ("inputEncoding", doc_get_utf8),
        ("contentType", doc_get_content_type),
        ("lastModified", doc_get_last_modified),
        ("images", doc_get_images),
        ("embeds", doc_get_embeds),
        ("plugins", doc_get_embeds),
        ("links", doc_get_links),
        ("forms", doc_get_forms),
        ("scripts", doc_get_scripts),
        ("anchors", doc_get_anchors),
        ("all", doc_get_all),
        ("hidden", doc_get_hidden),
        ("visibilityState", doc_get_visibility_state),
        ("dir", doc_get_dir),
        ("designMode", doc_get_design_mode),
    ];
    for (name, getter) in getters {
        let setter: Option<StatelessMethodFn> = match name {
            "dir" => Some(doc_set_dir),
            "designMode" => Some(doc_set_design_mode),
            _ => None,
        };
        define_stateless_accessor(vm, proto, name, Some(getter), setter)?;
    }
    let methods: [(&str, StatelessMethodFn); 5] = [
        ("adoptNode", doc_adopt_node),
        ("getElementsByTagNameNS", doc_get_elements_by_tag_name_ns),
        ("createAttribute", doc_create_attribute),
        ("createAttributeNS", doc_create_attribute_ns),
        ("replaceChildren", doc_replace_children),
    ];
    for (name, f) in methods {
        define_stateless_method(vm, proto, name, f)?;
    }
    Ok(())
}

/// Validate inserting `child_slot` directly under `Document`.
pub(crate) fn validate_document_child_insert(
    dom: &SlabDom,
    parent_slot: u32,
    child_slot: u32,
) -> Result<(), (&'static str, &'static str)> {
    let Some(node) = dom.get(child_slot) else {
        return Err(("NotFoundError", "target child is stale or removed"));
    };
    match &node.kind {
        NodeKind::Text(_) | NodeKind::CDataSection(_) => Err((
            "HierarchyRequestError",
            "Cannot insert Text node as a child of Document.",
        )),
        NodeKind::Element { tag } if tag == "#doctype" => {
            let has_doctype = dom.get(parent_slot).is_some_and(|p| {
                p.children.iter().any(|&c| {
                    c != child_slot && dom.get(c).and_then(NodeSlot::tag) == Some("#doctype")
                })
            });
            if has_doctype {
                Err((
                    "HierarchyRequestError",
                    "Only one doctype on document allowed.",
                ))
            } else {
                Ok(())
            }
        }
        NodeKind::Element { tag } if tag != "#fragment" => {
            let has_el = dom.get(parent_slot).is_some_and(|p| {
                p.children
                    .iter()
                    .any(|&c| c != child_slot && dom.get(c).is_some_and(NodeSlot::is_real_element))
            });
            if has_el {
                Err((
                    "HierarchyRequestError",
                    "Only one element on document allowed.",
                ))
            } else {
                Ok(())
            }
        }
        _ => Ok(()),
    }
}

/// Allocate a `DOMRect`-shaped object inheriting from `DOMRect.prototype`.
pub(crate) fn build_dom_rect_obj(
    vm: &mut Vm,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
) -> EcmaResult<Handle> {
    let proto = vm
        .get_global("DOMRect")
        .and_then(|v| v.as_handle())
        .and_then(|c| {
            crate::js::ecmar_rt::get_prop(vm, c, "prototype")
                .ok()?
                .as_handle()
        });
    let rect = crate::js::ecmar_rt::alloc_object_with_proto(vm, proto)?;
    let (left, right) = (x.min(x + w), x.max(x + w));
    let (top, bottom) = (y.min(y + h), y.max(y + h));
    for (k, v) in [
        ("x", x),
        ("y", y),
        ("left", left),
        ("top", top),
        ("right", right),
        ("bottom", bottom),
        ("width", w),
        ("height", h),
    ] {
        crate::js::ecmar_rt::define_readonly_prop(vm, rect, k, js_num(v))?;
    }
    Ok(rect)
}

/// Clone a `Document` node into a new synthetic document.
pub(crate) fn clone_document_node(
    vm: &mut Vm,
    handle: &ElementHandle,
    deep: bool,
) -> EcmaResult<JsValue> {
    let (new_doc_id, owner_doc_id) = with_bridge(vm, |state| {
        let mut id = SYNTHETIC_DOC_ID_BASE;
        while state.child_frames.contains_key(&id) {
            id = id.wrapping_add(1).max(SYNTHETIC_DOC_ID_BASE);
        }
        let src_dom = match handle.doc_id {
            None => &state.dom,
            Some(did) => match state.child_frames.get(&did) {
                Some(cf) => &cf.dom,
                None => return None,
            },
        };
        let mut dom = SlabDom::new();
        if deep {
            let doc_slot = dom.document_slot();
            let children = src_dom
                .get(src_dom.document_slot())
                .map(|n| n.children.clone())
                .unwrap_or_default();
            let mut remaining = state.limits.max_created_elements;
            for c in children {
                if let Some(cloned_c) = clone_across_doms(src_dom, c, &mut dom, 0, &mut remaining) {
                    dom.append_child(doc_slot, cloned_c);
                }
            }
        }
        if state.xml_docs.contains(&handle.doc_id) {
            state.xml_docs.insert(Some(id));
        }
        state.child_frames.insert(
            id,
            ChildFrameDoc {
                dom,
                url: state
                    .document_base_url_for(handle.doc_id)
                    .unwrap_or("about:blank")
                    .to_owned(),
                generation: 0,
                loaded: true,
                write_buf: String::new(),
                opaque_origin: false,
                allow_scripts: true,
                inherited_origin_url: None,
            },
        );
        Some((id, state.active_doc))
    })?
    .ok_or_else(|| range_error("cloneNode failed for document"))?;
    if let Some(store) = child_window_store_mut(vm) {
        store.synthetic_doc_owners.insert(new_doc_id, owner_doc_id);
    }
    Ok(JsValue::from_handle(build_document_object_for(
        vm,
        Some(new_doc_id),
    )?))
}

fn clone_across_doms(
    src_dom: &SlabDom,
    src_idx: u32,
    dst_dom: &mut SlabDom,
    depth: usize,
    remaining: &mut usize,
) -> Option<u32> {
    if depth > MAX_CLONE_DEPTH || *remaining == 0 {
        return None;
    }
    let node = src_dom.get(src_idx)?;
    let kind = match &node.kind {
        NodeKind::Element { tag } => NodeKind::Element { tag: tag.clone() },
        NodeKind::Text(t) => NodeKind::Text(t.clone()),
        NodeKind::CDataSection(t) => NodeKind::CDataSection(t.clone()),
        NodeKind::ProcessingInstruction { target, data } => NodeKind::ProcessingInstruction {
            target: target.clone(),
            data: data.clone(),
        },
        NodeKind::Comment(t) => NodeKind::Comment(t.clone()),
        _ => return None,
    };
    *remaining = remaining.saturating_sub(1);
    let new_slot = dst_dom.alloc_slot(kind, node.attrs.clone());
    for &c in &node.children {
        if let Some(child_clone) =
            clone_across_doms(src_dom, c, dst_dom, depth.saturating_add(1), remaining)
        {
            dst_dom.append_child(new_slot, child_clone);
        }
    }
    Some(new_slot)
}

pub(in crate::js::dom_extras) fn is_real_element(slot: &NodeSlot) -> bool {
    slot.is_real_element()
}

fn doc_get_doctype(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let found = with_doc_dom(vm, doc_id, |state| {
        let doc = state.dom.get(state.dom.document_slot())?;
        doc.children.iter().find_map(|&c| {
            let n = state.dom.get(c)?;
            (n.tag() == Some("#doctype")).then_some(ElementHandle {
                slot: n.slot_index,
                generation: n.generation,
                doc_id,
            })
        })
    })?;
    match found {
        Some(h) => Ok(JsValue::from_handle(make_element_object(h, vm)?)),
        None => Ok(js_null()),
    }
}

fn doc_get_utf8(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    js_str(vm, "UTF-8")
}

fn doc_get_content_type(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let is_xml = with_bridge(vm, |state| state.xml_docs.contains(&doc_id))?;
    js_str(
        vm,
        if is_xml {
            "application/xml"
        } else {
            "text/html"
        },
    )
}

fn doc_get_hidden(_vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    Ok(js_bool(false))
}

fn doc_get_visibility_state(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    js_str(vm, "visible")
}

fn format_unix_last_modified(secs: u64) -> String {
    let days_total = (secs / 86_400) as i64;
    let sod = secs % 86_400;
    let hour = sod / 3_600;
    let minute = (sod % 3_600) / 60;
    let second = sod % 60;
    let z = days_total + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{m:02}/{d:02}/{year:04} {hour:02}:{minute:02}:{second:02}")
}

fn doc_get_last_modified(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    js_str(vm, &format_unix_last_modified(secs))
}

fn doc_get_dir(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let dir = with_doc_dom(vm, doc_id, |state| {
        let doc = state.dom.get(state.dom.document_slot())?;
        let html = doc.children.iter().copied().find_map(|c| {
            let n = state.dom.get(c)?;
            n.tag()
                .is_some_and(|t| t.eq_ignore_ascii_case("html"))
                .then_some(n)
        })?;
        Some(html.attr("dir").unwrap_or("").to_owned())
    })?
    .unwrap_or_default();
    js_str(vm, &dir)
}

fn doc_set_dir(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let val = arg_str(vm, args, 0);
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    check_string_limit(&val, max_bytes, "document.dir")?;
    with_doc_dom(vm, doc_id, |state| {
        let html_slot = state.dom.get(state.dom.document_slot()).and_then(|doc| {
            doc.children.iter().copied().find(|&c| {
                state
                    .dom
                    .get(c)
                    .and_then(NodeSlot::tag)
                    .is_some_and(|t| t.eq_ignore_ascii_case("html"))
            })
        });
        if let Some(slot) = html_slot
            && let Some(node) = state.dom.get_mut(slot)
        {
            node.set_attr("dir", val);
            state.dom_mutated = true;
        }
    })?;
    Ok(js_undef())
}

fn doc_get_design_mode(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let on = get_vm_data::<DesignModeStore>(vm)
        .and_then(|s| s.by_doc.get(&doc_id).copied())
        .unwrap_or(false);
    js_str(vm, if on { "on" } else { "off" })
}

fn doc_set_design_mode(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let val = arg_str(vm, args, 0).to_ascii_lowercase();
    let mode = match val.as_str() {
        "on" => true,
        "off" => false,
        _ => return Ok(js_undef()),
    };
    if let Some(store) = get_vm_data_mut::<DesignModeStore>(vm) {
        store.by_doc.insert(doc_id, mode);
    } else {
        let mut store = DesignModeStore::default();
        store.by_doc.insert(doc_id, mode);
        set_vm_data(vm, store);
    }
    Ok(js_undef())
}

fn doc_get_images(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    live_doc_collection(vm, this, DocCollectionKind::Images)
}

fn doc_get_embeds(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    live_doc_collection(vm, this, DocCollectionKind::Embeds)
}

fn doc_get_links(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    live_doc_collection(vm, this, DocCollectionKind::Links)
}

fn doc_get_forms(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    live_doc_collection(vm, this, DocCollectionKind::Forms)
}

fn doc_get_scripts(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    live_doc_collection(vm, this, DocCollectionKind::Scripts)
}

fn doc_get_anchors(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    live_doc_collection(vm, this, DocCollectionKind::Anchors)
}

fn doc_get_all(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    alloc_doc_all(vm, this)
}

fn doc_adopt_node(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target_doc_id = read_doc_id(vm, this);
    let node_val = arg(args, 0);
    let child = read_handle_from_value(vm, node_val)
        .ok_or_else(|| type_error("adoptNode requires a DOM node"))?;
    let bad_kind = with_doc_dom(vm, child.doc_id, |state| {
        let node = state.dom.get_checked(child.slot, child.generation)?;
        match &node.kind {
            NodeKind::Document => Some(("NotSupportedError", "cannot adopt a Document node")),
            NodeKind::ShadowRoot(_) => {
                Some(("HierarchyRequestError", "cannot adopt a ShadowRoot node"))
            }
            _ => None,
        }
    })?;
    if let Some((name, msg)) = bad_kind {
        return Err(throw_dom_exception(vm, name, msg));
    }
    if child.doc_id == target_doc_id {
        with_doc_dom(vm, child.doc_id, |state| {
            if state
                .dom
                .get_checked(child.slot, child.generation)
                .is_some_and(|n| n.parent != NO_NODE)
            {
                state.dom.detach(child.slot);
                state.dom_mutated = true;
            }
        })?;
        return Ok(node_val);
    }
    let _adopted = crate::js::dom_ranges::adopt_node_into_doc(vm, node_val, child, target_doc_id)?;
    Ok(node_val)
}

fn doc_get_elements_by_tag_name_ns(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    let ns_arg = arg(args, 0);
    let ns_filter: Option<String> = if ns_arg.is_nullish() {
        None
    } else {
        let s = vm.format_value(ns_arg);
        check_string_limit(&s, max_bytes, "namespaceURI")?;
        (!s.is_empty()).then_some(s)
    };
    let local_name = arg_str_cow(vm, args, 1);
    check_string_limit(&local_name, max_bytes, "localName")?;
    let ns_star = ns_filter.as_deref() == Some("*");
    let local_star = local_name == "*";
    let handles = with_doc_dom(vm, doc_id, |state| {
        let mut out = Vec::new();
        let mut stack = vec![state.dom.document_slot()];
        while let Some(slot) = stack.pop() {
            if out.len() >= MAX_COLLECTION_RESULTS {
                break;
            }
            let Some(node) = state.dom.get(slot) else {
                continue;
            };
            if is_real_element(node)
                && let Some(tag) = node.tag()
            {
                let el_local = tag.split_once(':').map_or(tag, |(_, l)| l);
                let local_ok = local_star || el_local == local_name.as_ref();
                if local_ok {
                    let ns_ok = if ns_star {
                        true
                    } else {
                        let el_ns = inferred_element_ns(
                            &state.dom,
                            &state.element_namespaces,
                            doc_id,
                            slot,
                        );
                        el_ns.as_deref() == ns_filter.as_deref()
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
    })?;
    let mut vals = Vec::with_capacity(handles.len());
    for h in handles {
        vals.push(JsValue::from_handle(make_element_object(h, vm)?));
    }
    Ok(JsValue::from_handle(alloc_html_collection(vm, vals)?))
}

pub(in crate::js::dom_extras) fn alloc_detached_attr(
    vm: &mut Vm,
    ns: Option<&str>,
    prefix: Option<&str>,
    local_name: &str,
    qualified_name: &str,
) -> EcmaResult<JsValue> {
    let proto = crate::js::dom_extras::attributes::attr_proto(vm);
    let attr = crate::js::ecmar_rt::alloc_object_with_proto(vm, proto)?;
    let name_val = js_str(vm, qualified_name)?;
    let local_val = js_str(vm, local_name)?;
    let ns_val = match ns {
        Some(uri) => js_str(vm, uri)?,
        None => js_null(),
    };
    let pfx_val = match prefix {
        Some(p) => js_str(vm, p)?,
        None => js_null(),
    };
    let empty = js_str(vm, "")?;
    let _ = vm.define_property(
        attr,
        "name",
        name_val,
        ecmar::PropertyAttributes::DATA_DEFAULT,
    );
    let _ = vm.define_property(
        attr,
        "nodeName",
        name_val,
        ecmar::PropertyAttributes::DATA_DEFAULT,
    );
    let _ = vm.define_property(
        attr,
        "localName",
        local_val,
        ecmar::PropertyAttributes::DATA_DEFAULT,
    );
    let _ = vm.define_property(
        attr,
        "namespaceURI",
        ns_val,
        ecmar::PropertyAttributes::DATA_DEFAULT,
    );
    let _ = vm.define_property(
        attr,
        "prefix",
        pfx_val,
        ecmar::PropertyAttributes::DATA_DEFAULT,
    );
    let _ = crate::js::ecmar_rt::define_readonly_prop(vm, attr, "nodeType", js_num(2.0));
    let _ = vm.define_property(
        attr,
        "value",
        empty,
        ecmar::PropertyAttributes::DATA_DEFAULT,
    );
    let _ = vm.define_property(
        attr,
        "nodeValue",
        empty,
        ecmar::PropertyAttributes::DATA_DEFAULT,
    );
    let _ = vm.define_property(
        attr,
        "textContent",
        empty,
        ecmar::PropertyAttributes::DATA_DEFAULT,
    );
    set_prop(vm, attr, "ownerElement", js_null())?;
    set_prop(vm, attr, "specified", js_bool(true))?;
    Ok(JsValue::from_handle(attr))
}

fn doc_create_attribute(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let raw = arg_str(vm, args, 0);
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    check_string_limit(&raw, max_bytes, "attribute name")?;
    if !crate::js::dom_extras::is_valid_xml_name(&raw) {
        return Err(throw_dom_exception(
            vm,
            "InvalidCharacterError",
            "The string contains invalid characters.",
        ));
    }
    let is_xml = with_bridge(vm, |state| state.xml_docs.contains(&doc_id))?;
    let name = if is_xml {
        raw
    } else {
        raw.to_ascii_lowercase()
    };
    alloc_detached_attr(vm, None, None, &name, &name)
}

fn doc_create_attribute_ns(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let _ = read_doc_id(vm, this);
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    let ns_arg = arg(args, 0);
    let ns = if ns_arg.is_nullish() {
        None
    } else {
        let s = vm.format_value(ns_arg);
        check_string_limit(&s, max_bytes, "namespaceURI")?;
        (!s.is_empty()).then_some(s)
    };
    let qname = arg_str(vm, args, 1);
    check_string_limit(&qname, max_bytes, "qualifiedName")?;
    if !crate::js::dom_extras::is_valid_xml_name(&qname) {
        return Err(throw_dom_exception(
            vm,
            "InvalidCharacterError",
            "The qualified name provided contains invalid characters.",
        ));
    }
    let (prefix, local) = match qname.split_once(':') {
        Some((p, l)) => {
            if p.is_empty() || l.is_empty() || l.contains(':') {
                return Err(throw_dom_exception(
                    vm,
                    "NamespaceError",
                    "Invalid qualified name.",
                ));
            }
            if ns.is_none() {
                return Err(throw_dom_exception(
                    vm,
                    "NamespaceError",
                    "A prefix cannot be used with a null namespace.",
                ));
            }
            (Some(p), l)
        }
        None => (None, qname.as_str()),
    };
    alloc_detached_attr(vm, ns.as_deref(), prefix, local, &qname)
}

fn doc_replace_children(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let mut new_handles = Vec::with_capacity(args.len());
    for &item in args {
        let Some(child) = read_handle_from_value(vm, item) else {
            return Err(throw_dom_exception(
                vm,
                "HierarchyRequestError",
                "Cannot insert Text node as a child of Document.",
            ));
        };
        let adopted = crate::js::dom_ranges::adopt_node_into_doc(vm, item, child, doc_id)?;
        new_handles.push(adopted);
    }
    let outcome = with_doc_dom(vm, doc_id, |state| {
        let doc_slot = state.dom.document_slot();
        let mut elem_count = 0usize;
        let mut doctype_count = 0usize;
        for child in &new_handles {
            let Some(node) = state.dom.get_checked(child.slot, child.generation) else {
                return Err("child node is stale or removed");
            };
            if is_ancestor_or_too_deep(&state.dom, child.slot, doc_slot) {
                return Err("cannot insert an ancestor of Document");
            }
            match &node.kind {
                NodeKind::Text(_) | NodeKind::CDataSection(_) => {
                    return Err("Cannot insert Text node as a child of Document.");
                }
                NodeKind::Element { tag } if tag == "#doctype" => {
                    doctype_count += 1;
                }
                NodeKind::Element { tag } if tag != "#fragment" => {
                    elem_count += 1;
                }
                NodeKind::Document | NodeKind::ShadowRoot(_) => {
                    return Err("cannot insert Document or ShadowRoot as child");
                }
                _ => {}
            }
        }
        if elem_count > 1 || doctype_count > 1 {
            return Err("Only one element and one doctype allowed on Document.");
        }
        let existing = state.dom.clear_children(doc_slot);
        let _ = existing;
        for child in new_handles {
            state.dom.append_child(doc_slot, child.slot);
        }
        state.dom_mutated = true;
        Ok(())
    })?;
    outcome.map_err(|msg| throw_dom_exception(vm, "HierarchyRequestError", msg))?;
    Ok(js_undef())
}

#[cfg(test)]
mod tests {
    use crate::dom::parse_html_chunked;
    use crate::js::{FetchCacheMap, FrameJsRealm, JsLimits};

    #[test]
    fn doctype_is_excluded_from_element_queries_and_collections() {
        let mut dom = parse_html_chunked("<!doctype html><html><body><div>hi</div></body></html>");
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                r#"
                var dt = document.doctype;
                var qsa = Array.from(document.querySelectorAll("*"));
                var gbt = Array.from(document.getElementsByTagName("*"));
                var all = Array.from(document.all);
                var kids = Array.from(document.children);
                var tagNames = function(list) {
                    return list.map(function(el) { return el.tagName.toLowerCase(); }).join(",");
                };
                var allHaveStrTag = function(list) {
                    return list.every(function(el) { return typeof el.tagName === "string"; });
                };
                var res = [
                    Boolean(dt),
                    dt.nodeType,
                    dt.name,
                    dt.tagName === undefined,
                    dt.localName === null,
                    allHaveStrTag(qsa),
                    tagNames(qsa),
                    allHaveStrTag(gbt),
                    tagNames(gbt),
                    allHaveStrTag(all),
                    tagNames(all),
                    allHaveStrTag(kids),
                    tagNames(kids),
                    document.firstElementChild.tagName,
                    document.childElementCount,
                ].join("|");
                document.querySelector("div").textContent = res;
                "#,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("eval doctype exclusion check");
        let div_slot = dom
            .iter_slots()
            .find(|s| s.element_tag() == Some("div"))
            .expect("div element");
        assert_eq!(
            dom.text_content(div_slot.slot_index),
            "true|10|html|true|true|true|html,head,body,div|true|html,head,body,div|true|html,head,body,div|true|html|HTML|1"
        );
    }
}
