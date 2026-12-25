//! `AbstractRange` prototype getters and `StaticRange` constructor.

use std::any::Any;

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::js::dom_ranges::{RangeInner, node_handle_to_js, read_range};
use crate::js::ecmar_rt::{
    StatelessMethodFn, arg, define_stateless_accessor, get_prop, get_this_data, get_vm_data,
    install_host_data_object, js_bool, js_null, js_num, pin_internal_gc_root, set_vm_data,
    throw_dom_exception, type_error,
};
use crate::js::iframe::with_doc_dom;

use super::range_spec::{is_doctype_slot, require_node_handle, to_unsigned_long_arg};

/// Host data stored on `StaticRange` instances.
#[derive(Clone, Debug)]
struct StaticRangeState(RangeInner);

impl HostData for StaticRangeState {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

#[derive(Clone, Copy)]
struct StaticRangeProto(Handle);

/// Read boundary state from either a live `Range` or an immutable `StaticRange`.
pub(crate) fn read_abstract_range(vm: &Vm, this: JsValue) -> EcmaResult<RangeInner> {
    if let Ok(r) = read_range(vm, this) {
        return Ok(r);
    }
    if let Some(sr) = get_this_data::<StaticRangeState>(vm, this) {
        return Ok(sr.0.clone());
    }
    Err(type_error("Illegal invocation on AbstractRange"))
}

fn abstract_range_get_collapsed(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let r = read_abstract_range(vm, this)?;
    let collapsed = match (&r.start_container, &r.end_container) {
        (None, None) => true,
        (Some(s), Some(e)) => s == e && r.start_offset == r.end_offset,
        _ => false,
    };
    Ok(js_bool(collapsed))
}

fn abstract_range_get_start_container(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    read_abstract_range(vm, this)?
        .start_container
        .map_or_else(|| Ok(js_null()), |h| node_handle_to_js(vm, h))
}

fn abstract_range_get_start_offset(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    Ok(js_num(read_abstract_range(vm, this)?.start_offset as f64))
}

fn abstract_range_get_end_container(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    read_abstract_range(vm, this)?
        .end_container
        .map_or_else(|| Ok(js_null()), |h| node_handle_to_js(vm, h))
}

fn abstract_range_get_end_offset(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    Ok(js_num(read_abstract_range(vm, this)?.end_offset as f64))
}

/// Install `AbstractRange.prototype` getters (`startContainer`, `startOffset`, `endContainer`, `endOffset`, `collapsed`).
pub(crate) fn install_abstract_range_proto(vm: &mut Vm, proto: Handle) -> EcmaResult<()> {
    let getters: &[(&str, StatelessMethodFn)] = &[
        ("collapsed", abstract_range_get_collapsed),
        ("startContainer", abstract_range_get_start_container),
        ("startOffset", abstract_range_get_start_offset),
        ("endContainer", abstract_range_get_end_container),
        ("endOffset", abstract_range_get_end_offset),
    ];
    for &(name, getter) in getters {
        define_stateless_accessor(vm, proto, name, Some(getter), None)?;
    }
    Ok(())
}

/// Record `StaticRange.prototype` for `new StaticRange(init)`.
pub(crate) fn store_static_range_proto(vm: &mut Vm, proto: Handle) {
    pin_internal_gc_root(vm, proto);
    set_vm_data(vm, StaticRangeProto(proto));
}

/// Native `new StaticRange({ startContainer, startOffset, endContainer, endOffset })`.
pub(crate) fn static_range_ctor(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let init = arg(args, 0)
        .as_handle()
        .ok_or_else(|| type_error("StaticRange constructor requires an init dictionary"))?;
    let sc_val = get_prop(vm, init, "startContainer")?;
    let so_val = get_prop(vm, init, "startOffset")?;
    let ec_val = get_prop(vm, init, "endContainer")?;
    let eo_val = get_prop(vm, init, "endOffset")?;
    for v in [sc_val, ec_val] {
        if let Some(h) = v.as_handle()
            && let Ok(nt) = get_prop(vm, h, "nodeType")
            && matches!(vm.to_number(nt), 2.0 | 10.0)
        {
            return Err(throw_dom_exception(
                vm,
                "InvalidNodeTypeError",
                "StaticRange: DocumentType or Attr node is not allowed",
            ));
        }
    }
    let sc = require_node_handle(vm, sc_val, "StaticRange")?;
    let ec = require_node_handle(vm, ec_val, "StaticRange")?;
    let so = to_unsigned_long_arg(vm, &[so_val], 0);
    let eo = to_unsigned_long_arg(vm, &[eo_val], 0);
    let sc_invalid = with_doc_dom(vm, sc.doc_id, |state| is_doctype_slot(&state.dom, sc.slot))?;
    let ec_invalid = with_doc_dom(vm, ec.doc_id, |state| is_doctype_slot(&state.dom, ec.slot))?;
    if sc_invalid || ec_invalid {
        return Err(throw_dom_exception(
            vm,
            "InvalidNodeTypeError",
            "StaticRange: DocumentType or Attr node is not allowed",
        ));
    }
    let proto = get_vm_data::<StaticRangeProto>(vm).map(|p| p.0);
    let inner = RangeInner {
        doc_id: sc.doc_id,
        start_container: Some(sc),
        start_offset: so,
        end_container: Some(ec),
        end_offset: eo,
    };
    let obj = install_host_data_object(vm, proto, StaticRangeState(inner))?;
    Ok(JsValue::from_handle(obj))
}
