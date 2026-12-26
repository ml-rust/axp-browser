//! Shared `ecmar` embedding helpers: VM host state, GC-traced wrapper cache,
//! object/property/argument utilities, and Promise helpers.

#![allow(dead_code)]

use ecmar::heap::PromiseState;
use ecmar::{
    EcmaError, EcmaResult, Handle, HostData, HostFn, HostMethodFn, JsValue, PropertyAttributes, Vm,
    VmConfig,
};

use crate::js::backend::JsLimits;
pub use crate::js::ecmar_cache::{
    EcmarWrapperCache, MAX_ELEMENT_WRAPPERS, WrapperCacheKey, cache_wrapper, evict_wrappers,
    evict_wrappers_where, get_cached_wrapper,
};
pub(crate) use crate::js::ecmar_cache::{
    PromoteOutcome, cache_weak_wrapper, detached_reclaim_threshold, has_cached_wrapper,
    mark_detached_full_gc_done, promote_cached_wrapper_in_place, promote_cached_wrappers,
    record_detached_reclaim_and_needs_full_gc, should_trigger_detached_reclaim,
    sweep_dead_weak_wrappers, update_detached_reclaim_threshold,
};
pub(crate) use crate::js::ecmar_tree_group::{
    DetachedRootInfo, MergeDetachedCtx, cache_wrapper_for_root, clear_root_tree_group,
    detach_subtree_tree_group, detach_subtrees_tree_group, detach_wrapper_from_tree_group,
    detach_wrappers_from_tree_groups, detached_tree_root_for_wrapper, has_live_tree_group,
    merge_detached_tree_groups, merge_detached_tree_groups_with_ctx, register_detached_tree_member,
    remove_tree_group_entry, sweep_dead_tree_groups,
};
pub(crate) use crate::js::internal_roots::pin_internal_gc_root;

/// Insert or replace typed host state on `vm`.
pub fn set_vm_data<T: 'static>(vm: &mut Vm, data: T) {
    vm.set_host_state(data);
}

/// Borrow typed host state from `vm`.
#[must_use]
pub fn get_vm_data<T: 'static>(vm: &Vm) -> Option<&T> {
    vm.host_state::<T>()
}

/// Mutably borrow typed host state from `vm`.
#[must_use]
pub fn get_vm_data_mut<T: 'static>(vm: &mut Vm) -> Option<&mut T> {
    vm.host_state_mut::<T>()
}

/// Allocate a new ordinary JS object inheriting from `Object.prototype`.
pub fn alloc_object(vm: &mut Vm) -> EcmaResult<Handle> {
    let proto = vm.object_proto();
    vm.heap.alloc_object(proto)
}

/// Allocate a new ordinary JS object inheriting from `proto`.
pub fn alloc_object_with_proto(vm: &mut Vm, proto: Option<Handle>) -> EcmaResult<Handle> {
    vm.heap.alloc_object(proto)
}

/// Allocate a new JS array populated with `vals`.
pub fn alloc_array(vm: &mut Vm, vals: Vec<JsValue>) -> EcmaResult<Handle> {
    vm.heap.alloc_array(vals)
}

/// Allocate a JS string value on the VM heap.
pub fn js_str(vm: &mut Vm, s: &str) -> EcmaResult<JsValue> {
    vm.heap.alloc_string(s)
}

/// Convert an `f64` into a compact [`JsValue`].
#[must_use]
#[inline]
pub fn js_num(n: f64) -> JsValue {
    Vm::number_to_value(n)
}

/// Convert a `bool` into a [`JsValue`].
#[must_use]
#[inline]
pub const fn js_bool(b: bool) -> JsValue {
    JsValue::from_bool(b)
}

/// Return the JavaScript `null` value.
#[must_use]
#[inline]
pub const fn js_null() -> JsValue {
    JsValue::null()
}

/// Return the JavaScript `undefined` value.
#[must_use]
#[inline]
pub const fn js_undef() -> JsValue {
    JsValue::undefined()
}

/// Set a data property on `obj` (supports ordinary objects and native constructors/functions).
pub fn set_prop(vm: &mut Vm, obj: Handle, key: &str, val: JsValue) -> EcmaResult<()> {
    vm.set_property(JsValue::from_handle(obj), key, val)
}

/// Read property `key` from `obj` through prototype chains and getters.
pub fn get_prop(vm: &mut Vm, obj: Handle, key: &str) -> EcmaResult<JsValue> {
    vm.get_property(JsValue::from_handle(obj), key)
}

