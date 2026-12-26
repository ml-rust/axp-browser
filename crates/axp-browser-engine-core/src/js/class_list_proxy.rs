//! Shared `Proxy` handler backing `DOMTokenList` (`element.classList`) instances.

use std::collections::HashSet;

use ecmar::{EcmaResult, Handle, JsValue, PropertyKind, Vm};

use crate::js::dom_bridge::with_bridge;
use crate::js::ecmar_rt::{
    alloc_array, alloc_object, arg, arg_bool, define_stateless_method, dom_exception,
    find_property_in_chain, get_vm_data, install_host_data_object, js_bool, js_num, js_str,
    js_undef, pin_internal_gc_root, range_error, set_prop, set_vm_data, throw_dom_exception,
};
use crate::js::element::ElementHandle;
use crate::js::iframe::with_doc_dom;
use crate::js::observer::record_attribute_mutation;
use crate::js::web_apis::arg_str_cow;

use super::class_list::{
    TokenListHandle, check_and_set_token_attr_pub, push_joined_token, read_token_list_attr,
    require_token_list_handle_pub, validate_class_token_err,
};

fn count_unique_tokens(raw: &str) -> usize {
    let mut small = [""; 32];
    let mut count = 0usize;
    let mut overflow: Option<HashSet<&str>> = None;
    for tok in raw.split_ascii_whitespace() {
        if let Some(set) = overflow.as_mut() {
            set.insert(tok);
        } else if !small[..count].contains(&tok) {
            if count < small.len() {
                small[count] = tok;
                count += 1;
            } else {
                let mut set: HashSet<&str> = small.iter().copied().collect();
                set.insert(tok);
                overflow = Some(set);
            }
        }
    }
    overflow.map_or(count, |s| s.len())
}

fn nth_unique_token(raw: &str, idx: usize) -> Option<String> {
    let mut small = [""; 32];
    let mut count = 0usize;
    let mut overflow: Option<HashSet<&str>> = None;
    for tok in raw.split_ascii_whitespace() {
        let is_new = if let Some(set) = overflow.as_mut() {
            set.insert(tok)
        } else if !small[..count].contains(&tok) {
            if count < small.len() {
                small[count] = tok;
            } else {
                let mut set: HashSet<&str> = small.iter().copied().collect();
                set.insert(tok);
                overflow = Some(set);
            }
            true
        } else {
            false
        };
        if is_new {
            if count == idx {
                return Some(tok.to_owned());
            }
            count += 1;
        }
    }
    None
}

pub(super) fn class_list_count(vm: &Vm, this: JsValue) -> EcmaResult<usize> {
    read_token_list_attr(vm, this, count_unique_tokens)
}

pub(super) fn class_list_nth(vm: &Vm, this: JsValue, idx: usize) -> EcmaResult<Option<String>> {
    read_token_list_attr(vm, this, |raw| nth_unique_token(raw, idx))
}

pub(super) fn class_list_add_single(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let tl = require_token_list_handle_pub(vm, this)?;
    let handle = tl.element;
    let attr = tl.attr;
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    let token = arg_str_cow(vm, args, 0);
    let token_str = token.as_ref();
    if let Err((name, msg)) = validate_class_token_err(token_str, max_bytes) {
        drop(token);
        return Err(if name == "RangeError" {
            range_error(msg)
        } else {
            throw_dom_exception(vm, name, msg)
        });
    }
    let outcome = with_doc_dom(vm, handle.doc_id, |state| {
        if handle.slot == state.dom.document_slot() {
            return Err(dom_exception(
                "HierarchyRequestError",
                "cannot mutate classList on document node",
            ));
        }
        let Some(node) = state.dom.get_checked(handle.slot, handle.generation) else {
            return Ok(false);
        };
        let raw = node.attr(attr).unwrap_or("");
        if raw.split_ascii_whitespace().any(|t| t == token_str) {
            return Ok(false);
        }
        let mut out = String::with_capacity(raw.len() + token_str.len() + 1);
        for existing in raw.split_ascii_whitespace() {
            push_joined_token(&mut out, existing);
        }
        push_joined_token(&mut out, token_str);
        if out.len() > max_bytes {
            return Err(range_error("class attribute exceeded maximum length"));
        }
        if state.dom.get(handle.slot).is_some() {
            check_and_set_token_attr_pub(&mut state.dom, handle.slot, attr, out, max_bytes)?;
            state.dom_mutated = true;
        }
        Ok(true)
    })?;
    drop(token);
    if outcome? {
        record_attribute_mutation(vm, handle, attr);
    }
    Ok(js_undef())
}

pub(super) fn class_list_remove_single(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let tl = require_token_list_handle_pub(vm, this)?;
    let handle = tl.element;
    let attr = tl.attr;
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    let token = arg_str_cow(vm, args, 0);
    let token_str = token.as_ref();
    if let Err((name, msg)) = validate_class_token_err(token_str, max_bytes) {
        drop(token);
        return Err(if name == "RangeError" {
            range_error(msg)
        } else {
            throw_dom_exception(vm, name, msg)
        });
    }
    let outcome = with_doc_dom(vm, handle.doc_id, |state| {
        if handle.slot == state.dom.document_slot() {
            return Err(dom_exception(
                "HierarchyRequestError",
                "cannot mutate classList on document node",
            ));
        }
        let Some(node) = state.dom.get_checked(handle.slot, handle.generation) else {
            return Ok(false);
        };
        let raw = node.attr(attr).unwrap_or("");
        if !raw.split_ascii_whitespace().any(|t| t == token_str) {
            return Ok(false);
        }
        let mut out = String::with_capacity(raw.len());
        for existing in raw.split_ascii_whitespace() {
            if existing != token_str {
                push_joined_token(&mut out, existing);
            }
        }
        if state.dom.get(handle.slot).is_some() {
            check_and_set_token_attr_pub(&mut state.dom, handle.slot, attr, out, max_bytes)?;
            state.dom_mutated = true;
        }
        Ok(true)
    })?;
    drop(token);
    if outcome? {
        record_attribute_mutation(vm, handle, attr);
    }
    Ok(js_undef())
}

