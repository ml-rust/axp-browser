//! Shared `DOMTokenList.prototype` and `element.classList` backing methods.

use std::any::Any;
use std::collections::HashMap;

use ecmar::{EcmaError, EcmaResult, Handle, HostData, JsValue, Vm};

use crate::dom::NodeSlot;
use crate::js::dom_bridge::{check_string_limit, with_bridge};
use crate::js::ecmar_rt::{
    EcmarWrapperCache, MAX_ELEMENT_WRAPPERS, StatelessMethodFn, WrapperCacheKey, alloc_array,
    alloc_object_with_proto, arg, arg_bool, arg_str, define_stateless_accessor,
    define_stateless_method, dom_exception, get_this_data, get_vm_data, js_bool, js_null, js_num,
    js_str, js_undef, pin_internal_gc_root, range_error, set_prop, set_vm_data,
    throw_dom_exception, type_error,
};
use crate::js::element::{ElementHandle, require_live_handle};
use crate::js::iframe::with_doc_dom;
use crate::js::observer::record_attribute_mutation;

/// Backing reference stored as [`HostData`] on `DOMTokenList` objects.
#[derive(Clone, Debug)]
pub(super) struct TokenListHandle {
    pub(super) element: ElementHandle,
    pub(super) attr: &'static str,
}

