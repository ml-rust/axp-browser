//! Shared `ecmar` embedding helpers: VM host state, GC-traced wrapper cache,
//! object/property/argument utilities, and Promise helpers.

#![allow(dead_code)]

use std::any::Any;
use std::cell::Cell;
use std::collections::HashMap;

use ecmar::heap::{HeapObject, PromiseState};
use ecmar::{
    EcmaError, EcmaResult, Handle, HostData, HostFn, HostMethodFn, JsValue, PropertyAttributes, Vm,
    VmConfig,
};

use crate::js::backend::{JsLimits, WatchdogTimer};

/// Global binding name holding the GC-rooted [`EcmarWrapperCache`] object.
pub const WRAPPER_CACHE_GLOBAL: &str = "__axp_wrapper_cache";

/// Key identifying a cached JS wrapper object: `(doc_id, slot_index, generation)`.
pub type WrapperCacheKey = (Option<u32>, u32, u32);

/// Maximum number of entries retained in [`EcmarWrapperCache`].
pub const MAX_ELEMENT_WRAPPERS: usize = 65_536;

/// Rooted handle pointing at the VM's [`EcmarWrapperCache`] object.
#[derive(Debug, Clone, Copy)]
struct WrapperCacheRoot(Handle);

/// GC-traced cache mapping DOM wrapper keys to live `ecmar` object handles.
///
/// Every cached [`Handle`] is visited during [`HostData::trace`] so mark-sweep GC
/// keeps wrapper objects and their attached user properties alive.
#[derive(Default)]
pub struct EcmarWrapperCache {
    entries: HashMap<WrapperCacheKey, Handle>,
}

impl EcmarWrapperCache {
    /// Create an empty wrapper cache.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Look up a cached wrapper handle by key.
    #[must_use]
    pub fn get(&self, key: &WrapperCacheKey) -> Option<Handle> {
        self.entries.get(key).copied()
    }

    /// Store or overwrite a cached wrapper handle.
    pub fn insert(&mut self, key: WrapperCacheKey, handle: Handle) {
        self.entries.insert(key, handle);
    }

    /// Remove all cached wrappers whose key satisfies `predicate`.
    pub fn evict<F>(&mut self, mut predicate: F)
    where
        F: FnMut(&WrapperCacheKey) -> bool,
    {
        self.entries.retain(|key, _| !predicate(key));
    }

    /// Return the number of cached wrapper entries.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Return `true` when the cache contains no entries.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

impl HostData for EcmarWrapperCache {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for handle in self.entries.values() {
            visitor(JsValue::from_handle(*handle));
        }
    }
}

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

/// Ensure the VM owns a GC-rooted [`EcmarWrapperCache`] handle and return it.
pub fn ensure_wrapper_cache(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = vm.host_state::<WrapperCacheRoot>() {
        return Ok(root.0);
    }
    let holder = vm.heap.alloc_object(None)?;
    vm.set_host_data(holder, Box::new(EcmarWrapperCache::new()))?;
    vm.set_global(WRAPPER_CACHE_GLOBAL, JsValue::from_handle(holder));
    vm.set_host_state(WrapperCacheRoot(holder));
    Ok(holder)
}

/// Return a cached wrapper handle for `key`, if present.
#[must_use]
pub fn get_cached_wrapper(vm: &Vm, key: WrapperCacheKey) -> Option<Handle> {
    let root = vm.host_state::<WrapperCacheRoot>()?;
    vm.host_data::<EcmarWrapperCache>(root.0)?.get(&key)
}

/// Insert or overwrite a wrapper handle for `key` in the VM's wrapper cache.
pub fn cache_wrapper(vm: &mut Vm, key: WrapperCacheKey, wrapper: Handle) -> EcmaResult<()> {
    let root = ensure_wrapper_cache(vm)?;
    if let Some(cache) = vm.host_data_mut::<EcmarWrapperCache>(root) {
        if cache.len() >= MAX_ELEMENT_WRAPPERS && !cache.entries.contains_key(&key) {
            return Ok(());
        }
        cache.insert(key, wrapper);
        return Ok(());
    }
    let mut cache = EcmarWrapperCache::new();
    cache.insert(key, wrapper);
    vm.set_host_data(root, Box::new(cache))
}

