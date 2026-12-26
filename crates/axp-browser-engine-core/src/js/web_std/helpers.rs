//! Shared registration, typed-array, and argument helpers for standard Web API bindings.

use ecmar::heap::{HeapObject, JsArrayBuffer, JsTypedArray, TypedArrayKind};
use ecmar::{EcmaResult, Handle, HostMethodFn, JsValue, Vm};

use crate::js::dom_bridge::{check_string_limit, with_bridge};
use crate::js::ecmar_rt::{arg_str, define_method, get_prop, set_prop, type_error};
use crate::js::indexed_db::install_indexed_db;
use crate::js::media_api::install_media_store;
use crate::js::media_mse::install_media_source_api;
use crate::js::realtime::install_realtime_apis;

use super::abort_sched::install_abort_and_sched;
use super::base64::install_base64_apis;
use super::canvas::install_canvas_store;
use super::collections::install_collections;
use super::eme::install_eme_apis;
use super::path2d::install_path2d_api;
use super::url::install_url_apis;

pub(super) const MAX_COLLECTION_ENTRIES: usize = 256;

/// Register all standard Web API globals and stores on `vm` and `window`.
pub(crate) fn install_web_std_apis(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    install_canvas_store(vm);
    install_path2d_api(vm, window)?;
    install_media_store(vm);
    install_url_apis(vm, window)?;
    install_media_source_api(vm, window)?;
    install_eme_apis(vm, window)?;
    install_collections(vm, window)?;
    install_abort_and_sched(vm, window)?;
    install_base64_apis(vm, window)?;
    install_indexed_db(vm, window)?;
    install_realtime_apis(vm, window)?;
    Ok(())
}

pub(super) fn register_ctor(
    vm: &mut Vm,
    window: Handle,
    name: &str,
    ctor: HostMethodFn,
) -> EcmaResult<(Handle, Handle)> {
    let (ctor_handle, proto_handle) = vm.create_constructor(ctor)?;
    crate::js::ecmar_rt::define_to_string_tag(vm, proto_handle, name)?;
    let ctor_val = JsValue::from_handle(ctor_handle);
    set_prop(vm, window, name, ctor_val)?;
    vm.set_global(name, ctor_val);
    Ok((ctor_handle, proto_handle))
}

pub(super) fn register_fn(
    vm: &mut Vm,
    window: Handle,
    name: &str,
    f: HostMethodFn,
) -> EcmaResult<()> {
    define_method(vm, window, name, f)?;
    let val = get_prop(vm, window, name)?;
    vm.set_global(name, val);
    Ok(())
}

pub(super) fn schedule_zero_delay_macrotask(vm: &mut Vm, cb: JsValue) -> EcmaResult<()> {
    let (id, max_timers) = with_bridge(vm, |state| {
        state.next_timer_id = state.next_timer_id.saturating_add(1);
        (state.next_timer_id, state.limits.max_timers)
    })?;
    let _ = crate::js::web_apis::push_host_timer(
        vm,
        crate::js::web_apis::TimerEntry {
            id,
            delay_ms: 0,
            interval_ms: None,
            nesting_level: 0,
            callback: cb,
            doc_id: None,
        },
        max_timers,
    );
    Ok(())
}

pub(crate) fn is_callable(vm: &Vm, val: JsValue) -> bool {
    val.as_handle().is_some_and(|h| {
        matches!(
            vm.heap.cell(h),
            Some(
                ecmar::heap::CellRef::Function(_)
                    | ecmar::heap::CellRef::NativeFn(_)
                    | ecmar::heap::CellRef::Proxy(_)
            )
        )
    })
}

pub(super) fn max_str_bytes(vm: &Vm) -> EcmaResult<usize> {
    with_bridge(vm, |state| state.limits.max_string_bytes)
}

pub(super) fn read_str_arg(
    vm: &Vm,
    args: &[JsValue],
    idx: usize,
    label: &str,
) -> EcmaResult<String> {
    let val = arg_str(vm, args, idx);
    check_string_limit(&val, max_str_bytes(vm)?, label)?;
    Ok(val)
}

pub(super) fn object_own_keys(vm: &Vm, obj: Handle) -> Vec<String> {
    match vm.heap.obj(obj) {
        Some(o) => vm
            .shapes
            .keys(o.shape())
            .iter()
            .filter(|k| !k.is_private())
            .map(|k| vm.shapes.key_name(*k).into_owned())
            .collect(),
        None => Vec::new(),
    }
}

pub(super) fn is_array(vm: &Vm, obj: Handle) -> bool {
    vm.heap.array(obj).is_some()
}

pub(super) fn alloc_array_buffer(vm: &mut Vm, data: Vec<u8>) -> EcmaResult<Handle> {
    vm.heap
        .alloc(HeapObject::ArrayBuffer(Box::new(JsArrayBuffer {
            data,
            max_byte_length: None,
            detached: false,
            immutable: false,
            dirty: false,
            on_before_read: None,
        })))
}

pub(crate) fn alloc_typed_array(
    vm: &mut Vm,
    kind: TypedArrayKind,
    data: Vec<u8>,
) -> EcmaResult<Handle> {
    let length = data.len() / kind.byte_width();
    let buffer = alloc_array_buffer(vm, data)?;
    vm.heap.alloc(HeapObject::TypedArray(JsTypedArray {
        kind,
        buffer,
        byte_offset: 0,
        length,
        auto_length: false,
    }))
}

pub(super) fn buffer_byte_len(vm: &Vm, val: JsValue) -> EcmaResult<usize> {
    let handle = val
        .as_handle()
        .ok_or_else(|| type_error("expected ArrayBuffer or TypedArray"))?;
    match vm.heap.cell(handle) {
        Some(ecmar::heap::CellRef::ArrayBuffer(ab)) => Ok(ab.data.len()),
        Some(ecmar::heap::CellRef::TypedArray(ta)) => {
            if vm.heap.buffer_bytes(ta.buffer).is_none() {
                return Err(type_error("ArrayBuffer is detached"));
            }
            Ok(ta.length.saturating_mul(ta.kind.byte_width()))
        }
        _ => Err(type_error("expected ArrayBuffer or TypedArray")),
    }
}

pub(crate) fn collect_pairs_from_object(
    vm: &mut Vm,
    obj: Handle,
    out: &mut Vec<(String, String)>,
    max_bytes: usize,
) -> EcmaResult<()> {
    if is_array(vm, obj) {
        let len_val = get_prop(vm, obj, "length")?;
        let len = vm.to_number(len_val).max(0.0) as usize;
        for idx in 0..len.min(MAX_COLLECTION_ENTRIES) {
            let pair = get_prop(vm, obj, &idx.to_string())?;
            let pair_h = pair
                .as_handle()
                .ok_or_else(|| type_error("entry sequence item must be a [key, value] pair"))?;
            let k_val = get_prop(vm, pair_h, "0")?;
            let v_val = get_prop(vm, pair_h, "1")?;
            let k = vm.format_value(k_val);
            let v = vm.format_value(v_val);
            check_string_limit(&k, max_bytes, "key")?;
            check_string_limit(&v, max_bytes, "value")?;
            out.push((k, v));
        }
        return Ok(());
    }
    for key in object_own_keys(vm, obj)
        .into_iter()
        .take(MAX_COLLECTION_ENTRIES)
    {
        let v_val = get_prop(vm, obj, &key)?;
        let v = vm.format_value(v_val);
        check_string_limit(&key, max_bytes, "key")?;
        check_string_limit(&v, max_bytes, "value")?;
        out.push((key, v));
    }
    Ok(())
}
