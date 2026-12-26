//! Shared `HostCollection` backend backing `DOMTokenList` (`element.classList`) instances.

use std::collections::HashSet;
use std::rc::Rc;

use ecmar::{EcmaResult, Handle, HostCollection, JsValue, Vm};

use crate::js::dom_bridge::with_bridge;
use crate::js::ecmar_rt::{
    alloc_object_with_proto, arg, arg_bool, dom_exception, js_bool, js_str, js_undef, range_error,
    throw_dom_exception,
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

impl HostCollection for TokenListHandle {
    fn supports_indexed(&self) -> bool {
        true
    }

    fn supports_named(&self) -> bool {
        false
    }

    fn length(&self, vm: &mut Vm, this: Handle) -> EcmaResult<u32> {
        let len = class_list_count(vm, JsValue::from_handle(this))?;
        Ok(u32::try_from(len).unwrap_or(u32::MAX))
    }

    fn get_index(&self, vm: &mut Vm, this: Handle, index: u32) -> EcmaResult<Option<JsValue>> {
        match class_list_nth(vm, JsValue::from_handle(this), index as usize)? {
            Some(tok) => Ok(Some(js_str(vm, &tok)?)),
            None => Ok(None),
        }
    }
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

/// Allocate a `DOMTokenList` backed by [`HostCollection`] for `(element, attr)` inheriting from `proto`.
pub(super) fn alloc_dom_token_list_proxy(
    vm: &mut Vm,
    proto: Handle,
    element: ElementHandle,
    attr: &'static str,
    owner_wrapper: Option<Handle>,
) -> EcmaResult<Handle> {
    let obj = alloc_object_with_proto(vm, Some(proto))?;
    let coll: Rc<dyn HostCollection> = Rc::new(TokenListHandle {
        element,
        attr,
        owner_wrapper,
    });
    vm.set_host_collection(obj, coll)?;
    Ok(obj)
}
