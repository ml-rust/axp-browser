//! Internal GC root pinning on the root realm's `Object.prototype` without exposing properties.

use std::any::Any;

use ecmar::{Handle, HostData, JsValue, RealmId, Vm};

struct VmInternalGcRootsOwner(Handle);

#[derive(Default)]
struct VmInternalGcRoots {
    handles: Vec<Handle>,
}

impl HostData for VmInternalGcRoots {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for &h in &self.handles {
            visitor(JsValue::from_handle(h));
        }
    }
}

fn root_object_proto(vm: &mut Vm) -> Option<Handle> {
    if vm.current_realm() == RealmId::ROOT {
        vm.object_proto()
    } else {
        vm.with_realm(RealmId::ROOT, |vm| Ok(vm.object_proto()))
            .ok()
            .flatten()
    }
    .filter(|&h| vm.heap.obj(h).is_some())
}

/// Pin an internal VM heap handle as a GC root without exposing any property on `globalThis`.
///
/// The root list is stored as [`HostData`] on `RealmId::ROOT`'s `Object.prototype`, which is
/// permanently rooted for the entire [`Vm`] lifetime, cannot be dropped by `drop_realm`, and is
/// never overwritten by `set_global("globalThis", ...)`.
pub(crate) fn pin_internal_gc_root(vm: &mut Vm, handle: Handle) {
    let owner = if let Some(existing) = vm.host_state::<VmInternalGcRootsOwner>()
        && vm.heap.obj(existing.0).is_some()
    {
        existing.0
    } else {
        let Some(proto) = root_object_proto(vm) else {
            return;
        };
        vm.set_host_state(VmInternalGcRootsOwner(proto));
        proto
    };
    if let Some(roots) = vm.host_data_mut::<VmInternalGcRoots>(owner) {
        if !roots.handles.contains(&handle) {
            roots.handles.push(handle);
        }
        return;
    }
    if let Err(err) = vm.set_host_data(
        owner,
        Box::new(VmInternalGcRoots {
            handles: vec![handle],
        }),
    ) {
        debug_assert!(
            false,
            "failed to attach internal GC roots host data to root Object.prototype: {err}"
        );
    }
}

#[cfg(test)]
mod tests {
    use ecmar::{JsValue, Realm};

    use super::pin_internal_gc_root;

    #[test]
    fn pinned_root_from_child_realm_survives_drop_and_gc_reuse() {
        let mut realm = Realm::new().expect("create realm");
        let vm = realm.vm_mut();

        let child = vm.create_realm().expect("create child realm");
        let pinned = vm
            .with_realm(child, |vm| {
                let obj = vm.heap.alloc_object(vm.object_proto())?;
                let obj_val = JsValue::from_handle(obj);
                vm.set_property(obj_val, "sentinel", JsValue::from_int(42))?;
                let tag = vm.heap.alloc_string("alive")?;
                vm.set_property(obj_val, "tag", tag)?;
                pin_internal_gc_root(vm, obj);
                Ok(obj)
            })
            .expect("pin object inside child realm");

        assert!(vm.drop_realm(child), "child realm must drop cleanly");

        vm.collect_garbage();
        vm.collect_garbage();

        let root_proto = vm.object_proto();
        for i in 0..50_000 {
            let tmp = vm.heap.alloc_object(root_proto).expect("alloc temp object");
            vm.set_property(JsValue::from_handle(tmp), "overwrite", JsValue::from_int(i))
                .expect("set overwrite prop");
            if i % 10_000 == 9_999 {
                vm.collect_garbage();
            }
        }
        vm.collect_garbage();

        assert!(
            vm.heap.obj(pinned).is_some(),
            "pinned object handle must remain a live ordinary object"
        );
        let pinned_val = JsValue::from_handle(pinned);
        let sentinel = vm
            .get_property(pinned_val, "sentinel")
            .expect("read sentinel");
        assert_eq!(sentinel.as_number(), Some(42.0));
        let tag = vm.get_property(pinned_val, "tag").expect("read tag");
        assert_eq!(vm.format_value(tag), "alive");
        let overwrite = vm
            .get_property(pinned_val, "overwrite")
            .expect("read overwrite");
        assert!(
            overwrite.is_undefined(),
            "pinned object slot must not have been reused"
        );

        let extra = vm
            .heap
            .alloc_object(root_proto)
            .expect("alloc extra object");
        let extra_val = JsValue::from_handle(extra);
        vm.set_property(extra_val, "id", JsValue::from_int(99))
            .expect("set id");
        pin_internal_gc_root(vm, extra);
        vm.collect_garbage();
        vm.collect_garbage();
        assert_eq!(
            vm.get_property(extra_val, "id")
                .expect("read extra id")
                .as_number(),
            Some(99.0)
        );
    }
}