pub(super) fn class_list_toggle(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let tl = require_token_list_handle_pub(vm, this)?;
    let handle = tl.element;
    let attr = tl.attr;
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    let token = arg_str_cow(vm, args, 0);
    let token_str = token.as_ref();
    if let Err((name, msg)) = validate_class_token_err(token_str, max_bytes) {
        drop(token);
        return Err(if name == "RangeError" {
            range_error(msg)
        } else {
            throw_dom_exception(vm, name, msg)
        });
    }
    let force = if arg(args, 1).is_undefined() {
        None
    } else {
        Some(arg_bool(vm, args, 1))
    };

    let outcome = with_doc_dom(vm, handle.doc_id, |state| {
        if handle.slot == state.dom.document_slot() {
            return Err(dom_exception(
                "HierarchyRequestError",
                "cannot mutate classList on document node",
            ));
        }
        let Some(node) = state.dom.get_checked(handle.slot, handle.generation) else {
            return Ok((false, false));
        };
        let raw = node.attr(attr).unwrap_or("");
        let present = raw
            .split_ascii_whitespace()
            .any(|existing| existing == token_str);
        let should_add = force.unwrap_or(!present);
        if should_add == present {
            return Ok((should_add, false));
        }
        let out = if should_add {
            let mut s = String::with_capacity(raw.len() + token_str.len() + 1);
            for existing in raw.split_ascii_whitespace() {
                push_joined_token(&mut s, existing);
            }
            push_joined_token(&mut s, token_str);
            s
        } else {
            let mut s = String::with_capacity(raw.len());
            for existing in raw.split_ascii_whitespace() {
                if existing != token_str {
                    push_joined_token(&mut s, existing);
                }
            }
            s
        };
        if out.len() > max_bytes {
            return Err(range_error("class attribute exceeded maximum length"));
        }
        if state.dom.get(handle.slot).is_some() {
            check_and_set_token_attr_pub(&mut state.dom, handle.slot, attr, out, max_bytes)?;
            state.dom_mutated = true;
        }
        Ok((should_add, true))
    })?;
    drop(token);
    let (present, changed) = outcome?;
    if changed {
        record_attribute_mutation(vm, handle, attr);
    }
    Ok(js_bool(present))
}

#[derive(Clone, Copy)]
struct DomTokenListHandler(Handle);

fn token_list_parse_index(prop: &str) -> Option<usize> {
    let first = prop.as_bytes().first()?;
    if !first.is_ascii_digit() || !prop.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if prop.len() > 1 && *first == b'0' {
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

fn token_list_has_prop_in_chain(vm: &Vm, cur: Handle, key: &str) -> bool {
    find_property_in_chain(vm, cur, key).is_some()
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
    let prop_cow = arg_str_cow(vm, args, 1);
    let prop = prop_cow.as_ref();
    if prop == "length" {
        return Ok(js_num(class_list_count(vm, target)? as f64));
    }
    if let Some(idx) = token_list_parse_index(prop) {
        drop(prop_cow);
        return match class_list_nth(vm, target, idx)? {
            Some(tok) => js_str(vm, &tok),
            None => Ok(js_undef()),
        };
    }
    let found = find_property_in_chain(vm, target_h, prop);
    drop(prop_cow);
    match found {
        Some((val, desc)) => match desc.kind {
            PropertyKind::Data => Ok(val),
            PropertyKind::Accessor {
                getter: Some(g), ..
            } => vm.call_value(g, receiver, &[]),
            PropertyKind::Accessor { getter: None, .. } => Ok(js_undef()),
        },
        None => Ok(js_undef()),
    }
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
    let prop_cow = arg_str_cow(vm, args, 1);
    let prop = prop_cow.as_ref();
    if prop == "length" {
        return Ok(js_bool(true));
    }
    if let Some(idx) = token_list_parse_index(prop) {
        return Ok(js_bool(idx < class_list_count(vm, target)?));
    }
    Ok(js_bool(token_list_has_prop_in_chain(vm, target_h, prop)))
}

fn token_list_proxy_own_keys(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = arg(args, 0);
    let len = class_list_count(vm, target)?;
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
    let prop_cow = arg_str_cow(vm, args, 1);
    let Some(idx) = token_list_parse_index(prop_cow.as_ref()) else {
        return Ok(js_undef());
    };
    drop(prop_cow);
    let Some(tok) = class_list_nth(vm, target, idx)? else {
        return Ok(js_undef());
    };
    let desc = alloc_object(vm)?;
    let val = js_str(vm, &tok)?;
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
    let token = arg_str_cow(vm, args, 0);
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
    let target = install_host_data_object(
        vm,
        Some(proto),
        TokenListHandle {
            element: element.clone(),
            attr,
        },
    )?;
    let handler = ensure_dom_token_list_handler(vm)?;
    let proxy = vm
        .heap
        .alloc(ecmar::heap::HeapObject::Proxy(ecmar::heap::JsProxy {
            target: JsValue::from_handle(target),
            handler: JsValue::from_handle(handler),
            revoked: false,
            callable: false,
            private_bag: None,
        }))?;
    crate::js::ecmar_rt::register_detached_helper_if_detached(
        vm,
        element.doc_id,
        element.slot,
        proxy,
    );
    Ok(proxy)
}
