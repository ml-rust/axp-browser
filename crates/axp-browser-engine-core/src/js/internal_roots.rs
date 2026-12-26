//! Internal GC root pinning on `globalThis` without exposing properties to scripts.

use std::any::Any;

use ecmar::{Handle, HostData, JsValue, Vm};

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

fn unwrap_proxy_target(vm: &Vm, mut val: JsValue) -> Option<Handle> {
    for _ in 0..8 {
        let h = val.as_handle()?;
        if let Some(p) = vm.heap.proxy(h)
            && !p.revoked
        {
            val = p.target;
        } else {
            return Some(h);
        }
    }
    val.as_handle()
}

/// Pin an internal VM heap handle as a GC root without exposing any property on `globalThis`.
///
/// The root list is stored as [`HostData`] on the top-level `globalThis` object (unwrapped
/// through any `WindowProxy`), so mark-sweep GC traces every pinned handle while scripts observe
/// zero `__axp_*` properties.
pub(crate) fn pin_internal_gc_root(vm: &mut Vm, handle: Handle) {
    let owner = if let Some(existing) = vm.host_state::<VmInternalGcRootsOwner>() {
        existing.0
    } else {
        let gt = vm
            .get_global("globalThis")
            .and_then(|v| unwrap_proxy_target(vm, v))
            .or_else(|| {
                let obj = vm.heap.alloc_object(vm.object_proto()).ok()?;
                vm.set_global("globalThis", JsValue::from_handle(obj));
                Some(obj)
            });
        let Some(gt) = gt else {
            return;
        };
        vm.set_host_state(VmInternalGcRootsOwner(gt));
        gt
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
            "failed to attach internal GC roots host data to globalThis: {err}"
        );
    }
}
