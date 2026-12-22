//! `WebAssembly.Memory` host wrapper with lazy bidirectional JS↔Wasm synchronization.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use ecmar::heap::{BufferReadHook, HeapObject, JsArrayBuffer};
use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};
use wasmtime::{AsContext, Memory, MemoryType};

use crate::js::ecmar_rt::{
    alloc_object_with_proto, arg, define_accessor, define_method, get_vm_data, js_num, range_error,
    type_error,
};

use super::install::{
    WasmRuntimeData, opt_u32_prop, with_runtime_store_ctx, with_store, with_store_ctx,
};

pub(super) struct WasmMemoryData {
    pub(super) memory: Memory,
    pub(super) cached_buffer: Rc<RefCell<Option<Handle>>>,
    pub(super) wasm_dirty: Rc<Cell<bool>>,
}

impl HostData for WasmMemoryData {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        if let Ok(guard) = self.cached_buffer.try_borrow()
            && let Some(h) = *guard
        {
            visitor(JsValue::from_handle(h));
        }
    }
}

pub(super) fn wasm_memory_ctor(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let desc = arg(args, 0)
        .as_handle()
        .ok_or_else(|| type_error("Memory descriptor must be an object"))?;
    let initial = opt_u32_prop(vm, desc, "initial")?
        .ok_or_else(|| type_error("Memory descriptor missing initial property"))?;
    let maximum = opt_u32_prop(vm, desc, "maximum")?;
    let mem = with_store(vm, |store| {
        Memory::new(store, MemoryType::new(initial, maximum))
            .map_err(|e| range_error(&format!("Memory alloc error: {e}")))
    })?;
    Ok(JsValue::from_handle(build_memory_object(vm, mem)?))
}

pub(super) fn build_memory_object(vm: &mut Vm, memory: Memory) -> EcmaResult<Handle> {
    let proto = get_vm_data::<WasmRuntimeData>(vm).map(|r| r.memory_proto);
    let obj = alloc_object_with_proto(vm, proto)?;
    vm.set_host_data(
        obj,
        Box::new(WasmMemoryData {
            memory,
            cached_buffer: Rc::new(RefCell::new(None)),
            wasm_dirty: Rc::new(Cell::new(false)),
        }),
    )?;
    define_accessor(vm, obj, "buffer", Some(Box::new(wasm_memory_buffer)), None)?;
    define_method(vm, obj, "grow", Box::new(wasm_memory_grow))?;
    Ok(obj)
}

/// Marks the Wasm linear memory as having pending writes not yet copied into JS.
pub(super) fn mark_wasm_memory_dirty(vm: &Vm, mem_obj: Handle) {
    if let Some(d) = vm.host_data::<WasmMemoryData>(mem_obj) {
        d.wasm_dirty.set(true);
    }
}

fn copy_into_buf(buf: &mut Vec<u8>, src: &[u8]) {
    if buf.len() == src.len() {
        buf.copy_from_slice(src);
    } else {
        buf.resize(src.len(), 0);
        buf.copy_from_slice(src);
    }
}

fn sync_wasm_to_buf(rt: &WasmRuntimeData, memory: Memory, buf: &mut Vec<u8>) {
    let copied = if let Ok(mut slot) = rt.store.try_borrow_mut()
        && let Some(store) = slot.as_mut()
    {
        copy_into_buf(buf, memory.data(store.as_context()));
        true
    } else {
        false
    };
    if copied {
        return;
    }
    if let Ok(bytes) =
        with_runtime_store_ctx(rt, move |store| memory.data(store.as_context()).to_vec())
    {
        if buf.len() == bytes.len() {
            buf.copy_from_slice(&bytes);
        } else {
            *buf = bytes;
        }
    }
}

fn make_buffer_read_hook(
    rt: WasmRuntimeData,
    memory: Memory,
    wasm_dirty: Rc<Cell<bool>>,
) -> BufferReadHook {
    Rc::new(move |buf: &mut Vec<u8>| {
        if !wasm_dirty.get() {
            return;
        }
        wasm_dirty.set(false);
        sync_wasm_to_buf(&rt, memory, buf);
    })
}