/// Walk `target` and its prototype chain to look up `key` without invoking getters.
pub(crate) fn find_property_in_chain(
    vm: &Vm,
    target: Handle,
    key: &str,
) -> Option<(JsValue, ecmar::PropertyDescriptor)> {
    let mut cur = Some(target);
    for _ in 0..64 {
        let c = cur?;
        if let Some(found) = vm.heap.get_property_descriptor(c, key, &vm.shapes) {
            return Some(found);
        }
        cur = vm.heap.obj(c).and_then(|o| o.proto());
    }
    None
}

/// Walk `target` and its prototype chain to read `key`, invoking any accessor getter with `receiver`.
pub(crate) fn get_property_with_receiver(
    vm: &mut Vm,
    target: Handle,
    key: &str,
    receiver: JsValue,
) -> EcmaResult<JsValue> {
    let mut cur = Some(target);
    for _ in 0..64 {
        let Some(c) = cur else { break };
        if let Some((val, desc)) = vm.heap.get_property_descriptor(c, key, &vm.shapes) {
            return match desc.kind {
                ecmar::PropertyKind::Data => Ok(val),
                ecmar::PropertyKind::Accessor {
                    getter: Some(g), ..
                } => vm.call_value(g, receiver, &[]),
                ecmar::PropertyKind::Accessor { getter: None, .. } => Ok(js_undef()),
            };
        }
        cur = vm.heap.obj(c).and_then(|o| o.proto());
    }
    Ok(js_undef())
}

/// Read an own property from `target` (without walking its prototype), invoking any accessor getter with `receiver`.
pub(crate) fn get_own_property_with_receiver(
    vm: &mut Vm,
    target: Handle,
    key: &str,
    receiver: JsValue,
) -> EcmaResult<Option<JsValue>> {
    if let Some((val, desc)) = vm.heap.get_property_descriptor(target, key, &vm.shapes) {
        let res = match desc.kind {
            ecmar::PropertyKind::Data => val,
            ecmar::PropertyKind::Accessor {
                getter: Some(g), ..
            } => vm.call_value(g, receiver, &[])?,
            ecmar::PropertyKind::Accessor { getter: None, .. } => js_undef(),
        };
        return Ok(Some(res));
    }
    Ok(None)
}

/// Define a read-only, enumerable, configurable data property on `obj`.
pub fn define_readonly_prop(vm: &mut Vm, obj: Handle, name: &str, val: JsValue) -> EcmaResult<()> {
    vm.define_property(obj, name, val, PropertyAttributes::new(false, true, true))
}

/// Define WebIDL `name` and `length` properties (non-writable, non-enumerable, configurable)
/// on a host constructor function.
pub fn define_ctor_meta(vm: &mut Vm, ctor: Handle, name: &str, length: u32) -> EcmaResult<()> {
    let attrs = PropertyAttributes::new(false, false, true);
    let name_val = js_str(vm, name)?;
    vm.define_property(ctor, "name", name_val, attrs)?;
    vm.define_property(ctor, "length", js_num(f64::from(length)), attrs)
}

/// Define `[Symbol.toStringTag]` on `proto` with Web IDL attributes
/// (non-writable, non-enumerable, configurable).
pub fn define_to_string_tag(vm: &mut Vm, proto: Handle, tag: &str) -> EcmaResult<()> {
    let key = crate::js::live_collections::collection_sym_to_string_tag_key(vm).or_else(|| {
        let sym_ctor = vm.get_global("Symbol")?;
        let sym_val = vm.get_property(sym_ctor, "toStringTag").ok()?;
        let h = sym_val.as_handle()?;
        if h.kind() != ecmar::HeapKind::Symbol {
            return None;
        }
        let sym = vm.heap.symbol(h)?;
        Some(format!("\u{0001}__sym_{}", sym.id))
    });
    if let Some(tag_key) = key {
        let tag_val = js_str(vm, tag)?;
        vm.define_property(
            proto,
            &tag_key,
            tag_val,
            PropertyAttributes::new(false, false, true),
        )?;
    }
    Ok(())
}

/// Attach a `this`-receiving host method onto `obj`.
pub fn define_method(vm: &mut Vm, obj: Handle, name: &str, f: HostMethodFn) -> EcmaResult<()> {
    vm.register_host_method(obj, name, f)
}