impl HostData for TokenListHandle {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

#[derive(Default)]
struct TokenListCache {
    entries: HashMap<(Option<u32>, u32, u32, &'static str), Handle>,
}

impl HostData for TokenListCache {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for &h in self.entries.values() {
            visitor(JsValue::from_handle(h));
        }
    }
}

#[derive(Clone, Copy)]
struct DomTokenListProto(Handle);

#[derive(Clone, Copy)]
struct ClassListCacheRoot(Handle);

#[derive(Clone, Copy)]
struct TokenListCacheRoot(Handle);

fn ensure_class_list_cache(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = get_vm_data::<ClassListCacheRoot>(vm).copied() {
        return Ok(root.0);
    }
    let holder = vm.heap.alloc_object(None)?;
    vm.set_host_data(holder, Box::new(EcmarWrapperCache::new()))?;
    pin_internal_gc_root(vm, holder);
    set_vm_data(vm, ClassListCacheRoot(holder));
    Ok(holder)
}

fn ensure_token_list_cache(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = get_vm_data::<TokenListCacheRoot>(vm).copied() {
        return Ok(root.0);
    }
    let holder = vm.heap.alloc_object(None)?;
    vm.set_host_data(holder, Box::new(TokenListCache::default()))?;
    pin_internal_gc_root(vm, holder);
    set_vm_data(vm, TokenListCacheRoot(holder));
    Ok(holder)
}

/// Evict cached `classList` and reflected `DOMTokenList` wrappers belonging to child iframe `doc_id`.
pub(crate) fn evict_doc_class_lists(vm: &mut Vm, doc_id: u32) {
    if let Some(root) = get_vm_data::<ClassListCacheRoot>(vm).copied()
        && let Some(cache) = vm.host_data_mut::<EcmarWrapperCache>(root.0)
    {
        cache.evict(|(d, _, _)| *d == Some(doc_id));
    }
    if let Some(root) = get_vm_data::<TokenListCacheRoot>(vm).copied()
        && let Some(cache) = vm.host_data_mut::<TokenListCache>(root.0)
    {
        cache.entries.retain(|(d, _, _, _), _| *d != Some(doc_id));
    }
}

fn define_stateless_symbol_iterator(
    vm: &mut Vm,
    obj: Handle,
    f: StatelessMethodFn,
) -> EcmaResult<()> {
    let fn_val = vm.alloc_stateless_method(f)?;
    if let Some(sym_ctor) = vm.get_global("Symbol")
        && let Ok(sym_iter) = vm.get_property(sym_ctor, "iterator")
        && !sym_iter.is_undefined()
        && let Some(reflect) = vm.get_global("Reflect")
        && let Ok(set_fn) = vm.get_property(reflect, "set")
    {
        let _ = vm.call_value(
            set_fn,
            reflect,
            &[JsValue::from_handle(obj), sym_iter, fn_val],
        )?;
        return Ok(());
    }
    set_prop(vm, obj, "Symbol(Symbol.iterator)", fn_val)
}

use super::class_list_proxy::alloc_dom_token_list_proxy;

pub(crate) fn ensure_dom_token_list_proto(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(proto) = get_vm_data::<DomTokenListProto>(vm) {
        return Ok(proto.0);
    }
    let proto = match vm
        .get_global("DOMTokenList")
        .and_then(|ctor| vm.get_property(ctor, "prototype").ok())
        .and_then(|v| v.as_handle())
    {
        Some(h) => h,
        None => alloc_object_with_proto(vm, vm.object_proto())?,
    };
    pin_internal_gc_root(vm, proto);
    set_vm_data(vm, DomTokenListProto(proto));
    let methods: &[(&str, StatelessMethodFn)] = &[
        ("add", class_list_add),
        ("remove", class_list_remove),
        ("toggle", class_list_toggle),
        ("replace", class_list_replace),
        ("contains", class_list_contains),
        ("item", class_list_item),
        ("supports", crate::js::class_list_proxy::token_list_supports),
        ("toString", token_list_get_value),
    ];
    for &(name, method) in methods {
        define_stateless_method(vm, proto, name, method)?;
    }
    let for_each_val = match crate::js::live_collections::collection_array_for_each(vm) {
        Some(v) => v,
        None => vm.alloc_stateless_method(class_list_for_each)?,
    };
    let keys_val = match crate::js::live_collections::collection_array_keys(vm) {
        Some(v) => v,
        None => vm.alloc_stateless_method(class_list_keys)?,
    };
    let values_val = match crate::js::live_collections::collection_array_values(vm) {
        Some(v) => v,
        None => vm.alloc_stateless_method(class_list_values)?,
    };
    let entries_val = match crate::js::live_collections::collection_array_entries(vm) {
        Some(v) => v,
        None => vm.alloc_stateless_method(class_list_entries)?,
    };
    let iter_attrs = ecmar::PropertyAttributes::new(true, true, true);
    vm.define_property(proto, "forEach", for_each_val, iter_attrs)?;
    vm.define_property(proto, "keys", keys_val, iter_attrs)?;
    vm.define_property(proto, "values", values_val, iter_attrs)?;
    vm.define_property(proto, "entries", entries_val, iter_attrs)?;
    define_stateless_accessor(
        vm,
        proto,
        "value",
        Some(token_list_get_value),
        Some(token_list_set_value),
    )?;
    define_stateless_accessor(vm, proto, "length", Some(token_list_get_length), None)?;
    if let Some(sym_iter_key) = crate::js::live_collections::collection_sym_iterator_key(vm) {
        vm.define_property(
            proto,
            &sym_iter_key,
            values_val,
            ecmar::PropertyAttributes::new(true, false, true),
        )?;
    } else {
        define_stateless_symbol_iterator(vm, proto, class_list_values)?;
    }
    if let Some(sym_tag_key) = crate::js::live_collections::collection_sym_to_string_tag_key(vm) {
        let tag = js_str(vm, "DOMTokenList")?;
        vm.define_property(
            proto,
            &sym_tag_key,
            tag,
            ecmar::PropertyAttributes::new(false, false, true),
        )?;
    }
    Ok(proto)
}

pub(super) fn require_token_list_handle_pub(vm: &Vm, this: JsValue) -> EcmaResult<TokenListHandle> {
    require_token_list_handle(vm, this)
}

fn require_token_list_handle(vm: &Vm, this: JsValue) -> EcmaResult<TokenListHandle> {
    if let Some(tl) = get_this_data::<TokenListHandle>(vm, this) {
        let h = &tl.element;
        let live = with_doc_dom(vm, h.doc_id, |state| {
            state.dom.get_checked(h.slot, h.generation).is_some()
        })?;
        if live {
            return Ok(tl.clone());
        }
        return Err(type_error("stale or removed DOM element handle"));
    }
    let handle = require_live_handle(vm, this)?;
    Ok(TokenListHandle {
        element: handle,
        attr: "class",
    })
}

/// Getter returning an unforgeable `DOMTokenList` helper reflecting `attr` on `this`.
pub(crate) fn element_get_token_list(
    vm: &mut Vm,
    this: JsValue,
    attr: &'static str,
) -> EcmaResult<JsValue> {
    if attr == "class" {
        return element_get_class_list(vm, this, &[]);
    }
    let handle = require_live_handle(vm, this)?;
    let key = (handle.doc_id, handle.slot, handle.generation, attr);
    if let Some(root) = get_vm_data::<TokenListCacheRoot>(vm).copied()
        && let Some(cache) = vm.host_data::<TokenListCache>(root.0)
        && let Some(&cached) = cache.entries.get(&key)
    {
        return Ok(JsValue::from_handle(cached));
    }
    let proto = ensure_dom_token_list_proto(vm)?;
    let obj = alloc_dom_token_list_proxy(vm, proto, handle, attr)?;
    let root = ensure_token_list_cache(vm)?;
    if let Some(cache) = vm.host_data_mut::<TokenListCache>(root)
        && (cache.entries.len() < MAX_ELEMENT_WRAPPERS || cache.entries.contains_key(&key))
    {
        cache.entries.insert(key, obj);
    }
    Ok(JsValue::from_handle(obj))
}

/// Getter returning an unforgeable `classList` helper backed by `this` element handle.
pub(crate) fn element_get_class_list(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let key: WrapperCacheKey = (handle.doc_id, handle.slot, handle.generation);
    if let Some(root) = get_vm_data::<ClassListCacheRoot>(vm).copied()
        && let Some(cache) = vm.host_data::<EcmarWrapperCache>(root.0)
        && let Some(cached) = cache.get(&key)
    {
        return Ok(JsValue::from_handle(cached));
    }
    let proto = ensure_dom_token_list_proto(vm)?;
    let obj = alloc_dom_token_list_proxy(vm, proto, handle, "class")?;
    let root = ensure_class_list_cache(vm)?;
    if let Some(cache) = vm.host_data_mut::<EcmarWrapperCache>(root)
        && (cache.len() < MAX_ELEMENT_WRAPPERS || cache.get(&key).is_some())
    {
        cache.insert(key, obj);
    }
    Ok(JsValue::from_handle(obj))
}

fn validate_class_token(vm: &mut Vm, token: &str, max_bytes: usize) -> EcmaResult<()> {
    check_string_limit(token, max_bytes, "class token")?;
    if token.is_empty() {
        return Err(throw_dom_exception(
            vm,
            "SyntaxError",
            "The token provided must not be empty.",
        ));
    }
    if token
        .chars()
        .any(|ch| matches!(ch, ' ' | '\t' | '\n' | '\x0C' | '\r'))
    {
        return Err(throw_dom_exception(
            vm,
            "InvalidCharacterError",
            "The token provided contains HTML space characters, which are not valid in tokens.",
        ));
    }
    Ok(())
}

fn read_attr_tokens(node: &NodeSlot, attr: &str) -> Vec<String> {
    let Some(raw) = node.attr(attr) else {
        return Vec::new();
    };
    let mut out: Vec<String> = Vec::new();
    for tok in raw.split_ascii_whitespace() {
        if !out.iter().any(|existing| existing == tok) {
            out.push(tok.to_owned());
        }
    }
    out
}

enum ClassListError {
    Hierarchy(&'static str),
    Range(&'static str),
}

impl From<ClassListError> for EcmaError {
    fn from(err: ClassListError) -> Self {
        match err {
            ClassListError::Hierarchy(msg) => dom_exception("HierarchyRequestError", msg),
            ClassListError::Range(msg) => range_error(msg),
        }
    }
}

fn push_joined_token(out: &mut String, token: &str) {
    if !out.is_empty() {
        out.push(' ');
    }
    out.push_str(token);
}

fn check_and_set_token_attr(
    dom: &mut crate::dom::SlabDom,
    slot: u32,
    attr: &str,
    joined: String,
    max_bytes: usize,
) -> Result<(), ClassListError> {
    if !joined.is_empty() && joined.len() > max_bytes {
        return Err(ClassListError::Range(
            "token list attribute exceeded maximum length",
        ));
    }
    let Some(node) = dom.get_mut(slot) else {
        return Ok(());
    };
    let old_val = node.attr(attr).map(str::to_owned);
    if joined.is_empty() {
        let _ = node.remove_attr(attr);
        dom.note_index_attr_change(slot, attr, old_val, None);
    } else {
        node.set_attr(attr, joined.clone());
        dom.note_index_attr_change(slot, attr, old_val, Some(joined));
    }
    Ok(())
}

fn token_list_get_value(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let tl = require_token_list_handle(vm, this)?;
    let handle = &tl.element;
    let attr = tl.attr;
    let val = with_doc_dom(vm, handle.doc_id, |state| {
        state
            .dom
            .get_checked(handle.slot, handle.generation)
            .and_then(|node| node.attr(attr))
            .unwrap_or("")
            .to_owned()
    })?;
    js_str(vm, &val)
}

fn token_list_set_value(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let tl = require_token_list_handle(vm, this)?;
    let handle = tl.element;
    let attr = tl.attr;
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    let val = arg_str(vm, args, 0);
    check_string_limit(&val, max_bytes, attr)?;
    with_doc_dom(vm, handle.doc_id, |state| {
        if let Some(node) = state.dom.get_mut(handle.slot)
            && node.generation == handle.generation
        {
            let old_val = node.attr(attr).map(str::to_owned);
            node.set_attr(attr, val.clone());
            state
                .dom
                .note_index_attr_change(handle.slot, attr, old_val, Some(val));
            state.dom.bump_mutation_epoch();
            state.dom_mutated = true;
        }
    })?;
    record_attribute_mutation(vm, handle, attr);
    Ok(js_undef())
}

fn token_list_get_length(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let tokens = class_list_snapshot(vm, this)?;
    Ok(js_num(tokens.len() as f64))
}

fn class_list_add(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let tl = require_token_list_handle(vm, this)?;
    let handle = tl.element;
    let attr = tl.attr;
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    let mut additions = Vec::with_capacity(args.len());
    let mut total_bytes = 0usize;
    for (idx, _) in args.iter().enumerate() {
        let token = arg_str(vm, args, idx);
        validate_class_token(vm, &token, max_bytes)?;
        total_bytes = total_bytes.saturating_add(token.len()).saturating_add(1);
        if total_bytes > max_bytes {
            return Err(range_error("class attribute exceeded maximum length"));
        }
        additions.push(token);
    }
    let outcome = with_doc_dom(vm, handle.doc_id, |state| {
        if handle.slot == state.dom.document_slot() {
            return Err(ClassListError::Hierarchy(
                "cannot mutate classList on document node",
            ));
        }
        let Some(node) = state.dom.get_checked(handle.slot, handle.generation) else {
            return Ok(false);
        };
        let raw = node.attr(attr).unwrap_or("");
        let has_new = additions.iter().enumerate().any(|(i, token)| {
            !additions[..i].iter().any(|prev| prev == token)
                && !raw
                    .split_ascii_whitespace()
                    .any(|existing| existing == token)
        });
        if !has_new {
            return Ok(false);
        }
        let mut out = String::with_capacity(raw.len() + total_bytes);
        for existing in raw.split_ascii_whitespace() {
            push_joined_token(&mut out, existing);
        }
        for (i, token) in additions.iter().enumerate() {
            if !additions[..i].iter().any(|prev| prev == token)
                && !raw
                    .split_ascii_whitespace()
                    .any(|existing| existing == token)
            {
                push_joined_token(&mut out, token);
            }
        }
        if out.len() > max_bytes {
            return Err(ClassListError::Range(
                "class attribute exceeded maximum length",
            ));
        }
        if state.dom.get(handle.slot).is_some() {
            check_and_set_token_attr(&mut state.dom, handle.slot, attr, out, max_bytes)?;
            state.dom_mutated = true;
        }
        Ok(true)
    })?;
    if outcome? {
        record_attribute_mutation(vm, handle, attr);
    }
    Ok(js_undef())
}

fn class_list_remove(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let tl = require_token_list_handle(vm, this)?;
    let handle = tl.element;
    let attr = tl.attr;
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    let mut removals = Vec::with_capacity(args.len());
    for (idx, _) in args.iter().enumerate() {
        let token = arg_str(vm, args, idx);
        validate_class_token(vm, &token, max_bytes)?;
        removals.push(token);
    }
    let outcome = with_doc_dom(vm, handle.doc_id, |state| {
        if handle.slot == state.dom.document_slot() {
            return Err(ClassListError::Hierarchy(
                "cannot mutate classList on document node",
            ));
        }
        let Some(node) = state.dom.get_checked(handle.slot, handle.generation) else {
            return Ok(false);
        };
        let raw = node.attr(attr).unwrap_or("");
        if !raw
            .split_ascii_whitespace()
            .any(|existing| removals.iter().any(|r| r == existing))
        {
            return Ok(false);
        }
        let mut out = String::with_capacity(raw.len());
        for existing in raw.split_ascii_whitespace() {
            if !removals.iter().any(|r| r == existing) {
                push_joined_token(&mut out, existing);
            }
        }
        if state.dom.get(handle.slot).is_some() {
            check_and_set_token_attr(&mut state.dom, handle.slot, attr, out, max_bytes)?;
            state.dom_mutated = true;
        }
        Ok(true)
    })?;
    if outcome? {
        record_attribute_mutation(vm, handle, attr);
    }
    Ok(js_undef())
}

fn class_list_toggle(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let tl = require_token_list_handle(vm, this)?;
    let handle = tl.element;
    let attr = tl.attr;
    let token = arg_str(vm, args, 0);
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    validate_class_token(vm, &token, max_bytes)?;
    let force = if arg(args, 1).is_undefined() {
        None
    } else {
        Some(arg_bool(vm, args, 1))
    };

    let outcome = with_doc_dom(vm, handle.doc_id, |state| {
        if handle.slot == state.dom.document_slot() {
            return Err(ClassListError::Hierarchy(
                "cannot mutate classList on document node",
            ));
        }
        let Some(node) = state.dom.get_checked(handle.slot, handle.generation) else {
            return Ok((false, false));
        };
        let raw = node.attr(attr).unwrap_or("");
        let present = raw
            .split_ascii_whitespace()
            .any(|existing| existing == token);
        let should_add = force.unwrap_or(!present);
        if should_add == present {
            return Ok((should_add, false));
        }
        let out = if should_add {
            let mut s = String::with_capacity(raw.len() + token.len() + 1);
            for existing in raw.split_ascii_whitespace() {
                push_joined_token(&mut s, existing);
            }
            push_joined_token(&mut s, &token);
            s
        } else {
            let mut s = String::with_capacity(raw.len());
            for existing in raw.split_ascii_whitespace() {
                if existing != token {
                    push_joined_token(&mut s, existing);
                }
            }
            s
        };
        if out.len() > max_bytes {
            return Err(ClassListError::Range(
                "class attribute exceeded maximum length",
            ));
        }
        if state.dom.get(handle.slot).is_some() {
            check_and_set_token_attr(&mut state.dom, handle.slot, attr, out, max_bytes)?;
            state.dom_mutated = true;
        }
        Ok((should_add, true))
    })?;
    let (present, changed) = outcome?;
    if changed {
        record_attribute_mutation(vm, handle, attr);
    }
    Ok(js_bool(present))
}

fn class_list_replace(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let tl = require_token_list_handle(vm, this)?;
    let handle = tl.element;
    let attr = tl.attr;
    let old_token = arg_str(vm, args, 0);
    let new_token = arg_str(vm, args, 1);
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    check_string_limit(&old_token, max_bytes, "class token")?;
    check_string_limit(&new_token, max_bytes, "class token")?;
    if old_token.is_empty() || new_token.is_empty() {
        return Err(throw_dom_exception(
            vm,
            "SyntaxError",
            "The token provided must not be empty.",
        ));
    }
    validate_class_token(vm, &old_token, max_bytes)?;
    validate_class_token(vm, &new_token, max_bytes)?;
    let outcome = with_doc_dom(vm, handle.doc_id, |state| {
        if handle.slot == state.dom.document_slot() {
            return Err(ClassListError::Hierarchy(
                "cannot mutate classList on document node",
            ));
        }
        let Some(node) = state.dom.get_checked(handle.slot, handle.generation) else {
            return Ok((false, false));
        };
        let raw = node.attr(attr).unwrap_or("");
        if !raw.split_ascii_whitespace().any(|t| t == old_token) {
            return Ok((false, false));
        }
        let mut out = String::with_capacity(raw.len() + new_token.len());
        let mut new_emitted = false;
        for existing in raw.split_ascii_whitespace() {
            let candidate = if existing == old_token {
                new_token.as_str()
            } else {
                existing
            };
            if candidate == new_token {
                if new_emitted {
                    continue;
                }
                new_emitted = true;
            }
            push_joined_token(&mut out, candidate);
        }
        if out.len() > max_bytes {
            return Err(ClassListError::Range(
                "class attribute exceeded maximum length",
            ));
        }
        if state.dom.get(handle.slot).is_some() {
            check_and_set_token_attr(&mut state.dom, handle.slot, attr, out, max_bytes)?;
            state.dom_mutated = true;
        }
        Ok((true, true))
    })?;
    let (replaced, changed) = outcome?;
    if changed {
        record_attribute_mutation(vm, handle, attr);
    }
    Ok(js_bool(replaced))
}

fn class_list_contains(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let tl = require_token_list_handle(vm, this)?;
    let handle = tl.element;
    let attr = tl.attr;
    let token = arg_str(vm, args, 0);
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    check_string_limit(&token, max_bytes, "class token")?;
    let contains = with_doc_dom(vm, handle.doc_id, |state| {
        state
            .dom
            .get_checked(handle.slot, handle.generation)
            .and_then(|node| node.attr(attr))
            .is_some_and(|classes| classes.split_ascii_whitespace().any(|tok| tok == token))
    })?;
    Ok(js_bool(contains))
}

pub(super) fn class_list_snapshot(vm: &Vm, this: JsValue) -> EcmaResult<Vec<String>> {
    let tl = require_token_list_handle(vm, this)?;
    let handle = tl.element;
    let attr = tl.attr;
    with_doc_dom(vm, handle.doc_id, |state| {
        state
            .dom
            .get_checked(handle.slot, handle.generation)
            .map(|n| read_attr_tokens(n, attr))
            .unwrap_or_default()
    })
}

fn class_list_entries(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let tokens = class_list_snapshot(vm, this)?;
    crate::js::ecmar_rt::build_value_iterator(
        vm,
        tokens,
        crate::js::ecmar_rt::ValueIterKind::Entries,
    )
}

fn class_list_keys(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let tokens = class_list_snapshot(vm, this)?;
    crate::js::ecmar_rt::build_value_iterator(vm, tokens, crate::js::ecmar_rt::ValueIterKind::Keys)
}

fn class_list_item(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let num = vm.to_number(arg(args, 0));
    if !num.is_finite() || num < 0.0 {
        return Ok(js_null());
    }
    let idx = num.trunc() as usize;
    let tokens = class_list_snapshot(vm, this)?;
    match tokens.get(idx) {
        Some(tok) => js_str(vm, tok),
        None => Ok(js_null()),
    }
}

fn collection_item(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(h) = this.as_handle() else {
        return Ok(js_null());
    };
    let num = vm.to_number(arg(args, 0));
    if !num.is_finite() || num < 0.0 {
        return Ok(js_null());
    }
    let idx = num.trunc() as usize;
    if let Some(elems) = vm.heap.array(h) {
        return Ok(elems.get(idx).copied().unwrap_or_else(js_null));
    }
    let key = idx.to_string();
    let val = vm.get_property(this, &key)?;
    Ok(if val.is_undefined() { js_null() } else { val })
}

/// Allocate a JS array representing a DOM collection (`NodeList`, `HTMLCollection`,
/// `StyleSheetList`, `CSSRuleList`) with a spec-compliant `.item(index)` method.
pub(crate) fn alloc_dom_collection(vm: &mut Vm, vals: Vec<JsValue>) -> EcmaResult<Handle> {
    let arr = alloc_array(vm, vals)?;
    define_stateless_method(vm, arr, "item", collection_item)?;
    Ok(arr)
}

/// Allocate a static `HTMLCollection` inheriting from the captured `HTMLCollection.prototype`.
pub(crate) fn alloc_html_collection(vm: &mut Vm, vals: Vec<JsValue>) -> EcmaResult<Handle> {
    crate::js::live_collections::alloc_static_html_collection(vm, vals)
}

fn class_list_values(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let tokens = class_list_snapshot(vm, this)?;
    crate::js::ecmar_rt::build_value_iterator(
        vm,
        tokens,
        crate::js::ecmar_rt::ValueIterKind::Values,
    )
}

fn class_list_for_each(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let callback = arg(args, 0);
    let callable = callback.as_handle().is_some_and(|h| {
        matches!(
            h.kind(),
            ecmar::HeapKind::Function | ecmar::HeapKind::NativeFn | ecmar::HeapKind::Proxy
        )
    });
    if !callable {
        return Err(type_error(
            "DOMTokenList.prototype.forEach callback must be a function",
        ));
    }
    let this_arg = arg(args, 1);
    let tokens = class_list_snapshot(vm, this)?;
    for (idx, token) in tokens.into_iter().enumerate() {
        let tok_val = js_str(vm, &token)?;
        let _ = vm.call_value(callback, this_arg, &[tok_val, js_num(idx as f64), this])?;
    }
    Ok(js_undef())
}

#[cfg(test)]
mod tests {
    use crate::dom::parse_html_chunked;
    use crate::js::{FetchCacheMap, FrameJsRealm, JsLimits};

    #[test]
    fn class_list_token_validation_and_replace() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><body><div id="d" class="a b"></div><div id="out"></div></body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                r#"
                var d = document.getElementById("d");
                var errName = function(fn) {
                    try { fn(); return "ok"; } catch (e) { return e.name + ":" + (e instanceof DOMException); }
                };
                var emptyAdd = errName(function() { d.classList.add(""); });
                var wsAdd = errName(function() { d.classList.add("a b"); });
                var tabToggle = errName(function() { d.classList.toggle("x\ty"); });
                var repEmptyBeforeWs = errName(function() { d.classList.replace("a b", ""); });
                var repMissing = d.classList.replace("zzz", "c");
                var repOk = d.classList.replace("a", "c");
                var cls = d.className;
                document.getElementById("out").textContent = [
                    emptyAdd, wsAdd, tabToggle, repEmptyBeforeWs, repMissing, repOk, cls
                ].join("|");
                "#,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("eval classList validation");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(
            dom.text_content(out_slot.slot_index),
            "SyntaxError:true|InvalidCharacterError:true|InvalidCharacterError:true|SyntaxError:true|false|true|c b"
        );
    }

