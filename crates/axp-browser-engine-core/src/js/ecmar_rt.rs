//! Shared `ecmar` embedding helpers: VM host state, GC-traced wrapper cache,
//! object/property/argument utilities, and Promise helpers.

#![allow(dead_code)]

use std::any::Any;
use std::cell::Cell;
use std::collections::HashMap;

use ecmar::heap::PromiseState;
use ecmar::{
    EcmaError, EcmaResult, Handle, HostData, HostFn, HostMethodFn, JsValue, PropertyAttributes, Vm,
    VmConfig,
};

use crate::js::backend::{JsLimits, WatchdogTimer};

/// Key identifying a cached JS wrapper object: `(doc_id, slot_index, generation)`.
pub type WrapperCacheKey = (Option<u32>, u32, u32);

/// Maximum number of entries retained in [`EcmarWrapperCache`].
pub const MAX_ELEMENT_WRAPPERS: usize = 65_536;

/// Rooted handle pointing at the VM's [`EcmarWrapperCache`] object.
#[derive(Debug, Clone, Copy)]
struct WrapperCacheRoot(Handle);

type SlotTable = Vec<Option<(u32, Handle)>>;

/// GC-traced cache mapping DOM wrapper keys to live `ecmar` object handles.
///
/// Every cached [`Handle`] is visited during [`HostData::trace`] so mark-sweep GC
/// keeps wrapper objects and their attached user properties alive.
#[derive(Default)]
pub struct EcmarWrapperCache {
    main_slots: SlotTable,
    child_docs: Vec<(u32, SlotTable)>,
    overflow: HashMap<WrapperCacheKey, Handle>,
    len: usize,
}

fn slot_evict(
    slots: &mut [Option<(u32, Handle)>],
    doc_id: Option<u32>,
    pred: &mut dyn FnMut(&WrapperCacheKey) -> bool,
) -> (usize, bool) {
    let (mut removed, mut live) = (0usize, false);
    for (idx, entry) in slots.iter_mut().enumerate() {
        let Some((g, _)) = *entry else { continue };
        if pred(&(doc_id, idx as u32, g)) {
            *entry = None;
            removed += 1;
        } else {
            live = true;
        }
    }
    (removed, live)
}

