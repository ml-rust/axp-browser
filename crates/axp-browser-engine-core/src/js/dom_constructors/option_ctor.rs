//! Legacy global `Option` constructor (`new Option(text, value, defaultSelected, selected)`).

use std::collections::HashMap;

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::js::ecmar_rt::{
    define_ctor_meta, get_vm_data, pin_internal_gc_root, set_prop, set_vm_data,
};
use crate::js::element::ElementHandle;
use crate::js::iframe::with_doc_dom;
use crate::js::iframe_lifecycle::active_doc_id;

#[derive(Clone, Copy)]
struct OptionProto(Handle);

/// Install global `Option` constructor inheriting from `HTMLOptionElement.prototype`.
pub(super) fn install_option_ctor(
    vm: &mut Vm,
    window: Handle,
    protos: &HashMap<&'static str, Handle>,
) -> EcmaResult<()> {
    let (opt_ctor, mut opt_proto) = vm.create_constructor(Box::new(option_ctor))?;
    if let Some(&html_opt_proto) = protos.get("HTMLOptionElement") {
        opt_proto = html_opt_proto;
        let proto_val = JsValue::from_handle(opt_proto);
        vm.define_property(
            opt_ctor,
            "prototype",
            proto_val,
            ecmar::PropertyAttributes::new(true, false, true),
        )?;
        set_prop(vm, opt_ctor, "prototype", proto_val)?;
        vm.define_property(
            opt_ctor,
            "prototype",
            proto_val,
            ecmar::PropertyAttributes::new(false, false, false),
        )?;
    } else if let Some(&html_el_proto) = protos.get("HTMLElement")
        && let Some(mut obj) = vm.heap.obj_mut(opt_proto)
    {
        obj.set_proto(Some(html_el_proto));
    }
    let opt_ctor_val = JsValue::from_handle(opt_ctor);
    define_ctor_meta(vm, opt_ctor, "Option", 0)?;
    pin_internal_gc_root(vm, opt_proto);
    set_vm_data(vm, OptionProto(opt_proto));
    set_prop(vm, window, "Option", opt_ctor_val)?;
    vm.set_global("Option", opt_ctor_val);
    Ok(())
}

fn option_ctor(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let doc_id = active_doc_id(vm);
    let text = args
        .first()
        .copied()
        .filter(|v| !v.is_undefined())
        .map(|v| vm.format_value(v))
        .unwrap_or_default();
    let value_attr = args
        .get(1)
        .copied()
        .filter(|v| !v.is_undefined())
        .map(|v| vm.format_value(v));
    let default_selected = args.get(2).copied().is_some_and(|v| vm.is_truthy(v));
    let selected = args.get(3).copied().is_some_and(|v| vm.is_truthy(v));
    let mut attrs = Vec::new();
    if let Some(v) = value_attr {
        attrs.push(("value".to_owned(), v));
    }
    if default_selected || selected {
        attrs.push(("selected".to_owned(), String::new()));
    }
    let handle = with_doc_dom(vm, doc_id, |state| {
        let slot = state.dom.alloc_slot(
            crate::dom::NodeKind::Element {
                tag: "option".to_owned(),
            },
            attrs,
        );
        if !text.is_empty() {
            let text_slot = state
                .dom
                .alloc_slot(crate::dom::NodeKind::Text(text), Vec::new());
            state.dom.append_child(slot, text_slot);
        }
        let generation = state.dom.get(slot).map_or(0, |n| n.generation);
        ElementHandle {
            slot,
            generation,
            doc_id,
        }
    })?;
    let obj = crate::js::element::make_element_object(handle, vm)?;
    if let Some(proto_h) = get_vm_data::<OptionProto>(vm).map(|p| p.0)
        && let Some(mut js_obj) = vm.heap.obj_mut(obj)
    {
        js_obj.set_proto(Some(proto_h));
    }
    Ok(JsValue::from_handle(obj))
}