/// Remove cached wrappers matching `predicate`.
pub fn evict_wrappers_where<F>(vm: &mut Vm, predicate: F)
where
    F: FnMut(&WrapperCacheKey) -> bool,
{
    let Some(root) = vm.host_state::<WrapperCacheRoot>().copied() else {
        return;
    };
    if let Some(cache) = vm.host_data_mut::<EcmarWrapperCache>(root.0) {
        cache.evict(predicate);
    }
}

/// Remove cached wrappers for removed `(slot, generation)` pairs belonging to `doc_id`.
pub fn evict_wrappers(vm: &mut Vm, doc_id: Option<u32>, nodes: &[(u32, u32)]) {
    let Some(root) = vm.host_state::<WrapperCacheRoot>().copied() else {
        return;
    };
    if let Some(cache) = vm.host_data_mut::<EcmarWrapperCache>(root.0) {
        for &(slot, generation) in nodes {
            cache.entries.remove(&(doc_id, slot, generation));
        }
    }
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

/// Define a read-only, enumerable, configurable data property on `obj`.
pub fn define_readonly_prop(vm: &mut Vm, obj: Handle, name: &str, val: JsValue) -> EcmaResult<()> {
    vm.define_property(obj, name, val, PropertyAttributes::new(false, true, true))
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
    let getter_val = match getter {
        Some(f) => Some(vm.alloc_host_method(f)?),
        None => None,
    };
    let setter_val = match setter {
        Some(f) => Some(vm.alloc_host_method(f)?),
        None => None,
    };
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
    let getter_val = match getter {
        Some(f) => Some(vm.alloc_stateless_method(f)?),
        None => None,
    };
    let setter_val = match setter {
        Some(f) => Some(vm.alloc_stateless_method(f)?),
        None => None,
    };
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
        if let Some(ecmar::heap::HeapObject::Proxy(p)) = vm.heap.get(h) {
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
        .copied()
        .map(|val| vm.format_value(val))
        .unwrap_or_default()
}

/// Convert argument `idx` to `Some(String)`, returning `None` for missing or nullish values.
#[must_use]
pub fn arg_opt_str(vm: &Vm, args: &[JsValue], idx: usize) -> Option<String> {
    let val = args.get(idx).copied()?;
    if val.is_nullish() {
        return None;
    }
    Some(vm.format_value(val))
}

/// Convert argument `idx` to `f64`, returning `None` when omitted.
#[must_use]
pub fn arg_f64(vm: &Vm, args: &[JsValue], idx: usize) -> Option<f64> {
    let val = args.get(idx).copied()?;
    Some(vm.to_number(val))
}

/// Convert argument `idx` to a boolean using ECMAScript truthiness.
#[must_use]
pub fn arg_bool(vm: &Vm, args: &[JsValue], idx: usize) -> bool {
    args.get(idx).copied().is_some_and(|val| vm.is_truthy(val))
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
    set_prop(vm, obj, "name", name_val)?;
    set_prop(vm, obj, "message", msg_val)?;
    define_method(vm, obj, "toString", Box::new(dom_exception_to_string))?;
    Ok(JsValue::from_handle(obj))
}

/// Build a structured `DOMException`-shaped JS object with `.name`, `.message`, and `toString()`.
pub fn make_dom_exception_obj(vm: &mut Vm, name: &str, msg: &str) -> EcmaResult<JsValue> {
    let proto = vm
        .host_state::<DomExceptionProto>()
        .map(|p| p.0)
        .or_else(|| {
            vm.get_global("DOMException")
                .and_then(|v| vm.get_property(v, "prototype").ok())
                .and_then(|p| p.as_handle())
                .filter(|h| h.kind() == ecmar::HeapKind::Object)
        })
        .or_else(|| vm.object_proto());
    let obj = alloc_object_with_proto(vm, proto)?;
    populate_dom_exception_obj(vm, obj, name, msg)
}

fn dom_exception_to_string(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(h) = this.as_handle() else {
        return js_str(vm, "DOMException");
    };
    let name = get_prop(vm, h, "name")
        .map(|v| vm.format_value(v))
        .unwrap_or_else(|_| "DOMException".to_owned());
    let msg = get_prop(vm, h, "message")
        .map(|v| vm.format_value(v))
        .unwrap_or_default();
    let formatted = if name.is_empty() {
        msg
    } else if msg.is_empty() {
        name
    } else {
        format!("{name}: {msg}")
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
    let name_val = js_str(vm, "TypeError")?;
    set_prop(vm, obj, "name", name_val)?;
    set_prop(vm, obj, "message", msg_val)?;
    define_method(vm, obj, "toString", Box::new(dom_exception_to_string))?;
    Ok(JsValue::from_handle(obj))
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
    let promise_ctor = vm
        .get_global("Promise")
        .ok_or_else(|| type_error("Promise constructor is not installed"))?;
    let with_resolvers = vm.get_property(promise_ctor, "withResolvers")?;
    let pair = vm.call_value(with_resolvers, promise_ctor, &[])?;
    let pair_obj = pair
        .as_handle()
        .ok_or_else(|| type_error("Promise.withResolvers did not return an object"))?;
    let promise_val = get_prop(vm, pair_obj, "promise")?;
    let promise = promise_val
        .as_handle()
        .ok_or_else(|| type_error("Promise.withResolvers returned invalid promise"))?;
    let resolve = get_prop(vm, pair_obj, "resolve")?;
    let reject = get_prop(vm, pair_obj, "reject")?;
    Ok((promise, resolve, reject))
}

/// Return the formatted rejection reason if `val` is a rejected `Promise`.
#[must_use]
pub fn rejected_promise_reason(vm: &Vm, val: JsValue) -> Option<String> {
    let handle = val.as_handle()?;
    match vm.heap.get(handle) {
        Some(HeapObject::Promise(p)) => match p.state {
            PromiseState::Rejected(reason) => Some(vm.format_value(reason)),
            PromiseState::Pending | PromiseState::Fulfilled(_) => None,
        },
        _ => None,
    }
}

/// Construct an `ecmar` [`VmConfig`] from shared [`JsLimits`] and an optional [`WatchdogTimer`].
#[must_use]
pub fn make_vm_config(limits: JsLimits, watchdog: Option<WatchdogTimer>) -> VmConfig {
    let watchdog_fn =
        watchdog.map(|timer| -> Box<dyn Fn() -> bool> { Box::new(move || timer.check().is_err()) });
    let max_heap_bytes = if limits.max_loop_iterations > JsLimits::default().max_loop_iterations {
        1024 * 1024 * 1024
    } else {
        64 * 1024 * 1024
    };
    VmConfig {
        fuel: limits.max_loop_iterations,
        max_call_depth: limits.max_recursion_depth,
        max_heap_bytes,
        hot_threshold: u32::MAX,
        watchdog: watchdog_fn,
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

/// Projection mode for key/value pair iterators (`entries`, `keys`, `values`).
#[derive(Clone, Copy)]
pub enum PairIterKind {
    /// Yield `[key, value]` arrays.
    Entries,
    /// Yield `key` strings.
    Keys,
    /// Yield `value` strings.
    Values,
}

struct PairIterState {
    items: Vec<(String, String)>,
    index: Cell<usize>,
    kind: PairIterKind,
}

impl HostData for PairIterState {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

/// Projection mode for ordered value iterators (`DOMTokenList`, etc.).
#[derive(Clone, Copy)]
pub enum ValueIterKind {
    /// Yield `[index, value]` arrays.
    Entries,
    /// Yield numeric indices.
    Keys,
    /// Yield `value` strings.
    Values,
}

struct ValueIterState {
    items: Vec<String>,
    index: Cell<usize>,
    kind: ValueIterKind,
}

impl HostData for ValueIterState {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

fn iter_return_this(_vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    Ok(this)
}

fn make_iter_result(vm: &mut Vm, value: JsValue, done: bool) -> EcmaResult<JsValue> {
    let next_obj = alloc_object(vm)?;
    set_prop(vm, next_obj, "value", value)?;
    set_prop(vm, next_obj, "done", js_bool(done))?;
    Ok(JsValue::from_handle(next_obj))
}

/// Build an iterable iterator object (`next()` and `[Symbol.iterator]()`) over string pairs.
pub fn build_pair_iterator(
    vm: &mut Vm,
    items: Vec<(String, String)>,
    kind: PairIterKind,
) -> EcmaResult<JsValue> {
    let state = PairIterState {
        items,
        index: Cell::new(0),
        kind,
    };
    let obj = install_host_data_object(vm, vm.object_proto(), state)?;
    define_method(vm, obj, "next", Box::new(pair_iter_next))?;
    define_symbol_iterator(vm, obj, Box::new(iter_return_this))?;
    Ok(JsValue::from_handle(obj))
}

fn pair_iter_next(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let (kind, pair) = {
        let state = get_this_data::<PairIterState>(vm, this)
            .ok_or_else(|| type_error("invalid iterator receiver"))?;
        let idx = state.index.get();
        if idx >= state.items.len() {
            (state.kind, None)
        } else {
            state.index.set(idx + 1);
            (state.kind, Some(state.items[idx].clone()))
        }
    };
    let Some((k, v)) = pair else {
        return make_iter_result(vm, js_undef(), true);
    };
    let val = match kind {
        PairIterKind::Entries => {
            let k_js = js_str(vm, &k)?;
            let v_js = js_str(vm, &v)?;
            JsValue::from_handle(alloc_array(vm, vec![k_js, v_js])?)
        }
        PairIterKind::Keys => js_str(vm, &k)?,
        PairIterKind::Values => js_str(vm, &v)?,
    };
    make_iter_result(vm, val, false)
}

/// Build an iterable iterator object (`next()` and `[Symbol.iterator]()`) over ordered strings.
pub fn build_value_iterator(
    vm: &mut Vm,
    items: Vec<String>,
    kind: ValueIterKind,
) -> EcmaResult<JsValue> {
    let state = ValueIterState {
        items,
        index: Cell::new(0),
        kind,
    };
    let obj = install_host_data_object(vm, vm.object_proto(), state)?;
    define_method(vm, obj, "next", Box::new(value_iter_next))?;
    define_symbol_iterator(vm, obj, Box::new(iter_return_this))?;
    Ok(JsValue::from_handle(obj))
}

fn value_iter_next(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let (kind, entry) = {
        let state = get_this_data::<ValueIterState>(vm, this)
            .ok_or_else(|| type_error("invalid iterator receiver"))?;
        let idx = state.index.get();
        if idx >= state.items.len() {
            (state.kind, None)
        } else {
            state.index.set(idx + 1);
            (state.kind, Some((idx, state.items[idx].clone())))
        }
    };
    let Some((idx, v)) = entry else {
        return make_iter_result(vm, js_undef(), true);
    };
    let val = match kind {
        ValueIterKind::Entries => {
            let v_js = js_str(vm, &v)?;
            JsValue::from_handle(alloc_array(vm, vec![js_num(idx as f64), v_js])?)
        }
        ValueIterKind::Keys => js_num(idx as f64),
        ValueIterKind::Values => js_str(vm, &v)?,
    };
    make_iter_result(vm, val, false)
}

/// Update fuel and call-depth limits on an existing `ecmar` [`Vm`].
pub fn configure_vm_limits(vm: &mut Vm, limits: JsLimits) {
    vm.fuel = limits.max_loop_iterations;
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
}