    #[test]
    fn class_list_for_each_iterates_tokens_with_this_arg() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><body><div id="d" class="alpha beta gamma"></div><div id="out"></div></body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                r#"
                var d = document.getElementById("d");
                var ctx = { prefix: "tok:" };
                var seen = [];
                d.classList.forEach(function(value, index, list) {
                    seen.push(this.prefix + value + ":" + index + ":" + (list === d.classList));
                }, ctx);
                var badErr = "ok";
                try {
                    d.classList.forEach(123);
                } catch (e) {
                    badErr = e.name;
                }
                document.getElementById("out").textContent = seen.join(",") + "|" + badErr;
                "#,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("eval classList.forEach");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(
            dom.text_content(out_slot.slot_index),
            "tok:alpha:0:true,tok:beta:1:true,tok:gamma:2:true|TypeError"
        );
    }

    #[test]
    fn dom_token_list_proto_survives_iframe_teardown() {
        let mut dom =
            parse_html_chunked(r#"<!doctype html><html><body><div id="out"></div></body></html>"#);
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                r#"
                var before = typeof DOMTokenList.prototype.add + ":" + typeof DOMTokenList.prototype.remove;
                var f1 = document.createElement("iframe");
                document.body.appendChild(f1);
                var f1Ok = f1.contentWindow.eval("var a=document.createElement('div');a.classList.add('x');a.classList.remove('x');a.classList.add('y');a.className;");
                document.body.removeChild(f1);
                var f2 = document.createElement("iframe");
                document.body.appendChild(f2);
                var f2Ok = f2.contentWindow.eval("var b=document.createElement('div');b.classList.add('z');b.classList.remove('z');b.classList.add('w');b.className;");
                document.body.removeChild(f2);
                var d = document.createElement("div");
                d.classList.add("p");
                d.classList.remove("p");
                d.classList.add("q");
                document.getElementById("out").textContent = [before, f1Ok, f2Ok, d.className].join("|");
                "#,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("eval iframe DOMTokenList lifecycle");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(
            dom.text_content(out_slot.slot_index),
            "function:function|y|w|q"
        );
    }
}