impl EcmarWrapperCache {
    /// Create an empty wrapper cache.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn doc_slots_mut(
        &mut self,
        doc_id: Option<u32>,
        create: bool,
    ) -> Option<&mut Vec<Option<(u32, Handle)>>> {
        let Some(id) = doc_id else {
            return Some(&mut self.main_slots);
        };
        if let Some(pos) = self.child_docs.iter().position(|(d, _)| *d == id) {
            return Some(&mut self.child_docs[pos].1);
        }
        if !create {
            return None;
        }
        self.child_docs.push((id, Vec::new()));
        self.child_docs.last_mut().map(|(_, s)| s)
    }

    /// Look up a cached wrapper handle by key.
    #[must_use]
    pub fn get(&self, key: &WrapperCacheKey) -> Option<Handle> {
        let &(doc_id, slot, generation) = key;
        if (slot as usize) >= MAX_ELEMENT_WRAPPERS {
            return self.overflow.get(key).copied();
        }
        let slots = match doc_id {
            None => &self.main_slots,
            Some(id) => &self.child_docs.iter().find(|(d, _)| *d == id)?.1,
        };
        let (g, h) = slots.get(slot as usize)?.as_ref()?;
        (*g == generation).then_some(*h)
    }

    /// Store or overwrite a cached wrapper handle.
    pub fn insert(&mut self, key: WrapperCacheKey, handle: Handle) {
        let (doc_id, slot, generation) = key;
        let idx = slot as usize;
        if idx >= MAX_ELEMENT_WRAPPERS {
            self.len += usize::from(self.overflow.insert(key, handle).is_none());
            return;
        }
        let Some(slots) = self.doc_slots_mut(doc_id, true) else {
            return;
        };
        if idx >= slots.len() {
            slots.resize(idx + 1, None);
        }
        let added = if let Some(entry) = slots.get_mut(idx) {
            let is_new = usize::from(entry.is_none());
            *entry = Some((generation, handle));
            is_new
        } else {
            0
        };
        self.len += added;
    }

    /// Remove a cached wrapper handle by exact key.
    pub fn remove(&mut self, key: &WrapperCacheKey) -> Option<Handle> {
        let &(doc_id, slot, generation) = key;
        if (slot as usize) >= MAX_ELEMENT_WRAPPERS {
            return self.overflow.remove(key).inspect(|_| self.len -= 1);
        }
        let entry = self.doc_slots_mut(doc_id, false)?.get_mut(slot as usize)?;
        let (_, h) = entry.take_if(|(g, _)| *g == generation)?;
        self.len -= 1;
        Some(h)
    }

    /// Remove all cached wrappers whose key satisfies `predicate`.
    pub fn evict<F>(&mut self, mut predicate: F)
    where
        F: FnMut(&WrapperCacheKey) -> bool,
    {
        self.len -= slot_evict(&mut self.main_slots, None, &mut predicate).0;
        let len = &mut self.len;
        self.child_docs.retain_mut(|(id, slots)| {
            let (removed, live) = slot_evict(slots, Some(*id), &mut predicate);
            *len -= removed;
            live
        });
        self.overflow.retain(|k, _| {
            let drop = predicate(k);
            *len -= usize::from(drop);
            !drop
        });
    }

    /// Remove all entries from the cache.
    pub fn clear(&mut self) {
        self.main_slots.clear();
        self.child_docs.clear();
        self.overflow.clear();
        self.len = 0;
    }

    /// Return the number of cached wrapper entries.
    #[must_use]
    pub fn len(&self) -> usize {
        self.len
    }

    /// Return `true` when the cache contains no entries.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len == 0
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
        let child = self.child_docs.iter().flat_map(|(_, s)| s.iter().flatten());
        for (_, h) in self.main_slots.iter().flatten().chain(child) {
            visitor(JsValue::from_handle(*h));
        }
        for &h in self.overflow.values() {
            visitor(JsValue::from_handle(h));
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

pub(crate) use crate::js::internal_roots::pin_internal_gc_root;

/// Ensure the VM owns a GC-rooted [`EcmarWrapperCache`] handle and return it.
pub fn ensure_wrapper_cache(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = vm.host_state::<WrapperCacheRoot>() {
        return Ok(root.0);
    }
    let holder = vm.heap.alloc_object(None)?;
    vm.set_host_data(holder, Box::new(EcmarWrapperCache::new()))?;
    pin_internal_gc_root(vm, holder);
    vm.set_host_state(WrapperCacheRoot(holder));
    Ok(holder)
}

/// Return a cached wrapper handle for `key`, if present.
#[must_use]
pub fn get_cached_wrapper(vm: &Vm, key: WrapperCacheKey) -> Option<Handle> {
    let root = vm.host_state::<WrapperCacheRoot>()?;
    vm.host_data::<EcmarWrapperCache>(root.0)?.get(&key)
}

/// Return `true` when `(doc_id, slot, generation)` has a cached JS wrapper.
#[must_use]
pub(crate) fn has_cached_wrapper(vm: &Vm, doc_id: Option<u32>, slot: u32, generation: u32) -> bool {
    get_cached_wrapper(vm, (doc_id, slot, generation)).is_some()
}

/// Insert or overwrite a wrapper handle for `key` in the VM's wrapper cache.
pub fn cache_wrapper(vm: &mut Vm, key: WrapperCacheKey, wrapper: Handle) -> EcmaResult<()> {
    let root = ensure_wrapper_cache(vm)?;
    if let Some(cache) = vm.host_data_mut::<EcmarWrapperCache>(root) {
        if cache.len() >= MAX_ELEMENT_WRAPPERS && cache.get(&key).is_none() {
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
            cache.remove(&(doc_id, slot, generation));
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
pub fn rejected_promise_reason(vm: &Vm, val: JsValue) -> Option<String> {
    match vm.heap.promise(val.as_handle()?) {
        Some(p) => match p.state {
            PromiseState::Rejected(reason) => Some(vm.format_value(reason)),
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

/// Construct an `ecmar` [`VmConfig`] from shared [`JsLimits`] and an optional [`WatchdogTimer`].
#[must_use]
pub fn make_vm_config(limits: JsLimits, watchdog: Option<WatchdogTimer>) -> VmConfig {
    let watchdog_fn =
        watchdog.map(|timer| -> Box<dyn Fn() -> bool> { Box::new(move || timer.check().is_err()) });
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
        watchdog: watchdog_fn,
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

struct IterState<T> {
    items: Vec<T>,
    index: Cell<usize>,
    kind: u8,
}

impl<T: 'static> HostData for IterState<T> {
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

fn iter_next_item<T: Clone + 'static>(
    vm: &mut Vm,
    this: JsValue,
) -> EcmaResult<(u8, Option<(usize, T)>)> {
    let state = get_this_data::<IterState<T>>(vm, this)
        .ok_or_else(|| type_error("invalid iterator receiver"))?;
    let idx = state.index.get();
    if idx >= state.items.len() {
        return Ok((state.kind, None));
    }
    state.index.set(idx + 1);
    Ok((state.kind, Some((idx, state.items[idx].clone()))))
}

fn build_iterator<T: Clone + 'static>(
    vm: &mut Vm,
    items: Vec<T>,
    kind: u8,
    next: HostMethodFn,
) -> EcmaResult<JsValue> {
    let state = IterState {
        items,
        index: Cell::new(0),
        kind,
    };
    let obj = install_host_data_object(vm, vm.object_proto(), state)?;
    define_method(vm, obj, "next", next)?;
    define_symbol_iterator(vm, obj, Box::new(iter_return_this))?;
    Ok(JsValue::from_handle(obj))
}

/// Build an iterable iterator object (`next()` and `[Symbol.iterator]()`) over string pairs.
pub fn build_pair_iterator(
    vm: &mut Vm,
    items: Vec<(String, String)>,
    kind: PairIterKind,
) -> EcmaResult<JsValue> {
    build_iterator(vm, items, kind as u8, Box::new(pair_iter_next))
}

fn pair_iter_next(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let (kind, pair) = iter_next_item::<(String, String)>(vm, this)?;
    let Some((_, (k, v))) = pair else {
        return make_iter_result(vm, js_undef(), true);
    };
    let val = match kind {
        0 => {
            let k_js = js_str(vm, &k)?;
            let v_js = js_str(vm, &v)?;
            JsValue::from_handle(alloc_array(vm, vec![k_js, v_js])?)
        }
        1 => js_str(vm, &k)?,
        _ => js_str(vm, &v)?,
    };
    make_iter_result(vm, val, false)
}

/// Build an iterable iterator object (`next()` and `[Symbol.iterator]()`) over ordered strings.
pub fn build_value_iterator(
    vm: &mut Vm,
    items: Vec<String>,
    kind: ValueIterKind,
) -> EcmaResult<JsValue> {
    build_iterator(vm, items, kind as u8, Box::new(value_iter_next))
}

fn value_iter_next(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let (kind, entry) = iter_next_item::<String>(vm, this)?;
    let Some((idx, v)) = entry else {
        return make_iter_result(vm, js_undef(), true);
    };
    let val = match kind {
        0 => {
            let v_js = js_str(vm, &v)?;
            JsValue::from_handle(alloc_array(vm, vec![js_num(idx as f64), v_js])?)
        }
        1 => js_num(idx as f64),
        _ => js_str(vm, &v)?,
    };
    make_iter_result(vm, val, false)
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
        let watchdog = WatchdogTimer::new(limits);
        let mut realm = Realm::with_config(make_vm_config(limits, Some(watchdog))).unwrap();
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
        let watchdog = WatchdogTimer::new(limits);
        let mut realm = Realm::with_config(make_vm_config(limits, Some(watchdog))).unwrap();
        assert!(realm.fuel() > JsLimits::benchmark().max_loop_iterations);
        let start = std::time::Instant::now();
        let err = realm
            .eval("while (true) {}")
            .expect_err("watchdog must abort infinite loop");
        assert!(
            matches!(err, ecmar::EcmaError::Timeout),
            "expected Timeout, got {err:?}"
        );
        assert!(
            start.elapsed() < std::time::Duration::from_secs(2),
            "watchdog took too long: {:?}",
            start.elapsed()
        );
    }
}
