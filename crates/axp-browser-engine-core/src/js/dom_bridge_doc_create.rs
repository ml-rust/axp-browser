//! `getRootNode`, `createElement`, and data-node creation helpers for [`super::dom_bridge_doc`].

use ecmar::{EcmaResult, JsValue, Vm};

use crate::dom::{NO_NODE, NodeKind};
use crate::js::ecmar_rt::{arg, get_prop, get_vm_data, js_null, throw_dom_exception, type_error};
use crate::js::element::{ElementHandle, make_element_object, read_handle_from_value};
use crate::js::iframe::{DocumentHandle, child_window_store_mut, read_doc_id, with_doc_dom};

use super::dom_bridge::{
    alloc_dom_node, check_string_limit, ensure_dom_node_budget, read_str_arg, with_bridge,
};
use super::dom_bridge_doc::{MainDocumentHandle, build_document_object_for};

const MAX_ANCESTOR_STEPS: usize = 65_536;

/// Implementation of `Node.prototype.getRootNode(options)`.
pub(crate) fn node_get_root_node(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    if read_handle_from_value(vm, this).is_none() {
        let is_doc = this
            .as_handle()
            .and_then(|h| vm.host_data::<DocumentHandle>(h))
            .is_some();
        return if is_doc {
            Ok(this)
        } else {
            Err(type_error("invalid Node receiver for getRootNode"))
        };
    }
    let Some(handle) = read_handle_from_value(vm, this) else {
        return Err(type_error("invalid Node receiver for getRootNode"));
    };
    let composed = arg(args, 0)
        .as_handle()
        .and_then(|h| get_prop(vm, h, "composed").ok())
        .is_some_and(|v| vm.is_truthy(v));
    let root_info = with_doc_dom(vm, handle.doc_id, |state| {
        state.dom.get_checked(handle.slot, handle.generation)?;
        let mut cur = handle.slot;
        for _ in 0..MAX_ANCESTOR_STEPS {
            let node = state.dom.get(cur)?;
            if node.parent != NO_NODE {
                cur = node.parent;
                continue;
            }
            if composed
                && matches!(node.kind, NodeKind::ShadowRoot(_))
                && let Some(host) = node.shadow_host
            {
                cur = host;
                continue;
            }
            break;
        }
        let node = state.dom.get(cur)?;
        let is_doc = cur == state.dom.document_slot() || matches!(node.kind, NodeKind::Document);
        let is_shadow = matches!(node.kind, NodeKind::ShadowRoot(_));
        Some((
            ElementHandle {
                slot: cur,
                generation: node.generation,
                doc_id: handle.doc_id,
            },
            is_doc,
            is_shadow,
        ))
    })?;
    let Some((root_handle, is_doc, is_shadow)) = root_info else {
        return Ok(js_null());
    };
    if is_doc {
        return resolve_document_object(vm, root_handle.doc_id);
    }
    if is_shadow {
        return Ok(JsValue::from_handle(
            crate::js::shadow::make_shadow_root_object(root_handle, vm)?,
        ));
    }
    Ok(JsValue::from_handle(make_element_object(root_handle, vm)?))
}

fn resolve_document_object(vm: &mut Vm, doc_id: Option<u32>) -> EcmaResult<JsValue> {
    if let Some(id) = doc_id {
        if let Some(existing) =
            child_window_store_mut(vm).and_then(|s| s.documents.get(&id).map(|(_, h)| *h))
        {
            return Ok(JsValue::from_handle(existing));
        }
        return Ok(JsValue::from_handle(build_document_object_for(
            vm,
            Some(id),
        )?));
    }
    if let Some(main) = get_vm_data::<MainDocumentHandle>(vm) {
        return Ok(JsValue::from_handle(main.0));
    }
    Ok(vm.get_global("document").unwrap_or_else(js_null))
}

