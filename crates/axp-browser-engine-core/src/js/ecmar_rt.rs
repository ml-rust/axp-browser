//! Shared `ecmar` embedding helpers: VM host bag, GC-traced wrapper cache, and value utilities.

#![allow(dead_code)]

use std::any::{Any, TypeId};
use std::collections::HashMap;

use ecmar::{
    EcmaError, EcmaResult, Handle, HostData, HostMethodFn, JsValue, PropertyAttributes, Realm, Vm,
    VmConfig,
};

use crate::js::backend::{JsLimits, WatchdogTimer};

/// Global binding name holding the constructor whose `.prototype` stores [`VmHostBag`].
pub const VM_BAG_GLOBAL: &str = "__axp_vm_bag";

/// Key identifying a cached JS wrapper object: `(frame_or_doc_id, generation, slot_index)`.
pub type WrapperCacheKey = (Option<u32>, u32, u32);

/// Opaque type-indexed host state bag stored on a GC-rooted object in the realm.
#[derive(Default)]
pub struct VmHostBag {
    entries: HashMap<TypeId, Box<dyn Any>>,
}

impl VmHostBag {
    /// Create an empty host bag.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Insert or replace typed host state keyed by [`TypeId`].
    pub fn insert<T: 'static>(&mut self, value: T) {
        self.entries.insert(TypeId::of::<T>(), Box::new(value));
    }

    /// Return a shared reference to typed host state if present.
    #[must_use]
    pub fn get<T: 'static>(&self) -> Option<&T> {
        self.entries
            .get(&TypeId::of::<T>())
            .and_then(|boxed| boxed.downcast_ref::<T>())
    }

    /// Return a mutable reference to typed host state if present.
    #[must_use]
    pub fn get_mut<T: 'static>(&mut self) -> Option<&mut T> {
        self.entries
            .get_mut(&TypeId::of::<T>())
            .and_then(|boxed| boxed.downcast_mut::<T>())
    }
}

impl HostData for VmHostBag {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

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

/// Return the GC-rooted handle storing [`VmHostBag`], creating it if absent.
///
/// The bag is attached to `__axp_vm_bag.prototype`, which `ecmar` keeps rooted
/// via the constructor entry stored in the VM native table.
pub fn ensure_vm_bag(realm: &mut Realm) -> EcmaResult<Handle> {
    let existing = realm.eval(&format!(
        "typeof {VM_BAG_GLOBAL} === 'function' ? {VM_BAG_GLOBAL}.prototype : undefined"
    ))?;
    if let Some(handle) = existing.as_handle() {
        if realm.host_data::<VmHostBag>(handle).is_some() {
            return Ok(handle);
        }
        realm.set_host_data(handle, Box::new(VmHostBag::new()))?;
        return Ok(handle);
    }
    let handle =
        realm.register_constructor(VM_BAG_GLOBAL, Box::new(|_, _, _| Ok(JsValue::undefined())))?;
    realm.set_host_data(handle, Box::new(VmHostBag::new()))?;
    Ok(handle)
}

/// Insert or replace typed host state inside the realm's [`VmHostBag`].
pub fn set_vm_data<T: 'static>(vm: &mut Vm, bag: Handle, data: T) -> EcmaResult<()> {
    let Some(host_bag) = vm.host_data_mut::<VmHostBag>(bag) else {
        return Err(EcmaError::TypeError(
            "VmHostBag is not attached to handle".into(),
        ));
    };
    host_bag.insert(data);
    Ok(())
}

/// Read typed host state from the realm's [`VmHostBag`].
#[must_use]
pub fn get_vm_data<T: 'static>(vm: &Vm, bag: Handle) -> Option<&T> {
    vm.host_data::<VmHostBag>(bag)?.get::<T>()
}

/// Mutably borrow typed host state from the realm's [`VmHostBag`].
#[must_use]
pub fn get_vm_data_mut<T: 'static>(vm: &mut Vm, bag: Handle) -> Option<&mut T> {
    vm.host_data_mut::<VmHostBag>(bag)?.get_mut::<T>()
}

/// Return a cached wrapper handle from `cache_holder`, if present.
#[must_use]
pub fn get_cached_wrapper(vm: &Vm, cache_holder: Handle, key: WrapperCacheKey) -> Option<Handle> {
    vm.host_data::<EcmarWrapperCache>(cache_holder)?.get(&key)
}

