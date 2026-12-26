//! Shared `Proxy` handler backing `DOMTokenList` (`element.classList`) instances.

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::js::ecmar_rt::{
    alloc_array, alloc_object, arg, arg_str, define_stateless_method, get_vm_data,
    install_host_data_object, js_bool, js_num, js_str, js_undef, pin_internal_gc_root, set_prop,
    set_vm_data,
};
use crate::js::element::ElementHandle;

use super::class_list::{TokenListHandle, class_list_snapshot};

#[derive(Clone, Copy)]
struct DomTokenListHandler(Handle);

fn token_list_parse_index(prop: &str) -> Option<usize> {
    if prop.is_empty() || !prop.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if prop.len() > 1 && prop.starts_with('0') {
        return None;
    }
    prop.parse::<usize>().ok()
}

fn token_list_symbol_key(vm: &Vm, val: JsValue) -> Option<String> {
    let h = val.as_handle()?;
    if h.kind() != ecmar::HeapKind::Symbol {
        return None;
    }
    let sym = vm.heap.symbol(h)?;
    Some(format!("\u{0001}__sym_{}", sym.id))
}

fn token_list_has_prop_in_chain(vm: &Vm, mut cur: Handle, key: &str) -> bool {
    for _ in 0..64 {
        if vm
            .heap
            .get_property_descriptor(cur, key, &vm.shapes)
            .is_some()
        {
            return true;
        }
        match vm.heap.obj(cur).and_then(|o| o.proto()) {
            Some(p) => cur = p,
            None => return false,
        }
    }
    false
}

fn token_list_proxy_get(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = arg(args, 0);
    let key_val = arg(args, 1);
    let receiver = args.get(2).copied().unwrap_or(target);
    let Some(target_h) = target.as_handle() else {
        return Ok(js_undef());
    };
    if key_val
        .as_handle()
        .is_some_and(|h| h.kind() == ecmar::HeapKind::Symbol)
    {
        let Some(sym_key) = token_list_symbol_key(vm, key_val) else {
            return Ok(js_undef());
        };
        return crate::js::ecmar_rt::get_property_with_receiver(vm, target_h, &sym_key, receiver);
    }
    let prop = arg_str(vm, args, 1);
    if prop == "length" {
        return Ok(js_num(class_list_snapshot(vm, target)?.len() as f64));
    }
    if let Some(idx) = token_list_parse_index(&prop) {
        let tokens = class_list_snapshot(vm, target)?;
        return match tokens.get(idx) {
            Some(tok) => js_str(vm, tok),
            None => Ok(js_undef()),
        };
    }
    crate::js::ecmar_rt::get_property_with_receiver(vm, target_h, &prop, receiver)
}

fn token_list_proxy_has(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = arg(args, 0);
    let key_val = arg(args, 1);
    let Some(target_h) = target.as_handle() else {
        return Ok(js_bool(false));
    };
    if key_val
        .as_handle()
        .is_some_and(|h| h.kind() == ecmar::HeapKind::Symbol)
    {
        let Some(sym_key) = token_list_symbol_key(vm, key_val) else {
            return Ok(js_bool(false));
        };
        return Ok(js_bool(token_list_has_prop_in_chain(
            vm, target_h, &sym_key,
        )));
    }
    let prop = arg_str(vm, args, 1);
    if prop == "length" {
        return Ok(js_bool(true));
    }
    if let Some(idx) = token_list_parse_index(&prop) {
        return Ok(js_bool(idx < class_list_snapshot(vm, target)?.len()));
    }
    Ok(js_bool(token_list_has_prop_in_chain(vm, target_h, &prop)))
}

fn token_list_proxy_own_keys(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = arg(args, 0);
    let len = class_list_snapshot(vm, target)?.len();
    let mut keys = Vec::with_capacity(len);
    for i in 0..len {
        keys.push(js_str(vm, &i.to_string())?);
    }
    Ok(JsValue::from_handle(alloc_array(vm, keys)?))
}

fn token_list_proxy_get_own_prop_desc(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let target = arg(args, 0);
    let prop = arg_str(vm, args, 1);
    let Some(idx) = token_list_parse_index(&prop) else {
        return Ok(js_undef());
    };
    let tokens = class_list_snapshot(vm, target)?;
    let Some(tok) = tokens.get(idx) else {
        return Ok(js_undef());
    };
    let desc = alloc_object(vm)?;
    let val = js_str(vm, tok)?;
    set_prop(vm, desc, "value", val)?;
    set_prop(vm, desc, "writable", js_bool(false))?;
    set_prop(vm, desc, "enumerable", js_bool(true))?;
    set_prop(vm, desc, "configurable", js_bool(true))?;
    Ok(JsValue::from_handle(desc))
}

fn ensure_dom_token_list_handler(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = get_vm_data::<DomTokenListHandler>(vm).copied() {
        return Ok(root.0);
    }
    let handler = alloc_object(vm)?;
    define_stateless_method(vm, handler, "get", token_list_proxy_get)?;
    define_stateless_method(vm, handler, "has", token_list_proxy_has)?;
    define_stateless_method(vm, handler, "ownKeys", token_list_proxy_own_keys)?;
    define_stateless_method(
        vm,
        handler,
        "getOwnPropertyDescriptor",
        token_list_proxy_get_own_prop_desc,
    )?;
    pin_internal_gc_root(vm, handler);
    set_vm_data(vm, DomTokenListHandler(handler));
    Ok(handler)
}

/// `DOMTokenList.prototype.supports(token)` per DOM §7.1.
pub(super) fn token_list_supports(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let tl = crate::js::class_list::require_token_list_handle_pub(vm, this)?;
    let token = arg_str(vm, args, 0);
    let supported: Option<&[&str]> = match tl.attr {
        "rel" => Some(&[
            "alternate",
            "canonical",
            "dns-prefetch",
            "icon",
            "manifest",
            "modulepreload",
            "next",
            "pingback",
            "preconnect",
            "prefetch",
            "preload",
            "prev",
            "stylesheet",
        ]),
        "sandbox" => Some(&[
            "allow-downloads",
            "allow-forms",
            "allow-modals",
            "allow-orientation-lock",
            "allow-pointer-lock",
            "allow-popups",
            "allow-popups-to-escape-sandbox",
            "allow-presentation",
            "allow-same-origin",
            "allow-scripts",
            "allow-top-navigation",
            "allow-top-navigation-by-user-activation",
            "allow-top-navigation-to-custom-protocols",
        ]),
        _ => None,
    };
    let Some(list) = supported else {
        return Err(ecmar::EcmaError::TypeError(format!(
            "DOMTokenList has no supported tokens for attribute '{}'",
            tl.attr
        )));
    };
    Ok(js_bool(list.iter().any(|s| s.eq_ignore_ascii_case(&token))))
}

/// Allocate a `DOMTokenList` proxy backed by `(element, attr)` inheriting from `proto`.
pub(super) fn alloc_dom_token_list_proxy(
    vm: &mut Vm,
    proto: Handle,
    element: ElementHandle,
    attr: &'static str,
) -> EcmaResult<Handle> {
    let target = install_host_data_object(vm, Some(proto), TokenListHandle { element, attr })?;
    let handler = ensure_dom_token_list_handler(vm)?;
    vm.heap
        .alloc(ecmar::heap::HeapObject::Proxy(ecmar::heap::JsProxy {
            target: JsValue::from_handle(target),
            handler: JsValue::from_handle(handler),
            revoked: false,
            callable: false,
            private_bag: None,
        }))
}
