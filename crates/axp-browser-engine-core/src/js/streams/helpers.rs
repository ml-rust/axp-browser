use std::any::Any;

use ecmar::{EcmaResult, Handle, HeapKind, HostData, JsValue, Vm};

use crate::js::ecmar_rt::{
    alloc_object, get_prop, get_vm_data, js_bool, pin_internal_gc_root, set_prop, set_vm_data,
};

use super::readable::readable_stream_ctor;
use super::transform::{compression_stream_ctor, decompression_stream_ctor, transform_stream_ctor};
use super::writable::writable_stream_ctor;

struct ReadableStreamCtorProto {
    proto: Handle,
}

impl HostData for ReadableStreamCtorProto {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        visitor(JsValue::from_handle(self.proto));
    }
}

struct WritableStreamCtorProto {
    proto: Handle,
}

impl HostData for WritableStreamCtorProto {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        visitor(JsValue::from_handle(self.proto));
    }
}

struct TransformStreamCtorProto {
    proto: Handle,
}

impl HostData for TransformStreamCtorProto {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        visitor(JsValue::from_handle(self.proto));
    }
}

/// Return the stored `ReadableStream.prototype` handle if installed on `vm`.
pub(super) fn readable_stream_proto(vm: &Vm) -> Option<Handle> {
    get_vm_data::<ReadableStreamCtorProto>(vm)
        .map(|p| p.proto)
        .or_else(|| vm.object_proto())
}

/// Return the stored `WritableStream.prototype` handle if installed on `vm`.
pub(super) fn writable_stream_proto(vm: &Vm) -> Option<Handle> {
    get_vm_data::<WritableStreamCtorProto>(vm)
        .map(|p| p.proto)
        .or_else(|| vm.object_proto())
}

/// Return the stored `TransformStream.prototype` handle if installed on `vm`.
pub(super) fn transform_stream_proto(vm: &Vm) -> Option<Handle> {
    get_vm_data::<TransformStreamCtorProto>(vm)
        .map(|p| p.proto)
        .or_else(|| vm.object_proto())
}

/// Register Streams constructors on `window` and global scope.
pub(crate) fn install_streams_apis(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    for (name, ctor) in [
        (
            "ReadableStream",
            Box::new(readable_stream_ctor) as ecmar::HostMethodFn,
        ),
        (
            "WritableStream",
            Box::new(writable_stream_ctor) as ecmar::HostMethodFn,
        ),
        (
            "TransformStream",
            Box::new(transform_stream_ctor) as ecmar::HostMethodFn,
        ),
        (
            "CompressionStream",
            Box::new(compression_stream_ctor) as ecmar::HostMethodFn,
        ),
        (
            "DecompressionStream",
            Box::new(decompression_stream_ctor) as ecmar::HostMethodFn,
        ),
    ] {
        let (h, proto) = vm.create_constructor(ctor)?;
        crate::js::ecmar_rt::define_to_string_tag(vm, proto, name)?;
        match name {
            "ReadableStream" => {
                pin_internal_gc_root(vm, proto);
                set_vm_data(vm, ReadableStreamCtorProto { proto });
            }
            "WritableStream" => {
                pin_internal_gc_root(vm, proto);
                set_vm_data(vm, WritableStreamCtorProto { proto });
            }
            "TransformStream" => {
                pin_internal_gc_root(vm, proto);
                set_vm_data(vm, TransformStreamCtorProto { proto });
            }
            _ => {}
        }
        let val = JsValue::from_handle(h);
        set_prop(vm, window, name, val)?;
        vm.set_global(name, val);
    }
    Ok(())
}

pub(super) fn read_opt_fn(vm: &mut Vm, obj: Option<Handle>, key: &str) -> Option<JsValue> {
    let val = get_prop(vm, obj?, key).ok()?;
    let h = val.as_handle()?;
    matches!(
        h.kind(),
        HeapKind::Function | HeapKind::NativeFn | HeapKind::Proxy
    )
    .then_some(val)
}

pub(super) fn read_hwm(vm: &mut Vm, strategy: JsValue) -> f64 {
    strategy
        .as_handle()
        .and_then(|h| get_prop(vm, h, "highWaterMark").ok())
        .map(|v| vm.to_number(v))
        .filter(|n| n.is_finite() && *n >= 0.0)
        .unwrap_or(1.0)
}

pub(super) fn bind_receiver(vm: &mut Vm, fn_val: JsValue, receiver: Handle) -> EcmaResult<JsValue> {
    let bind = vm.get_property(fn_val, "bind")?;
    vm.call_value(bind, fn_val, &[JsValue::from_handle(receiver)])
}

pub(super) fn extract_bytes_opt(vm: &Vm, val: JsValue) -> Option<Vec<u8>> {
    let h = val.as_handle()?;
    match vm.heap.cell(h) {
        Some(ecmar::heap::CellRef::ArrayBuffer(ab)) => Some(ab.data.clone()),
        Some(ecmar::heap::CellRef::TypedArray(ta)) => {
            let len = ta.length.saturating_mul(ta.kind.byte_width());
            let end = ta.byte_offset.checked_add(len)?;
            Some(
                vm.heap
                    .buffer_bytes(ta.buffer)?
                    .get(ta.byte_offset..end)?
                    .to_vec(),
            )
        }
        _ => None,
    }
}

pub(super) fn make_read_result(vm: &mut Vm, value: JsValue, done: bool) -> EcmaResult<JsValue> {
    let obj = alloc_object(vm)?;
    set_prop(vm, obj, "value", value)?;
    set_prop(vm, obj, "done", js_bool(done))?;
    Ok(JsValue::from_handle(obj))
}