/// Insert or overwrite a wrapper handle in `cache_holder`'s [`EcmarWrapperCache`].
pub fn cache_wrapper(
    vm: &mut Vm,
    cache_holder: Handle,
    key: WrapperCacheKey,
    wrapper: Handle,
) -> EcmaResult<()> {
    if let Some(cache) = vm.host_data_mut::<EcmarWrapperCache>(cache_holder) {
        cache.insert(key, wrapper);
        return Ok(());
    }
    let mut cache = EcmarWrapperCache::new();
    cache.insert(key, wrapper);
    vm.set_host_data(cache_holder, Box::new(cache))
}

/// Remove cached wrappers matching `predicate` from `cache_holder`.
pub fn evict_wrappers<F>(vm: &mut Vm, cache_holder: Handle, predicate: F)
where
    F: FnMut(&WrapperCacheKey) -> bool,
{
    if let Some(cache) = vm.host_data_mut::<EcmarWrapperCache>(cache_holder) {
        cache.evict(predicate);
    }
}

/// Allocate a new ordinary JS object.
pub fn alloc_object(vm: &mut Vm) -> EcmaResult<Handle> {
    vm.heap.alloc_object(None)
}

/// Set a data property on `obj`.
pub fn set_prop(vm: &mut Vm, obj: Handle, key: &str, val: JsValue) -> EcmaResult<()> {
    let _ = vm.heap.set_property(obj, key, val, &mut vm.shapes)?;
    Ok(())
}