pub(super) fn refresh_js_memory_buffer(vm: &mut Vm, mem_obj: Handle) -> EcmaResult<Handle> {
    let rt = get_vm_data::<WasmRuntimeData>(vm)
        .ok_or_else(|| type_error("WebAssembly not initialized"))?
        .clone();
    let (memory, cached, wasm_dirty) = {
        let d = vm
            .host_data::<WasmMemoryData>(mem_obj)
            .ok_or_else(|| type_error("invalid WebAssembly.Memory"))?;
        (
            d.memory,
            d.cached_buffer.try_borrow().ok().and_then(|g| *g),
            Rc::clone(&d.wasm_dirty),
        )
    };
    let bytes = with_runtime_store_ctx(&rt, move |store| memory.data(store.as_context()).to_vec())?;
    wasm_dirty.set(false);
    if let Some(existing) = cached {
        let reused = if let Some(dst) = vm.heap.buffer_bytes_mut(existing)
            && dst.len() == bytes.len()
        {
            dst.copy_from_slice(&bytes);
            true
        } else {
            false
        };
        vm.heap.clear_buffer_dirty(existing);
        if reused {
            return Ok(existing);
        }
    }
    let hook = make_buffer_read_hook(rt, memory, wasm_dirty);
    let ab = vm
        .heap
        .alloc(HeapObject::ArrayBuffer(Box::new(JsArrayBuffer {
            data: bytes,
            max_byte_length: None,
            detached: false,
            immutable: false,
            dirty: false,
            on_before_read: Some(hook),
        })))?;
    if let Some(d) = vm.host_data::<WasmMemoryData>(mem_obj)
        && let Ok(mut slot) = d.cached_buffer.try_borrow_mut()
    {
        *slot = Some(ab);
    }
    Ok(ab)
}

pub(super) fn sync_js_to_wasm_memory(vm: &mut Vm, mem_obj: Handle) -> EcmaResult<()> {
    let (memory, cached) = {
        let Some(d) = vm.host_data::<WasmMemoryData>(mem_obj) else {
            return Ok(());
        };
        (d.memory, d.cached_buffer.try_borrow().ok().and_then(|g| *g))
    };
    let Some(existing) = cached else {
        return Ok(());
    };
    if !vm.heap.is_buffer_dirty(existing) {
        return Ok(());
    }
    let Some(src) = vm.heap.buffer_bytes(existing).map(<[u8]>::to_vec) else {
        return Ok(());
    };
    vm.heap.clear_buffer_dirty(existing);
    with_store_ctx(vm, move |store| {
        if src.len() == memory.data_size(store.as_context()) {
            let _ = memory.write(store, 0, &src);
        }
    })
}

fn wasm_memory_buffer(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let obj = this
        .as_handle()
        .ok_or_else(|| type_error("invalid WebAssembly.Memory"))?;
    let (memory, cached, is_dirty) = {
        let d = vm
            .host_data::<WasmMemoryData>(obj)
            .ok_or_else(|| type_error("invalid WebAssembly.Memory"))?;
        (
            d.memory,
            d.cached_buffer.try_borrow().ok().and_then(|g| *g),
            d.wasm_dirty.get(),
        )
    };
    if let Some(existing) = cached {
        if !is_dirty {
            return Ok(JsValue::from_handle(existing));
        }
        let wasm_len = with_store_ctx(vm, move |store| memory.data_size(store.as_context()))?;
        let js_len = vm.heap.buffer_bytes(existing).map(<[u8]>::len);
        if js_len == Some(wasm_len) {
            return Ok(JsValue::from_handle(existing));
        }
    }
    Ok(JsValue::from_handle(refresh_js_memory_buffer(vm, obj)?))
}

fn wasm_memory_grow(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let obj = this
        .as_handle()
        .ok_or_else(|| type_error("invalid WebAssembly.Memory"))?;
    let memory = vm
        .host_data::<WasmMemoryData>(obj)
        .ok_or_else(|| type_error("invalid WebAssembly.Memory"))?
        .memory;
    let delta = vm.to_number(arg(args, 0));
    if !delta.is_finite() || delta < 0.0 || delta > f64::from(u32::MAX) {
        return Err(range_error("Memory.grow delta out of range"));
    }
    sync_js_to_wasm_memory(vm, obj)?;
    let delta_u64 = delta as u64;
    let prev = with_store_ctx(vm, move |store| {
        memory.grow(store, delta_u64).map_err(|e| e.to_string())
    })?
    .map_err(|e| range_error(&format!("Memory.grow error: {e}")))?;
    if let Some(d) = vm.host_data::<WasmMemoryData>(obj) {
        d.wasm_dirty.set(false);
        if let Ok(mut slot) = d.cached_buffer.try_borrow_mut() {
            *slot = None;
        }
    }
    let _ = refresh_js_memory_buffer(vm, obj)?;
    Ok(js_num(prev as f64))
}