/// Attach a re-entrancy-safe stateless `this`-receiving method onto `obj`.
pub fn define_stateless_method(
    vm: &mut Vm,
    obj: Handle,
    name: &str,
    f: fn(&mut Vm, JsValue, &[JsValue]) -> EcmaResult<JsValue>,
) -> EcmaResult<()> {
    let val = vm.alloc_stateless_method(f)?;
    set_prop(vm, obj, name, val)
}

/// Attach a re-entrancy-safe host method with GC-traced [`HostData`] onto `obj`.
pub fn define_method_with_data(
    vm: &mut Vm,
    obj: Handle,
    name: &str,
    f: ecmar::HostDataFn,
    data: Box<dyn HostData>,
    length: usize,
) -> EcmaResult<()> {
    let val = vm.alloc_host_fn_with_data(f, data, name, length)?;
    set_prop(vm, obj, name, val)
}

/// Attach a host function (ignoring `this`) onto `obj`.
pub fn define_fn(vm: &mut Vm, obj: Handle, name: &str, f: HostFn) -> EcmaResult<()> {
    let val = vm.alloc_host_fn(f)?;
    set_prop(vm, obj, name, val)
}

/// Define a getter and/or setter accessor property on `obj`.
pub fn define_accessor(
    vm: &mut Vm,
    obj: Handle,
    name: &str,
    getter: Option<HostMethodFn>,
    setter: Option<HostMethodFn>,
) -> EcmaResult<()> {
    let getter_val = getter.map(|f| vm.alloc_host_method(f)).transpose()?;
    let setter_val = setter.map(|f| vm.alloc_host_method(f)).transpose()?;
    vm.define_accessor(
        obj,
        name,
        getter_val,
        setter_val,
        PropertyAttributes::ACCESSOR_DEFAULT,
    )
}

/// Function pointer type for re-entrancy-safe stateless JS methods and accessors.
pub type StatelessMethodFn = fn(&mut Vm, JsValue, &[JsValue]) -> EcmaResult<JsValue>;

/// Define a re-entrancy-safe stateless getter and/or setter accessor property on `obj`.
pub fn define_stateless_accessor(
    vm: &mut Vm,
    obj: Handle,
    name: &str,
    getter: Option<StatelessMethodFn>,
    setter: Option<StatelessMethodFn>,
) -> EcmaResult<()> {
    let getter_val = getter.map(|f| vm.alloc_stateless_method(f)).transpose()?;
    let setter_val = setter.map(|f| vm.alloc_stateless_method(f)).transpose()?;
    vm.define_accessor(
        obj,
        name,
        getter_val,
        setter_val,
        PropertyAttributes::ACCESSOR_DEFAULT,
    )
}

/// Allocate an ordinary object with `proto` and attach opaque [`HostData`].
pub fn install_host_data_object(
    vm: &mut Vm,
    proto: Option<Handle>,
    data: impl HostData,
) -> EcmaResult<Handle> {
    let obj = vm.heap.alloc_object(proto)?;
    vm.set_host_data(obj, Box::new(data))?;
    Ok(obj)
}

fn unwrap_proxy_handle(vm: &Vm, mut val: JsValue) -> Option<Handle> {
    for _ in 0..8 {
        let h = val.as_handle()?;
        if let Some(p) = vm.heap.proxy(h) {
            if p.revoked {
                return None;
            }
            val = p.target;
        } else {
            return Some(h);
        }
    }
    None
}

/// Downcast [`HostData`] attached to `this` when it is an object handle (unwrapping `Proxy` targets).
#[must_use]
pub fn get_this_data<T: HostData + 'static>(vm: &Vm, this: JsValue) -> Option<&T> {
    let handle = unwrap_proxy_handle(vm, this)?;
    vm.host_data::<T>(handle)
}

/// Mutably downcast [`HostData`] attached to `this` when it is an object handle (unwrapping `Proxy` targets).
#[must_use]
pub fn get_this_data_mut<T: HostData + 'static>(vm: &mut Vm, this: JsValue) -> Option<&mut T> {
    let handle = unwrap_proxy_handle(vm, this)?;
    vm.host_data_mut::<T>(handle)
}

/// Return argument `idx` or `undefined` when omitted.
#[must_use]
#[inline]
pub fn arg(args: &[JsValue], idx: usize) -> JsValue {
    args.get(idx).copied().unwrap_or_else(JsValue::undefined)
}

