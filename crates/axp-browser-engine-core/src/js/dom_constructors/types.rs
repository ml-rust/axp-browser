//! DOM constructor stubs and prototype setup.

use std::collections::HashMap;

use ecmar::{EcmaResult, Handle, HeapKind, HostMethodFn, JsValue, Vm};

use crate::js::dom_bridge::{check_string_limit, with_bridge};
use crate::js::dom_constructors::ctor_table::DOM_CTORS;
use crate::js::dom_constructors::registry::{html_element_ctor, pop_upgrade_el};
use crate::js::ecmar_rt::{
    arg_bool, arg_str, define_accessor, define_ctor_meta, define_readonly_prop, get_vm_data,
    js_bool, js_num, js_str, js_undef, pin_internal_gc_root, set_prop, type_error,
};
use crate::js::element::{ElementHandle, require_live_handle};
use crate::js::iframe::with_doc_dom;
use crate::js::iframe_lifecycle::active_doc_id;

pub(super) fn is_callable(val: JsValue) -> bool {
    val.as_handle().is_some_and(|h| {
        matches!(
            h.kind(),
            HeapKind::Function | HeapKind::NativeFn | HeapKind::Proxy
        )
    })
}

pub(crate) fn illegal_dom_ctor(
    _vm: &mut Vm,
    _this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    Err(type_error("Illegal constructor"))
}

fn html_builtin_ctor(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    if let Some(el_obj) = pop_upgrade_el(vm) {
        return Ok(JsValue::from_handle(el_obj));
    }
    Err(type_error("Illegal constructor"))
}

pub(crate) fn event_target_ctor(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    if this
        .as_handle()
        .is_some_and(|h| h.kind() == HeapKind::Object)
    {
        return Ok(this);
    }
    let proto = crate::js::element::dom_prototypes(vm).map(|p| p.event_target_proto);
    let obj = vm.heap.alloc_object(proto)?;
    Ok(JsValue::from_handle(obj))
}

fn proto_get_value(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let value = with_doc_dom(vm, handle.doc_id, |state| {
        let node = state.dom.get_checked(handle.slot, handle.generation)?;
        if !node
            .tag()
            .is_some_and(|t| t.eq_ignore_ascii_case("input") || t.eq_ignore_ascii_case("textarea"))
        {
            return None;
        }
        Some(
            node.value
                .as_deref()
                .or_else(|| node.attr("value"))
                .unwrap_or_default()
                .to_owned(),
        )
    })?
    .ok_or_else(|| type_error("Illegal invocation"))?;
    js_str(vm, &value)
}

fn proto_set_value(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let value = arg_str(vm, args, 0);
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    check_string_limit(&value, max_bytes, "value")?;
    let ok = with_doc_dom(vm, handle.doc_id, |state| {
        let valid = state
            .dom
            .get_checked(handle.slot, handle.generation)
            .and_then(|n| n.tag())
            .is_some_and(|t| t.eq_ignore_ascii_case("input") || t.eq_ignore_ascii_case("textarea"));
        if valid && state.dom.set_value(handle.slot, value) {
            state.dom_mutated = true;
        }
        valid
    })?;
    if !ok {
        return Err(type_error("Illegal invocation"));
    }
    Ok(js_undef())
}

fn proto_get_checked(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let checked = with_doc_dom(vm, handle.doc_id, |state| {
        let node = state.dom.get_checked(handle.slot, handle.generation)?;
        if !node.tag().is_some_and(|t| t.eq_ignore_ascii_case("input")) {
            return None;
        }
        Some(node.attr("checked").is_some())
    })?
    .ok_or_else(|| type_error("Illegal invocation"))?;
    Ok(js_bool(checked))
}

fn proto_set_checked(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let checked = arg_bool(vm, args, 0);
    let ok = with_doc_dom(vm, handle.doc_id, |state| {
        let Some(n) = state.dom.get_mut(handle.slot) else {
            return false;
        };
        if n.generation != handle.generation
            || !n.tag().is_some_and(|t| t.eq_ignore_ascii_case("input"))
        {
            return false;
        }
        if checked {
            n.set_attr("checked", String::new());
        } else {
            n.remove_attr("checked");
        }
        state.dom_mutated = true;
        true
    })?;
    if !ok {
        return Err(type_error("Illegal invocation"));
    }
    Ok(js_undef())
}