/// Attach a `this`-receiving host method onto `obj`.
pub fn define_method(vm: &mut Vm, obj: Handle, name: &str, f: HostMethodFn) -> EcmaResult<()> {
    vm.register_host_method(obj, name, f)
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

/// Allocate a JS string value on the VM heap.
pub fn js_str(vm: &mut Vm, s: &str) -> EcmaResult<JsValue> {
    vm.heap.alloc_string(s)
}

/// Build an [`EcmaError`] formatted like a DOMException (`"{name}: {msg}"`).
#[must_use]
pub fn dom_exception(name: &str, msg: &str) -> EcmaError {
    EcmaError::Thrown(format!("{name}: {msg}"))
}

/// Construct an `ecmar` [`VmConfig`] from shared [`JsLimits`] and an optional [`WatchdogTimer`].
#[must_use]
pub fn make_vm_config(limits: JsLimits, watchdog: Option<WatchdogTimer>) -> VmConfig {
    let watchdog_fn =
        watchdog.map(|timer| -> Box<dyn Fn() -> bool> { Box::new(move || timer.check().is_err()) });
    VmConfig {
        fuel: limits.max_loop_iterations,
        max_call_depth: limits.max_recursion_depth,
        watchdog: watchdog_fn,
        ..VmConfig::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, PartialEq, Eq)]
    struct CounterState {
        count: u32,
    }

    #[test]
    fn vm_host_bag_stores_and_mutates_typed_state() {
        let mut realm = Realm::new().unwrap();
        let bag = ensure_vm_bag(&mut realm).unwrap();
        let bag_again = ensure_vm_bag(&mut realm).unwrap();
        assert_eq!(bag, bag_again);

        set_vm_data(realm.vm_mut(), bag, CounterState { count: 7 }).unwrap();
        assert_eq!(
            get_vm_data::<CounterState>(realm.vm(), bag),
            Some(&CounterState { count: 7 })
        );

        let state = get_vm_data_mut::<CounterState>(realm.vm_mut(), bag).unwrap();
        state.count = 42;
        assert_eq!(
            get_vm_data::<CounterState>(realm.vm(), bag),
            Some(&CounterState { count: 42 })
        );
    }

    #[test]
    fn wrapper_cache_survives_collect_garbage_and_evicts() {
        let mut realm = Realm::new().unwrap();
        let holder = realm
            .register_constructor("cacheHolder", Box::new(|_, _, _| Ok(JsValue::undefined())))
            .unwrap();
        let wrapper = alloc_object(realm.vm_mut()).unwrap();
        let tag = js_str(realm.vm_mut(), "kept-alive").unwrap();
        set_prop(realm.vm_mut(), wrapper, "tag", tag).unwrap();

        let key_keep = (Some(1), 2, 10);
        let key_drop = (Some(2), 1, 20);
        cache_wrapper(realm.vm_mut(), holder, key_keep, wrapper).unwrap();
        let other = alloc_object(realm.vm_mut()).unwrap();
        cache_wrapper(realm.vm_mut(), holder, key_drop, other).unwrap();

        let _ = realm.collect_garbage();

        let live = get_cached_wrapper(realm.vm(), holder, key_keep).unwrap();
        let read_back = realm
            .vm()
            .heap
            .get_own_property(live, "tag", realm.shapes());
        assert_eq!(
            read_back.map(|v| realm.format_value(v)),
            Some("kept-alive".to_owned())
        );

        evict_wrappers(realm.vm_mut(), holder, |(doc, _, _)| *doc == Some(2));
        assert!(get_cached_wrapper(realm.vm(), holder, key_keep).is_some());
        assert!(get_cached_wrapper(realm.vm(), holder, key_drop).is_none());
    }

    #[test]
    fn method_and_accessor_helpers_work_from_js() {
        let mut realm = Realm::new().unwrap();
        let target = realm
            .register_constructor("hostObj", Box::new(|_, _, _| Ok(JsValue::undefined())))
            .unwrap();
        let value_slot = alloc_object(realm.vm_mut()).unwrap();
        set_prop(realm.vm_mut(), value_slot, "v", JsValue::from_int(3)).unwrap();
        set_prop(
            realm.vm_mut(),
            target,
            "_store",
            JsValue::from_handle(value_slot),
        )
        .unwrap();

        define_method(
            realm.vm_mut(),
            target,
            "add",
            Box::new(|vm, _this, args| {
                let a = arg_f64(vm, args, 0).unwrap_or(0.0);
                let b = arg_f64(vm, args, 1).unwrap_or(0.0);
                Ok(Vm::number_to_value(a + b))
            }),
        )
        .unwrap();

        define_accessor(
            realm.vm_mut(),
            target,
            "label",
            Some(Box::new(move |vm, this, _args| {
                let Some(h) = this.as_handle() else {
                    return js_str(vm, "");
                };
                let stored = vm
                    .heap
                    .get_own_property(h, "_label", &vm.shapes)
                    .map(|v| vm.format_value(v))
                    .unwrap_or_else(|| "default".to_owned());
                js_str(vm, &stored)
            })),
            Some(Box::new(|vm, this, args| {
                if let Some(h) = this.as_handle() {
                    let s = arg_str(vm, args, 0);
                    let val = js_str(vm, &s)?;
                    set_prop(vm, h, "_label", val)?;
                }
                Ok(JsValue::undefined())
            })),
        )
        .unwrap();

        let sum = realm.eval("hostObj.prototype.add(2, 5)").unwrap();
        assert_eq!(realm.format_value(sum), "7");
        let initial = realm.eval("hostObj.prototype.label").unwrap();
        assert_eq!(realm.format_value(initial), "default");
        let _ = realm.eval("hostObj.prototype.label = 'updated'").unwrap();
        let updated = realm.eval("hostObj.prototype.label").unwrap();
        assert_eq!(realm.format_value(updated), "updated");
    }

    #[test]
    fn arg_helpers_and_config_behave_as_expected() {
        let mut realm = Realm::new().unwrap();
        let s = js_str(realm.vm_mut(), "hello").unwrap();
        let args = [
            s,
            JsValue::null(),
            JsValue::from_int(9),
            JsValue::from_bool(true),
        ];

        assert_eq!(arg_str(realm.vm(), &args, 0), "hello");
        assert_eq!(arg_str(realm.vm(), &args, 9), "");
        assert_eq!(arg_opt_str(realm.vm(), &args, 0).as_deref(), Some("hello"));
        assert_eq!(arg_opt_str(realm.vm(), &args, 1), None);
        assert_eq!(arg_opt_str(realm.vm(), &args, 9), None);
        assert_eq!(arg_f64(realm.vm(), &args, 2), Some(9.0));
        assert_eq!(arg_f64(realm.vm(), &args, 9), None);
        assert!(arg_bool(realm.vm(), &args, 3));
        assert!(!arg_bool(realm.vm(), &args, 1));

        let err = dom_exception("NetworkError", "blocked");
        assert_eq!(err.to_string(), "NetworkError: blocked");

        let limits = JsLimits::default();
        let cfg = make_vm_config(limits, Some(WatchdogTimer::new(limits)));
        assert_eq!(cfg.fuel, limits.max_loop_iterations);
        assert_eq!(cfg.max_call_depth, limits.max_recursion_depth);
        assert!(cfg.watchdog.is_some());
    }
}