/// Convert argument `idx` to a string, returning an empty string when omitted.
#[must_use]
pub fn arg_str(vm: &Vm, args: &[JsValue], idx: usize) -> String {
    args.get(idx)
        .map(|&v| vm.format_value(v))
        .unwrap_or_default()
}

fn is_js_primitive(val: JsValue) -> bool {
    val.as_handle()
        .is_none_or(|h| matches!(h.kind(), ecmar::HeapKind::String | ecmar::HeapKind::Symbol))
}

fn is_js_symbol(val: JsValue) -> bool {
    val.as_handle()
        .is_some_and(|h| h.kind() == ecmar::HeapKind::Symbol)
}

/// Convert a [`JsValue`] to a DOMString using ECMAScript `ToString` (`ToPrimitive(hint: "string")`).
pub fn to_dom_string(vm: &mut Vm, val: JsValue) -> EcmaResult<String> {
    if is_js_primitive(val) {
        if is_js_symbol(val) {
            return Err(type_error("Cannot convert a Symbol value to a string"));
        }
        return Ok(vm.format_value(val));
    }
    if let Some(sym_ctor) = vm.get_global("Symbol")
        && let Ok(sym_tp) = vm.get_property(sym_ctor, "toPrimitive")
        && !sym_tp.is_undefined()
        && let Some(reflect) = vm.get_global("Reflect")
        && let Ok(get_fn) = vm.get_property(reflect, "get")
        && let Ok(tp_method) = vm.call_value(get_fn, reflect, &[val, sym_tp])
        && !tp_method.is_nullish()
    {
        if !crate::js::iframe_lifecycle::is_callable(tp_method) {
            return Err(type_error("Symbol.toPrimitive is not a function"));
        }
        let hint = js_str(vm, "string")?;
        let res = vm.call_value(tp_method, val, &[hint])?;
        if is_js_primitive(res) {
            if is_js_symbol(res) {
                return Err(type_error("Cannot convert a Symbol value to a string"));
            }
            return Ok(vm.format_value(res));
        }
        return Err(type_error("Cannot convert object to primitive value"));
    }
    for method_name in ["toString", "valueOf"] {
        let method = vm.get_property(val, method_name)?;
        if crate::js::iframe_lifecycle::is_callable(method) {
            let res = vm.call_value(method, val, &[])?;
            if is_js_primitive(res) {
                if is_js_symbol(res) {
                    return Err(type_error("Cannot convert a Symbol value to a string"));
                }
                return Ok(vm.format_value(res));
            }
        }
    }
    Err(type_error("Cannot convert object to primitive value"))
}

/// Convert argument `idx` to `Some(String)`, returning `None` for missing or nullish values.
#[must_use]
pub fn arg_opt_str(vm: &Vm, args: &[JsValue], idx: usize) -> Option<String> {
    let val = *args.get(idx)?;
    (!val.is_nullish()).then(|| vm.format_value(val))
}

/// Convert argument `idx` to `f64`, returning `None` when omitted.
#[must_use]
pub fn arg_f64(vm: &Vm, args: &[JsValue], idx: usize) -> Option<f64> {
    args.get(idx).map(|&v| vm.to_number(v))
}

/// Convert argument `idx` to a boolean using ECMAScript truthiness.
#[must_use]
pub fn arg_bool(vm: &Vm, args: &[JsValue], idx: usize) -> bool {
    args.get(idx).is_some_and(|&v| vm.is_truthy(v))
}

/// Cached `DOMException.prototype` handle stored in VM host state.
#[derive(Debug, Clone, Copy)]
pub struct DomExceptionProto(pub Handle);

/// Populate `.name`, `.message`, and `toString()` on an existing `DOMException` object.
pub fn populate_dom_exception_obj(
    vm: &mut Vm,
    obj: Handle,
    name: &str,
    msg: &str,
) -> EcmaResult<JsValue> {
    let name_val = js_str(vm, name)?;
    let msg_val = js_str(vm, msg)?;
    let code = crate::js::dom_exception::dom_exception_code(name);
    set_prop(vm, obj, "name", name_val)?;
    set_prop(vm, obj, "message", msg_val)?;
    set_prop(vm, obj, "code", js_num(f64::from(code)))?;
    define_method(vm, obj, "toString", Box::new(dom_exception_to_string))?;
    Ok(JsValue::from_handle(obj))
}