/// Install DOM interface constructor stubs and prototype hierarchy on `window` and globals.
pub(crate) fn install_dom_constructors(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    let dom_protos = crate::js::element::dom_prototypes(vm);
    let mut protos: HashMap<&'static str, Handle> = HashMap::with_capacity(DOM_CTORS.len());
    for &(name, parent_name) in DOM_CTORS {
        let shared = dom_protos.and_then(|dp| match name {
            "EventTarget" => Some((dp.event_target_ctor, dp.event_target_proto)),
            "Node" => Some((dp.node_ctor, dp.node_proto)),
            "Element" => Some((dp.element_ctor, dp.element_proto)),
            "HTMLElement" => Some((dp.html_element_ctor, dp.html_element_proto)),
            _ => None,
        });
        let (ctor, proto) = if let Some(pair) = shared {
            pair
        } else {
            let ctor_fn: HostMethodFn = match name {
                "HTMLElement" => Box::new(html_element_ctor),
                "EventTarget" => Box::new(event_target_ctor),
                "Document" => Box::new(super::interfaces::document_ctor),
                "DocumentFragment" => Box::new(super::interfaces::document_fragment_ctor),
                "Text" => Box::new(super::interfaces::text_ctor),
                "Comment" => Box::new(super::interfaces::comment_ctor),
                "Range" => Box::new(super::interfaces::range_ctor),
                "StaticRange" => Box::new(crate::js::focus_forms::static_range_ctor),
                _ if name.starts_with("HTML") => Box::new(html_builtin_ctor),
                _ => Box::new(illegal_dom_ctor),
            };
            vm.create_constructor(ctor_fn)?
        };
        let ctor_val = JsValue::from_handle(ctor);
        define_ctor_meta(vm, ctor, name, 0)?;
        let _ = vm.define_property(
            proto,
            "constructor",
            ctor_val,
            ecmar::PropertyAttributes::new(true, false, true),
        );
        if shared.is_none()
            && let Some(parent_proto) = parent_name.and_then(|p| protos.get(p).copied())
            && let Some(mut obj) = vm.heap.obj_mut(proto)
        {
            obj.set_proto(Some(parent_proto));
        }
        install_ctor_extras(vm, name, ctor, proto)?;
        crate::js::ecmar_rt::define_to_string_tag(vm, proto, name)?;
        protos.insert(name, proto);
        set_prop(vm, window, name, ctor_val)?;
        vm.set_global(name, ctor_val);
    }
    let (img_ctor, img_proto) = vm.create_constructor(Box::new(image_ctor))?;
    if let Some(&html_img_proto) = protos.get("HTMLImageElement")
        && let Some(mut obj) = vm.heap.obj_mut(img_proto)
    {
        obj.set_proto(Some(html_img_proto));
    } else if let Some(&html_el_proto) = protos.get("HTMLElement")
        && let Some(mut obj) = vm.heap.obj_mut(img_proto)
    {
        obj.set_proto(Some(html_el_proto));
    }
    let img_ctor_val = JsValue::from_handle(img_ctor);
    define_ctor_meta(vm, img_ctor, "Image", 0)?;
    pin_internal_gc_root(vm, img_proto);
    crate::js::ecmar_rt::set_vm_data(vm, ImageProto(img_proto));
    super::html_protos::store_html_element_protos(vm, &protos);
    super::interfaces::store_interface_protos(
        vm,
        super::interfaces::DomInterfaceProtos {
            dialog_proto: protos.get("HTMLDialogElement").copied(),
            text_proto: protos.get("Text").copied(),
            cdata_section_proto: protos.get("CDATASection").copied(),
            processing_instruction_proto: protos.get("ProcessingInstruction").copied(),
            comment_proto: protos.get("Comment").copied(),
            document_proto: protos.get("Document").copied(),
            html_document_proto: protos.get("HTMLDocument").copied(),
            doc_fragment_proto: protos.get("DocumentFragment").copied(),
            doc_type_proto: protos.get("DocumentType").copied(),
            node_list_proto: protos.get("NodeList").copied(),
            radio_node_list_proto: protos.get("RadioNodeList").copied(),
            html_collection_proto: protos.get("HTMLCollection").copied(),
            css_style_declaration_proto: protos.get("CSSStyleDeclaration").copied(),
            named_node_map_proto: protos.get("NamedNodeMap").copied(),
            dom_string_map_proto: protos.get("DOMStringMap").copied(),
        },
    );
    let _ = crate::js::class_list::ensure_dom_token_list_proto(vm);
    set_prop(vm, window, "Image", img_ctor_val)?;
    vm.set_global("Image", img_ctor_val);
    super::option_ctor::install_option_ctor(vm, window, &protos)?;
    Ok(())
}

#[derive(Clone, Copy)]
struct ImageProto(Handle);

fn image_dim_arg(vm: &Vm, args: &[JsValue], idx: usize) -> Option<u32> {
    let val = *args.get(idx)?;
    if val.is_undefined() {
        return None;
    }
    let n = vm.to_number(val);
    if !n.is_finite() {
        return Some(0);
    }
    let clamped = n.trunc().clamp(0.0, f64::from(u32::MAX));
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    Some(clamped as u32)
}