fn alloc_element_handle(
    state: &mut super::dom_bridge::DomBridgeState,
    doc_id: Option<u32>,
    tag: &str,
    is_attr: Option<&str>,
    enforce_limit: bool,
) -> EcmaResult<Option<ElementHandle>> {
    check_string_limit(tag, state.limits.max_string_bytes, "tag name")?;
    let max_elems = state.limits.max_created_elements;
    let Some((dom, mutated, _, _)) = state.target_dom_mut_parts(doc_id) else {
        return Err(ecmar::EcmaError::TypeError(
            "detached iframe document".into(),
        ));
    };
    if enforce_limit && dom.len() >= max_elems {
        return Ok(None);
    }
    let slot = dom.alloc_slot(
        NodeKind::Element {
            tag: tag.to_owned(),
        },
        Vec::new(),
    );
    let generation = if let Some(is_val) = is_attr {
        if let Some(node) = dom.get_mut(slot) {
            node.set_attr("is", is_val.to_owned());
            node.generation
        } else {
            0
        }
    } else {
        dom.get(slot).map_or(0, |node| node.generation)
    };
    *mutated = true;
    Ok(Some(ElementHandle {
        slot,
        generation,
        doc_id,
    }))
}

pub(super) fn document_create_element(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let raw_tag = crate::js::web_apis::arg_str_cow(vm, args, 0);
    if !crate::js::dom_extras::is_valid_element_local_name(&raw_tag) {
        return Err(throw_dom_exception(
            vm,
            "InvalidCharacterError",
            "invalid tag name",
        ));
    }
    let tag: String = if raw_tag.bytes().any(|b| b.is_ascii_uppercase()) {
        raw_tag.to_ascii_lowercase()
    } else {
        raw_tag.into_owned()
    };
    let is_attr = if args.len() > 1 {
        args.get(1)
            .and_then(|v| v.as_handle())
            .and_then(|o| vm.get_property(JsValue::from_handle(o), "is").ok())
            .filter(|v| !v.is_undefined() && !v.is_null())
            .map(|v| vm.format_value(v))
    } else {
        None
    };
    let is_custom = tag.contains('-') || is_attr.is_some();
    let is_script = tag == "script";
    let fast_handle = if !crate::js::ecmar_rt::should_trigger_detached_reclaim(vm) {
        with_bridge(vm, |state| {
            alloc_element_handle(state, doc_id, &tag, is_attr.as_deref(), true)
        })??
    } else {
        None
    };
    let handle = match fast_handle {
        Some(h) => h,
        None => {
            if !ensure_dom_node_budget(vm, doc_id, 1)? {
                return Err(crate::js::ecmar_rt::range_error(
                    "createElement limit exceeded",
                ));
            }
            with_bridge(vm, |state| {
                alloc_element_handle(state, doc_id, &tag, is_attr.as_deref(), false)
            })??
            .ok_or_else(|| crate::js::ecmar_rt::range_error("createElement limit exceeded"))?
        }
    };
    let el_obj = if is_script || is_custom {
        let obj = crate::js::element::wrap_new_html_element(handle.clone(), &tag, vm)?;
        if is_script {
            crate::js::focus_forms::mark_script_force_async(vm, &handle);
        }
        if is_custom {
            crate::js::dom_constructors::try_upgrade_custom_element(vm, handle)?;
        }
        obj
    } else {
        crate::js::element::wrap_new_html_element(handle, &tag, vm)?
    };
    Ok(JsValue::from_handle(el_obj))
}

pub(super) fn create_data_node(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
    comment: bool,
) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let text = read_str_arg(vm, args, 0);
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    let label = if comment { "comment node" } else { "text node" };
    check_string_limit(&text, max_bytes, label)?;
    let (kind, msg) = if comment {
        (NodeKind::Comment(text), "createComment limit exceeded")
    } else {
        (NodeKind::Text(text), "createTextNode limit exceeded")
    };
    alloc_dom_node(vm, doc_id, kind, msg)
}