/// Build a structured `DOMException`-shaped JS object with `.name`, `.message`, and `toString()`.
pub fn make_dom_exception_obj(vm: &mut Vm, name: &str, msg: &str) -> EcmaResult<JsValue> {
    let proto = vm
        .host_state::<DomExceptionProto>()
        .map(|p| p.0)
        .or_else(|| {
            let ctor = vm.get_global("DOMException")?;
            let p = vm.get_property(ctor, "prototype").ok()?.as_handle()?;
            (p.kind() == ecmar::HeapKind::Object).then_some(p)
        })
        .or_else(|| vm.object_proto());
    let obj = alloc_object_with_proto(vm, proto)?;
    populate_dom_exception_obj(vm, obj, name, msg)
}

fn dom_exception_to_string(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(h) = this.as_handle() else {
        return js_str(vm, "DOMException");
    };
    let name =
        get_prop(vm, h, "name").map_or_else(|_| "DOMException".to_owned(), |v| vm.format_value(v));
    let msg = get_prop(vm, h, "message")
        .map(|v| vm.format_value(v))
        .unwrap_or_default();
    let formatted = match (name.is_empty(), msg.is_empty()) {
        (true, _) => msg,
        (false, true) => name,
        (false, false) => format!("{name}: {msg}"),
    };
    js_str(vm, &formatted)
}

/// Throw a structured `DOMException` object so JS `catch (e)` sees `e.name` and `e.message`.
///
/// Falls back to [`dom_exception`] if allocating the JS object hits OOM.
pub fn throw_dom_exception(vm: &mut Vm, name: &str, msg: &str) -> EcmaError {
    match make_dom_exception_obj(vm, name, msg) {
        Ok(obj) => vm.throw_value(obj),
        Err(_) => dom_exception(name, msg),
    }
}

/// Build a JS `TypeError` object (using the built-in `TypeError` constructor when installed).
pub fn make_type_error_obj(vm: &mut Vm, msg: &str) -> EcmaResult<JsValue> {
    let msg_val = js_str(vm, msg)?;
    if let Some(ctor) = vm.get_global("TypeError")
        && let Ok(obj) = vm.call_value(ctor, js_undef(), &[msg_val])
    {
        return Ok(obj);
    }
    let obj = alloc_object(vm)?;
    populate_dom_exception_obj(vm, obj, "TypeError", msg)
}

/// Build an [`EcmaError`] formatted like a DOMException (`"{name}: {msg}"`).
#[must_use]
pub fn dom_exception(name: &str, msg: &str) -> EcmaError {
    EcmaError::Thrown(format!("{name}: {msg}"))
}

/// Build a `TypeError` [`EcmaError`].
#[must_use]
pub fn type_error(msg: &str) -> EcmaError {
    EcmaError::TypeError(msg.to_owned())
}

/// Build a `RangeError` [`EcmaError`].
#[must_use]
pub fn range_error(msg: &str) -> EcmaError {
    EcmaError::RangeError(msg.to_owned())
}

/// Create an already-fulfilled `Promise` holding `val`.
pub fn make_resolved_promise(vm: &mut Vm, val: JsValue) -> EcmaResult<JsValue> {
    let (promise, resolve, _reject) = make_pending_promise(vm)?;
    let _ = vm.call_value(resolve, JsValue::undefined(), &[val])?;
    Ok(JsValue::from_handle(promise))
}

/// Create an already-rejected `Promise` holding `reason`.
pub fn make_rejected_promise(vm: &mut Vm, reason: JsValue) -> EcmaResult<JsValue> {
    let (promise, _resolve, reject) = make_pending_promise(vm)?;
    let _ = vm.call_value(reject, JsValue::undefined(), &[reason])?;
    Ok(JsValue::from_handle(promise))
}

/// Create a pending `Promise` paired with callable `(resolve, reject)` functions.
pub fn make_pending_promise(vm: &mut Vm) -> EcmaResult<(Handle, JsValue, JsValue)> {
    let ctor = vm
        .get_global("Promise")
        .ok_or_else(|| type_error("Promise constructor is not installed"))?;
    let with_resolvers = vm.get_property(ctor, "withResolvers")?;
    let obj = vm
        .call_value(with_resolvers, ctor, &[])?
        .as_handle()
        .ok_or_else(|| type_error("Promise.withResolvers did not return an object"))?;
    let promise = get_prop(vm, obj, "promise")?
        .as_handle()
        .ok_or_else(|| type_error("Promise.withResolvers returned invalid promise"))?;
    Ok((
        promise,
        get_prop(vm, obj, "resolve")?,
        get_prop(vm, obj, "reject")?,
    ))
}