fn image_ctor(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let doc_id = active_doc_id(vm);
    let width = image_dim_arg(vm, args, 0);
    let height = image_dim_arg(vm, args, 1);
    let mut attrs = Vec::new();
    if let Some(w) = width {
        attrs.push(("width".to_owned(), w.to_string()));
    }
    if let Some(h) = height {
        attrs.push(("height".to_owned(), h.to_string()));
    }
    let handle = with_doc_dom(vm, doc_id, |state| {
        let slot = state.dom.alloc_slot(
            crate::dom::NodeKind::Element {
                tag: "img".to_owned(),
            },
            attrs,
        );
        let generation = state.dom.get(slot).map_or(0, |n| n.generation);
        ElementHandle {
            slot,
            generation,
            doc_id,
        }
    })?;
    let obj = crate::js::element::make_element_object(handle, vm)?;
    if let Some(proto_h) = get_vm_data::<ImageProto>(vm).map(|p| p.0)
        && let Some(mut js_obj) = vm.heap.obj_mut(obj)
    {
        js_obj.set_proto(Some(proto_h));
    }
    Ok(JsValue::from_handle(obj))
}

/// All 12 standard DOM `Node` type constants.
pub(crate) const NODE_TYPE_CONSTANTS: &[(&str, f64)] = &[
    ("ELEMENT_NODE", 1.0),
    ("ATTRIBUTE_NODE", 2.0),
    ("TEXT_NODE", 3.0),
    ("CDATA_SECTION_NODE", 4.0),
    ("ENTITY_REFERENCE_NODE", 5.0),
    ("ENTITY_NODE", 6.0),
    ("PROCESSING_INSTRUCTION_NODE", 7.0),
    ("COMMENT_NODE", 8.0),
    ("DOCUMENT_NODE", 9.0),
    ("DOCUMENT_TYPE_NODE", 10.0),
    ("DOCUMENT_FRAGMENT_NODE", 11.0),
    ("NOTATION_NODE", 12.0),
];

/// All 6 standard DOM `Node.compareDocumentPosition` bitmask constants.
pub(crate) const DOCUMENT_POSITION_CONSTANTS: &[(&str, f64)] = &[
    ("DOCUMENT_POSITION_DISCONNECTED", 1.0),
    ("DOCUMENT_POSITION_PRECEDING", 2.0),
    ("DOCUMENT_POSITION_FOLLOWING", 4.0),
    ("DOCUMENT_POSITION_CONTAINS", 8.0),
    ("DOCUMENT_POSITION_CONTAINED_BY", 16.0),
    ("DOCUMENT_POSITION_IMPLEMENTATION_SPECIFIC", 32.0),
];

fn install_ctor_extras(vm: &mut Vm, name: &str, ctor: Handle, proto: Handle) -> EcmaResult<()> {
    match name {
        "Node" => {
            for &(k, v) in NODE_TYPE_CONSTANTS {
                define_readonly_prop(vm, ctor, k, js_num(v))?;
                define_readonly_prop(vm, proto, k, js_num(v))?;
            }
            for &(k, v) in DOCUMENT_POSITION_CONSTANTS {
                define_readonly_prop(vm, ctor, k, js_num(v))?;
                define_readonly_prop(vm, proto, k, js_num(v))?;
            }
        }
        "AbstractRange" => {
            crate::js::focus_forms::install_abstract_range_proto(vm, proto)?;
        }
        "StaticRange" => {
            crate::js::focus_forms::store_static_range_proto(vm, proto);
        }
        "HTMLInputElement" => {
            define_accessor(
                vm,
                proto,
                "value",
                Some(Box::new(proto_get_value)),
                Some(Box::new(proto_set_value)),
            )?;
            define_accessor(
                vm,
                proto,
                "checked",
                Some(Box::new(proto_get_checked)),
                Some(Box::new(proto_set_checked)),
            )?;
        }
        "HTMLTextAreaElement" => {
            define_accessor(
                vm,
                proto,
                "value",
                Some(Box::new(proto_get_value)),
                Some(Box::new(proto_set_value)),
            )?;
        }
        "HTMLDialogElement" => {
            super::interfaces::install_dialog_proto(vm, proto)?;
        }
        "CharacterData" => {
            super::interfaces::install_character_data_proto(vm, proto)?;
        }
        "ProcessingInstruction" => {
            super::interfaces::install_processing_instruction_proto(vm, proto)?;
        }
        "Range" => {
            crate::js::dom_ranges::install_range_proto(vm, proto)?;
            crate::js::focus_forms::install_range_constants(vm, ctor)?;
        }
        _ => {}
    }
    Ok(())
}
