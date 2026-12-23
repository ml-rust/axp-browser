//! Temporary GC root stack for keeping young `JsValue` handles alive across JS execution.

use std::any::Any;

use ecmar::{Handle, HostData, JsValue, Vm};

use crate::js::ecmar_rt::{get_vm_data, set_vm_data};

const TEMP_GC_ROOTS_GLOBAL: &str = "__axp_temp_gc_roots";

#[derive(Default)]
struct TempGcRootStack {
    values: Vec<JsValue>,
}

impl HostData for TempGcRootStack {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for &val in &self.values {
            visitor(val);
        }
    }
}

#[derive(Clone, Copy)]
struct TempGcRootHolder(Handle);

fn ensure_temp_gc_roots(vm: &mut Vm) -> Option<Handle> {
    if let Some(holder) = get_vm_data::<TempGcRootHolder>(vm) {
        return Some(holder.0);
    }
    let holder = vm.heap.alloc_object(None).ok()?;
    vm.set_host_data(holder, Box::new(TempGcRootStack::default()))
        .ok()?;
    vm.set_global(TEMP_GC_ROOTS_GLOBAL, JsValue::from_handle(holder));
    set_vm_data(vm, TempGcRootHolder(holder));
    Some(holder)
}

/// Snapshot the current temporary GC root stack length, allocating the holder if needed.
pub(crate) fn save_gc_roots(vm: &mut Vm) -> usize {
    let Some(holder) = ensure_temp_gc_roots(vm) else {
        return 0;
    };
    vm.host_data_mut::<TempGcRootStack>(holder)
        .map_or(0, |stack| stack.values.len())
}

/// Push a heap-backed [`JsValue`] onto the temporary GC root stack.
pub(crate) fn push_gc_root(vm: &mut Vm, val: JsValue) {
    if val.as_handle().is_none() {
        return;
    }
    let Some(holder) = ensure_temp_gc_roots(vm) else {
        return;
    };
    if let Some(stack) = vm.host_data_mut::<TempGcRootStack>(holder) {
        stack.values.push(val);
    }
}

/// Push every heap-backed value in `vals` onto the temporary GC root stack.
pub(crate) fn push_gc_roots(vm: &mut Vm, vals: &[JsValue]) {
    if vals.iter().all(|v| v.as_handle().is_none()) {
        return;
    }
    let Some(holder) = ensure_temp_gc_roots(vm) else {
        return;
    };
    if let Some(stack) = vm.host_data_mut::<TempGcRootStack>(holder) {
        for &val in vals {
            if val.as_handle().is_some() {
                stack.values.push(val);
            }
        }
    }
}

/// Truncate the temporary GC root stack back to `mark`.
pub(crate) fn restore_gc_roots(vm: &mut Vm, mark: usize) {
    let Some(holder) = get_vm_data::<TempGcRootHolder>(vm).map(|h| h.0) else {
        return;
    };
    if let Some(stack) = vm.host_data_mut::<TempGcRootStack>(holder) {
        stack.values.truncate(mark);
    }
}

#[cfg(test)]
mod tests {
    use ecmar::Realm;

    use crate::js::ecmar_rt::js_undef;

    use super::*;

    #[test]
    fn temp_gc_root_keeps_young_function_callable_across_gc() {
        let mut realm = Realm::new().expect("realm init");
        let vm = realm.vm_mut();

        let mark = save_gc_roots(vm);
        let func = vm.eval_source("(() => 42)").expect("create young function");
        assert!(func.as_handle().is_some());
        push_gc_root(vm, func);

        // Allocate young objects to trigger generational Minor GC cycles.
        for _ in 0..50_000 {
            let _ = vm.heap.alloc_object(None);
        }

        let res = vm
            .call_value(func, js_undef(), &[])
            .expect("rooted young function must remain callable after GC");
        assert_eq!(res.as_number(), Some(42.0));

        restore_gc_roots(vm, mark);
        let after = save_gc_roots(vm);
        assert_eq!(after, mark);
    }
}