/// Return the formatted rejection reason if `val` is a rejected `Promise`.
#[must_use]
pub fn rejected_promise_reason(vm: &mut Vm, val: JsValue) -> Option<String> {
    match vm.heap.promise(val.as_handle()?) {
        Some(p) => match p.state {
            PromiseState::Rejected(reason) => {
                if let Some(h) = reason.as_handle()
                    && let Ok(msg_val) = get_prop(vm, h, "message")
                    && !msg_val.is_undefined()
                {
                    let msg = vm.format_value(msg_val);
                    let name = get_prop(vm, h, "name")
                        .ok()
                        .filter(|v| !v.is_undefined())
                        .map(|v| vm.format_value(v));
                    return Some(match name {
                        Some(n) if !n.is_empty() && !msg.is_empty() => format!("{n}: {msg}"),
                        Some(n) if !n.is_empty() => n,
                        _ => msg,
                    });
                }
                Some(vm.format_value(reason))
            }
            PromiseState::Pending | PromiseState::Fulfilled(_) => None,
        },
        None => None,
    }
}

/// Return cooperative fuel for `limits`: unlimited (`u64::MAX`) for page VMs,
/// finite budget otherwise so restricted tests and sandboxes still enforce caps.
fn vm_fuel_for_limits(limits: JsLimits) -> u64 {
    if limits.max_loop_iterations > JsLimits::default().max_loop_iterations {
        u64::MAX
    } else {
        limits.max_loop_iterations
    }
}

/// Construct an `ecmar` [`VmConfig`] from shared [`JsLimits`].
#[must_use]
pub fn make_vm_config(limits: JsLimits) -> VmConfig {
    let is_page_vm = limits.max_loop_iterations > JsLimits::default().max_loop_iterations;
    let max_heap_bytes = if is_page_vm {
        1024 * 1024 * 1024
    } else {
        64 * 1024 * 1024
    };
    let max_jit_code_bytes = if is_page_vm {
        192 * 1024 * 1024
    } else {
        64 * 1024 * 1024
    };
    let max_script_cache_bytes = is_page_vm.then_some(256 * 1024 * 1024);
    VmConfig {
        fuel: vm_fuel_for_limits(limits),
        max_call_depth: limits.max_recursion_depth,
        max_heap_bytes,
        hot_threshold: 4_096,
        jit_loop_free_threshold: 16_384,
        sync_tier2_budget_ns_per_sec: 0,
        max_jit_code_bytes,
        max_script_cache_bytes,
        ..VmConfig::default()
    }
}

/// Attach a `[Symbol.iterator]` method onto `obj` using the realm's live `Symbol.iterator` key.
pub fn define_symbol_iterator(vm: &mut Vm, obj: Handle, f: HostMethodFn) -> EcmaResult<()> {
    let fn_val = vm.alloc_host_method(f)?;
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

pub use super::ecmar_rt_iter::{
    PairIterKind, ValueIterKind, build_pair_iterator, build_value_iterator,
};

/// GC-traced [`HostData`] holding a single JS [`Handle`] for `alloc_host_fn_with_data`.
pub(crate) struct HandleHostData(pub(crate) Handle);

impl ecmar::HostData for HandleHostData {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        visitor(JsValue::from_handle(self.0));
    }
}

/// Update fuel and call-depth limits on an existing `ecmar` [`Vm`].
pub fn configure_vm_limits(vm: &mut Vm, limits: JsLimits) {
    vm.fuel = vm_fuel_for_limits(limits);
    vm.max_call_depth = limits.max_recursion_depth;
}

#[cfg(test)]
mod tests {
    use super::*;
    use ecmar::Realm;

    #[derive(Debug, PartialEq, Eq)]
    struct CounterState {
        count: u32,
    }

    #[test]
    fn vm_host_state_stores_and_mutates_typed_state() {
        let mut realm = Realm::new().unwrap();
        set_vm_data(realm.vm_mut(), CounterState { count: 7 });
        assert_eq!(
            get_vm_data::<CounterState>(realm.vm()),
            Some(&CounterState { count: 7 })
        );

        let state = get_vm_data_mut::<CounterState>(realm.vm_mut()).unwrap();
        state.count = 42;
        assert_eq!(
            get_vm_data::<CounterState>(realm.vm()),
            Some(&CounterState { count: 42 })
        );
    }