#[cfg(test)]
mod tests {
    use crate::js::ecmar_rt::alloc_object;
    use crate::js::wasm::install_wasm_api;
    use ecmar::Realm;

    fn make_realm_with_wasm() -> Realm {
        let mut realm = Realm::new().expect("realm");
        let window = alloc_object(realm.vm_mut()).expect("window");
        install_wasm_api(realm.vm_mut(), window, true).expect("install wasm");
        realm
    }

    #[test]
    fn lazy_sync_initial_data_segment_and_roundtrip() {
        // Exports: memory (1 page), bump(offset: i32) -> i32 (increments i32 at offset).
        // Active data segment writes [11, 22, 33, 44] at offset 0.
        let wasm_bytes: &[u8] = &[
            0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, // header
            0x01, 0x06, 0x01, 0x60, 0x01, 0x7f, 0x01, 0x7f, // type: (i32)->i32
            0x03, 0x02, 0x01, 0x00, // function: [type 0]
            0x05, 0x03, 0x01, 0x00, 0x01, // memory: min=1
            0x07, 0x11, 0x02, // export section (2 exports)
            0x06, b'm', b'e', b'm', b'o', b'r', b'y', 0x02, 0x00, // export memory
            0x04, b'b', b'u', b'm', b'p', 0x00, 0x00, // export func bump
            0x0a, 0x16, 0x01, 0x14, 0x00, // code section, body 0
            0x20, 0x00, // local.get 0
            0x20, 0x00, // local.get 0
            0x2d, 0x00, 0x00, // i32.load8_u
            0x41, 0x01, // i32.const 1
            0x6a, // i32.add
            0x3a, 0x00, 0x00, // i32.store8
            0x20, 0x00, // local.get 0
            0x2d, 0x00, 0x00, // i32.load8_u
            0x0b, // end
            0x0b, 0x0a, 0x01, 0x00, 0x41, 0x00, 0x0b, 0x04, 11, 22, 33, 44, // data
        ];
        let arr_lit = wasm_bytes
            .iter()
            .map(u8::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let script = format!(
            r#"
            var bytes = new Uint8Array([{arr_lit}]);
            var inst = new WebAssembly.Instance(new WebAssembly.Module(bytes));
            var u8 = new Uint8Array(inst.exports.memory.buffer);
            var init = [u8[0], u8[1], u8[2], u8[3]].join(",");
            var r1 = inst.exports.bump(0);
            var afterWasm = [u8[0], u8[1], u8[2], u8[3]].join(",");
            u8[0] = 99;
            var r2 = inst.exports.bump(0);
            var afterJs = u8[0];
            init + "|" + r1 + "|" + afterWasm + "|" + r2 + "|" + afterJs;
            "#
        );
        let mut realm = make_realm_with_wasm();
        let val = realm.eval(&script).expect("eval");
        assert_eq!(
            realm.format_value(val),
            "11,22,33,44|12|12,22,33,44|100|100"
        );
    }

    #[test]
    fn lazy_sync_imported_memory_data_segment() {
        // Imports env.memory (min 1) and writes active data segment [7, 8, 9, 10] at offset 0.
        let wasm_bytes: &[u8] = &[
            0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, // header
            0x02, 0x0f, 0x01, // import section
            0x03, b'e', b'n', b'v', 0x06, b'm', b'e', b'm', b'o', b'r', b'y', 0x02, 0x00, 0x01,
            0x0b, 0x0a, 0x01, 0x00, 0x41, 0x00, 0x0b, 0x04, 7, 8, 9, 10, // data
        ];
        let arr_lit = wasm_bytes
            .iter()
            .map(u8::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let script = format!(
            r#"
            var mem = new WebAssembly.Memory({{ initial: 1 }});
            var u8 = new Uint8Array(mem.buffer);
            var before = [u8[0], u8[1], u8[2], u8[3]].join(",");
            var bytes = new Uint8Array([{arr_lit}]);
            new WebAssembly.Instance(new WebAssembly.Module(bytes), {{ env: {{ memory: mem }} }});
            var after = [u8[0], u8[1], u8[2], u8[3]].join(",");
            before + "|" + after;
            "#
        );
        let mut realm = make_realm_with_wasm();
        let val = realm.eval(&script).expect("eval");
        assert_eq!(realm.format_value(val), "0,0,0,0|7,8,9,10");
    }
}