    #[test]
    fn wrapper_cache_survives_collect_garbage_and_evicts() {
        let mut realm = Realm::new().unwrap();
        let wrapper = alloc_object(realm.vm_mut()).unwrap();
        let tag = js_str(realm.vm_mut(), "kept-alive").unwrap();
        set_prop(realm.vm_mut(), wrapper, "tag", tag).unwrap();

        let key_keep = (Some(1), 10, 2);
        let key_drop = (Some(2), 20, 1);
        cache_wrapper(realm.vm_mut(), key_keep, wrapper).unwrap();
        let other = alloc_object(realm.vm_mut()).unwrap();
        cache_wrapper(realm.vm_mut(), key_drop, other).unwrap();

        let _ = realm.collect_garbage();

        let live = get_cached_wrapper(realm.vm(), key_keep).unwrap();
        let read_back = realm
            .vm()
            .heap
            .get_own_property(live, "tag", realm.shapes());
        assert_eq!(
            read_back.map(|v| realm.format_value(v)),
            Some("kept-alive".to_owned())
        );

        evict_wrappers(realm.vm_mut(), Some(2), &[(20, 1)]);
        assert!(get_cached_wrapper(realm.vm(), key_keep).is_some());
        assert!(get_cached_wrapper(realm.vm(), key_drop).is_none());
    }

    #[test]
    fn wrapper_cache_tracks_main_child_overflow_and_clear() {
        let mut realm = Realm::new().unwrap();
        let h1 = alloc_object(realm.vm_mut()).unwrap();
        let h2 = alloc_object(realm.vm_mut()).unwrap();
        let h3 = alloc_object(realm.vm_mut()).unwrap();
        let h4 = alloc_object(realm.vm_mut()).unwrap();

        let mut cache = EcmarWrapperCache::new();
        assert!(cache.is_empty());

        cache.insert((None, 3, 1), h1);
        cache.insert((None, 3, 2), h2);
        assert_eq!(cache.len(), 1);
        assert_eq!(cache.get(&(None, 3, 1)), None);
        assert_eq!(cache.get(&(None, 3, 2)), Some(h2));

        cache.insert((Some(7), 5, 4), h3);
        let overflow_key = (None, MAX_ELEMENT_WRAPPERS as u32 + 12, 9);
        cache.insert(overflow_key, h4);
        assert_eq!(cache.len(), 3);
        assert_eq!(cache.get(&(Some(7), 5, 4)), Some(h3));
        assert_eq!(cache.get(&overflow_key), Some(h4));

        cache.evict(|&(doc_id, _, _)| doc_id == Some(7));
        assert_eq!(cache.len(), 2);
        assert!(cache.child_docs.is_empty());

        assert_eq!(cache.remove(&overflow_key), Some(h4));
        assert_eq!(cache.len(), 1);

        cache.clear();
        assert!(cache.is_empty());
        assert_eq!(cache.len(), 0);
    }

    #[test]
    fn page_vm_completes_heavy_loop_beyond_default_fuel() {
        let limits = JsLimits::benchmark();
        let mut realm = Realm::with_config(make_vm_config(limits)).unwrap();
        assert!(realm.fuel() > JsLimits::benchmark().max_loop_iterations);
        let result = realm
            .eval("let sum = 0; for (let i = 0; i < 200000; i++) { sum += 1; } sum;")
            .expect("page VM should not exhaust fuel on normal heavy work");
        assert_eq!(realm.format_value(result), "200000");
    }

    #[test]
    fn page_vm_watchdog_stops_infinite_loop_with_unlimited_fuel() {
        let limits = JsLimits {
            hard_turn_ceiling_ms: 100,
            ..JsLimits::benchmark()
        };
        let mut realm = Realm::with_config(make_vm_config(limits)).unwrap();
        assert!(realm.fuel() > JsLimits::benchmark().max_loop_iterations);
        let start = std::time::Instant::now();
        let err = crate::js::stop_timer::with_turn_stop(realm.vm_mut(), limits, |vm| {
            vm.eval_source("while (true) {}")
        })
        .expect_err("stop signal must abort infinite loop");
        assert!(
            matches!(err, ecmar::EcmaError::Timeout),
            "expected Timeout, got {err:?}"
        );
        assert!(
            start.elapsed() < std::time::Duration::from_secs(2),
            "stop signal took too long: {:?}",
            start.elapsed()
        );
    }
}
