//! `WebAssembly` runtime initialization, `Memory`, `Table`, `Global`, `Module`, and `compile`/`instantiate`.

use std::any::Any;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex, mpsc};

use ecmar::heap::{HeapObject, JsArrayBuffer};
use ecmar::{EcmaError, EcmaResult, Handle, HostData, JsValue, PropertyAttributes, Vm};
use wasmtime::{
    AsContext, AsContextMut, Config, Engine, Func, Global, GlobalType, Memory, MemoryType, Module,
    Mutability, Ref, RefType, Store, StoreContextMut, StoreLimits, StoreLimitsBuilder, Table,
    TableType, Val, ValType,
};

use crate::js::ecmar_rt::{
    alloc_object, alloc_object_with_proto, arg, define_accessor, define_method, get_this_data,
    get_vm_data, js_null, js_num, js_str, js_undef, make_rejected_promise, make_resolved_promise,
    range_error, set_prop, set_vm_data, type_error,
};

use super::instance::{build_wasm_func_object, instantiate_module, js_to_wasm_val, wasm_val_to_js};

const MAX_WASM_MEMORY_BYTES: usize = 256 * 1024 * 1024;
const MAX_WASM_TABLES: usize = 32;
const MAX_WASM_INSTANCES: usize = 128;
pub(super) const WASM_FUEL_BUDGET: u64 = 20_000_000_000;

#[derive(Clone, Copy, Debug)]
pub(super) enum HostArg {
    I32(i32),
    I64(i64),
    F32(u32),
    F64(u64),
    Null,
}

impl HostArg {
    pub(super) fn from_val(v: &Val) -> Self {
        match *v {
            Val::I32(n) => Self::I32(n),
            Val::I64(n) => Self::I64(n),
            Val::F32(bits) => Self::F32(bits),
            Val::F64(bits) => Self::F64(bits),
            _ => Self::Null,
        }
    }

    pub(super) fn to_js(self) -> JsValue {
        match self {
            Self::I32(n) => js_num(f64::from(n)),
            Self::I64(n) => js_num(n as f64),
            Self::F32(bits) => js_num(f64::from(f32::from_bits(bits))),
            Self::F64(bits) => js_num(f64::from_bits(bits)),
            Self::Null => js_null(),
        }
    }

    pub(super) fn to_val(self, ty: &ValType) -> Val {
        let as_f64 = match self {
            Self::I32(n) => f64::from(n),
            Self::I64(n) => n as f64,
            Self::F32(b) => f64::from(f32::from_bits(b)),
            Self::F64(b) => f64::from_bits(b),
            Self::Null => return super::instance::default_val(ty),
        };
        match (self, ty) {
            (Self::I32(n), ValType::I32) => Val::I32(n),
            (Self::I64(n), ValType::I64) => Val::I64(n),
            (Self::F32(b), ValType::F32) => Val::F32(b),
            (Self::F64(b), ValType::F64) => Val::F64(b),
            (_, ValType::I32) => Val::I32(as_f64 as i32),
            (_, ValType::I64) => Val::I64(as_f64 as i64),
            (_, ValType::F32) => Val::F32((as_f64 as f32).to_bits()),
            (_, ValType::F64) => Val::F64(as_f64.to_bits()),
            _ => super::instance::default_val(ty),
        }
    }
}

pub(super) type StoreOpFn = Box<dyn FnOnce(StoreContextMut<'_, WasmStoreState>) + Send>;

pub(super) enum HostMsg {
    Reply(Result<Vec<HostArg>, String>),
    Reenter {
        func: Func,
        args: Vec<Val>,
        result_tys: Vec<ValType>,
    },
    StoreOp(StoreOpFn),
}

pub(super) enum WorkerMsg {
    Call {
        cb_id: usize,
        args: Vec<HostArg>,
        result_tys: Vec<ValType>,
    },
    ReenterDone(Result<Vec<Val>, String>),
    StoreOpDone,
    Done,
}

pub(super) struct HostChannel {
    pub(super) req_tx: mpsc::Sender<WorkerMsg>,
    pub(super) resp_rx: Arc<Mutex<mpsc::Receiver<HostMsg>>>,
}

pub(super) struct ActiveHost {
    pub(super) req_rx: mpsc::Receiver<WorkerMsg>,
    pub(super) resp_tx: mpsc::Sender<HostMsg>,
}

pub(super) struct WasmStoreState {
    limits: StoreLimits,
    pub(super) host: Option<HostChannel>,
}

#[derive(Clone)]
pub(super) struct WasmRuntimeData {
    pub(super) engine: Engine,
    pub(super) store: Rc<RefCell<Option<Store<WasmStoreState>>>>,
    pub(super) active_host: Rc<RefCell<Option<ActiveHost>>>,
    pub(super) memory_proto: Handle,
    pub(super) table_proto: Handle,
    pub(super) global_proto: Handle,
    pub(super) module_proto: Handle,
    pub(super) instance_proto: Handle,
}

pub(super) struct WasmMemoryData {
    pub(super) memory: Memory,
    pub(super) cached_buffer: Rc<RefCell<Option<Handle>>>,
}

impl HostData for WasmMemoryData {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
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

pub(super) struct WasmTableData {
    pub(super) table: Table,
}

impl HostData for WasmTableData {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

pub(super) struct WasmGlobalData {
    pub(super) global: Global,
}

impl HostData for WasmGlobalData {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

pub(super) struct WasmModuleData {
    pub(super) module: Module,
}

impl HostData for WasmModuleData {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

#[derive(Clone)]
pub(super) struct WasmFuncData {
    pub(super) func: Func,
    pub(super) memories: Rc<RefCell<Vec<Handle>>>,
    pub(super) callbacks: Rc<RefCell<Vec<JsValue>>>,
}

impl HostData for WasmFuncData {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        if let Ok(mems) = self.memories.try_borrow() {
            for h in mems.iter() {
                visitor(JsValue::from_handle(*h));
            }
        }
        if let Ok(cbs) = self.callbacks.try_borrow() {
            for cb in cbs.iter() {
                visitor(*cb);
            }
        }
    }
}

pub(super) fn create_configured_store(engine: &Engine) -> Store<WasmStoreState> {
    let limits = StoreLimitsBuilder::new()
        .memory_size(MAX_WASM_MEMORY_BYTES)
        .tables(MAX_WASM_TABLES)
        .instances(MAX_WASM_INSTANCES)
        .build();
    let mut store = Store::new(engine, WasmStoreState { limits, host: None });
    store.limiter(|s| &mut s.limits);
    let _ = store.set_fuel(WASM_FUEL_BUDGET);
    store
}

/// Register the global `WebAssembly` object and constructors on `vm` and `window`.
pub(crate) fn install_wasm_api(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    let mut cfg = Config::new();
    cfg.consume_fuel(true);
    let engine =
        Engine::new(&cfg).map_err(|e| EcmaError::TypeError(format!("wasmtime init error: {e}")))?;
    let store = create_configured_store(&engine);

    let (mem_ctor, memory_proto) = vm.create_constructor(Box::new(wasm_memory_ctor))?;
    let (tbl_ctor, table_proto) = vm.create_constructor(Box::new(wasm_table_ctor))?;
    let (mod_ctor, module_proto) = vm.create_constructor(Box::new(wasm_module_ctor))?;
    let (inst_ctor, instance_proto) = vm.create_constructor(Box::new(wasm_instance_ctor))?;
    let (glb_ctor, global_proto) = vm.create_constructor(Box::new(wasm_global_ctor))?;

    set_vm_data(
        vm,
        WasmRuntimeData {
            engine,
            store: Rc::new(RefCell::new(Some(store))),
            active_host: Rc::new(RefCell::new(None)),
            memory_proto,
            table_proto,
            global_proto,
            module_proto,
            instance_proto,
        },
    );

    let wasm_obj = alloc_object(vm)?;
    set_prop(vm, wasm_obj, "Memory", JsValue::from_handle(mem_ctor))?;
    set_prop(vm, wasm_obj, "Table", JsValue::from_handle(tbl_ctor))?;
    set_prop(vm, wasm_obj, "Module", JsValue::from_handle(mod_ctor))?;
    set_prop(vm, wasm_obj, "Instance", JsValue::from_handle(inst_ctor))?;
    set_prop(vm, wasm_obj, "Global", JsValue::from_handle(glb_ctor))?;
    define_method(vm, wasm_obj, "compile", Box::new(wasm_compile))?;
    define_method(vm, wasm_obj, "instantiate", Box::new(wasm_instantiate))?;

    let wasm_val = JsValue::from_handle(wasm_obj);
    vm.set_global("WebAssembly", wasm_val);
    set_prop(vm, window, "WebAssembly", wasm_val)?;

    let _ = vm.eval_source(
        "WebAssembly.instantiateStreaming = function(source, imports) {\
            return Promise.resolve(source)\
                .then(function(r) { return r.arrayBuffer(); })\
                .then(function(b) { return WebAssembly.instantiate(b, imports); });\
        };",
    );
    Ok(())
}

pub(super) fn with_store<R>(
    vm: &Vm,
    f: impl FnOnce(&mut Store<WasmStoreState>) -> EcmaResult<R>,
) -> EcmaResult<R> {
    let rt = get_vm_data::<WasmRuntimeData>(vm)
        .ok_or_else(|| type_error("WebAssembly not initialized"))?
        .clone();
    let mut slot = rt
        .store
        .try_borrow_mut()
        .map_err(|_| type_error("WebAssembly store re-entrancy"))?;
    let store = slot
        .as_mut()
        .ok_or_else(|| type_error("WebAssembly store busy"))?;
    f(store)
}

pub(super) fn has_active_host(vm: &Vm) -> bool {
    get_vm_data::<WasmRuntimeData>(vm)
        .and_then(|rt| rt.active_host.try_borrow().ok().map(|g| g.is_some()))
        .unwrap_or(false)
}

pub(super) fn with_store_ctx<R: Send + 'static>(
    vm: &Vm,
    f: impl FnOnce(StoreContextMut<'_, WasmStoreState>) -> R + Send + 'static,
) -> EcmaResult<R> {
    let rt = get_vm_data::<WasmRuntimeData>(vm)
        .ok_or_else(|| type_error("WebAssembly not initialized"))?
        .clone();
    let mut slot = rt
        .store
        .try_borrow_mut()
        .map_err(|_| type_error("WebAssembly store re-entrancy"))?;
    if let Some(store) = slot.as_mut() {
        return Ok(f(store.as_context_mut()));
    }
    drop(slot);
    let host = rt
        .active_host
        .try_borrow()
        .map_err(|_| type_error("WebAssembly store re-entrancy"))?;
    let Some(active) = host.as_ref() else {
        return Err(type_error("WebAssembly store busy"));
    };
    let (tx, rx) = mpsc::channel();
    active
        .resp_tx
        .send(HostMsg::StoreOp(Box::new(move |ctx| {
            let _ = tx.send(f(ctx));
        })))
        .map_err(|_| type_error("WebAssembly worker closed"))?;
    match active.req_rx.recv() {
        Ok(WorkerMsg::StoreOpDone) => rx
            .recv()
            .map_err(|_| type_error("WebAssembly worker reply closed")),
        _ => Err(type_error("WebAssembly worker protocol error")),
    }
}

pub(super) fn extract_wasm_bytes(vm: &Vm, val: JsValue) -> EcmaResult<Vec<u8>> {
    let handle = val
        .as_handle()
        .ok_or_else(|| type_error("expected BufferSource"))?;
    if let Some(bytes) = vm.heap.buffer_bytes(handle) {
        return Ok(bytes.to_vec());
    }
    match vm.heap.get(handle) {
        Some(HeapObject::TypedArray(ta)) => {
            let byte_off = ta.byte_offset;
            let byte_len = ta
                .length
                .checked_mul(ta.kind.byte_width())
                .ok_or_else(|| range_error("TypedArray bounds overflow"))?;
            let data = vm
                .heap
                .buffer_bytes(ta.buffer)
                .ok_or_else(|| type_error("ArrayBuffer is detached"))?;
            let end = byte_off
                .checked_add(byte_len)
                .ok_or_else(|| range_error("TypedArray bounds overflow"))?;
            let slice = data
                .get(byte_off..end)
                .ok_or_else(|| range_error("TypedArray out of bounds"))?;
            Ok(slice.to_vec())
        }
        Some(HeapObject::DataView(dv)) => {
            let data = vm
                .heap
                .buffer_bytes(dv.buffer)
                .ok_or_else(|| type_error("ArrayBuffer is detached"))?;
            let end = dv
                .byte_offset
                .checked_add(dv.byte_length)
                .ok_or_else(|| range_error("DataView bounds overflow"))?;
            let slice = data
                .get(dv.byte_offset..end)
                .ok_or_else(|| range_error("DataView out of bounds"))?;
            Ok(slice.to_vec())
        }
        _ => Err(type_error("expected BufferSource")),
    }
}

fn opt_u32_prop(vm: &mut Vm, obj: Handle, key: &str) -> EcmaResult<Option<u32>> {
    let v = vm.get_property(JsValue::from_handle(obj), key)?;
    if v.is_nullish() {
        return Ok(None);
    }
    let n = vm.to_number(v);
    if !n.is_finite() || n < 0.0 || n > f64::from(u32::MAX) {
        return Err(range_error(&format!("WebAssembly {key} out of range")));
    }
    Ok(Some(n as u32))
}

fn wasm_memory_ctor(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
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
        }),
    )?;
    define_accessor(vm, obj, "buffer", Some(Box::new(wasm_memory_buffer)), None)?;
    define_method(vm, obj, "grow", Box::new(wasm_memory_grow))?;
    Ok(obj)
}

pub(super) fn refresh_js_memory_buffer(vm: &mut Vm, mem_obj: Handle) -> EcmaResult<Handle> {
    let (memory, cached) = {
        let d = vm
            .host_data::<WasmMemoryData>(mem_obj)
            .ok_or_else(|| type_error("invalid WebAssembly.Memory"))?;
        (d.memory, d.cached_buffer.try_borrow().ok().and_then(|g| *g))
    };
    let bytes = with_store_ctx(vm, move |store| memory.data(store.as_context()).to_vec())?;
    if let Some(existing) = cached
        && let Some(dst) = vm.heap.buffer_bytes_mut(existing)
        && dst.len() == bytes.len()
    {
        dst.copy_from_slice(&bytes);
        return Ok(existing);
    }
    let ab = vm.heap.alloc(HeapObject::ArrayBuffer(JsArrayBuffer {
        data: bytes,
        max_byte_length: None,
    }))?;
    if let Some(d) = vm.host_data::<WasmMemoryData>(mem_obj)
        && let Ok(mut slot) = d.cached_buffer.try_borrow_mut()
    {
        *slot = Some(ab);
    }
    Ok(ab)
}

pub(super) fn sync_js_to_wasm_memory(vm: &Vm, mem_obj: Handle) -> EcmaResult<()> {
    let (memory, cached) = {
        let Some(d) = vm.host_data::<WasmMemoryData>(mem_obj) else {
            return Ok(());
        };
        (d.memory, d.cached_buffer.try_borrow().ok().and_then(|g| *g))
    };
    let Some(existing) = cached else {
        return Ok(());
    };
    let Some(src) = vm.heap.buffer_bytes(existing).map(<[u8]>::to_vec) else {
        return Ok(());
    };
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
    if let Some(d) = vm.host_data::<WasmMemoryData>(obj)
        && let Ok(mut slot) = d.cached_buffer.try_borrow_mut()
    {
        *slot = None;
    }
    let _ = refresh_js_memory_buffer(vm, obj)?;
    Ok(js_num(prev as f64))
}

fn parse_table_ref_type(vm: &Vm, val: JsValue) -> EcmaResult<RefType> {
    let s = vm.format_value(val);
    match s.as_str() {
        "funcref" | "anyfunc" => Ok(RefType::FUNCREF),
        "externref" => Ok(RefType::EXTERNREF),
        other => Err(type_error(&format!(
            "unsupported Table element type: {other}"
        ))),
    }
}

fn wasm_table_ctor(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let desc = arg(args, 0)
        .as_handle()
        .ok_or_else(|| type_error("Table descriptor must be an object"))?;
    let elem_val = vm.get_property(JsValue::from_handle(desc), "element")?;
    let elem = parse_table_ref_type(vm, elem_val)?;
    let initial = opt_u32_prop(vm, desc, "initial")?
        .ok_or_else(|| type_error("Table descriptor missing initial property"))?;
    let maximum = opt_u32_prop(vm, desc, "maximum")?;
    let init_ref = if matches!(elem.heap_type(), wasmtime::HeapType::Func) {
        Ref::Func(None)
    } else {
        Ref::Extern(None)
    };
    let table = with_store(vm, |store| {
        Table::new(store, TableType::new(elem, initial, maximum), init_ref)
            .map_err(|e| range_error(&format!("Table alloc error: {e}")))
    })?;
    Ok(JsValue::from_handle(build_table_object(vm, table)?))
}

pub(super) fn build_table_object(vm: &mut Vm, table: Table) -> EcmaResult<Handle> {
    let proto = get_vm_data::<WasmRuntimeData>(vm).map(|r| r.table_proto);
    let obj = alloc_object_with_proto(vm, proto)?;
    vm.set_host_data(obj, Box::new(WasmTableData { table }))?;
    define_accessor(vm, obj, "length", Some(Box::new(wasm_table_length)), None)?;
    define_method(vm, obj, "get", Box::new(wasm_table_get))?;
    define_method(vm, obj, "set", Box::new(wasm_table_set))?;
    define_method(vm, obj, "grow", Box::new(wasm_table_grow))?;
    Ok(obj)
}

fn table_from_this(vm: &Vm, this: JsValue) -> EcmaResult<Table> {
    get_this_data::<WasmTableData>(vm, this)
        .map(|d| d.table)
        .ok_or_else(|| type_error("invalid WebAssembly.Table"))
}

fn wasm_table_length(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let table = table_from_this(vm, this)?;
    let len = with_store_ctx(vm, move |store| table.size(store.as_context()))?;
    Ok(js_num(len as f64))
}

fn require_table_u32_arg(vm: &Vm, val: JsValue, label: &str) -> EcmaResult<u64> {
    let n = vm.to_number(val);
    if !n.is_finite() || n < 0.0 || n > f64::from(u32::MAX) {
        return Err(range_error(&format!("{label} out of range")));
    }
    Ok(n as u64)
}

fn wasm_table_get(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let table = table_from_this(vm, this)?;
    let idx = require_table_u32_arg(vm, arg(args, 0), "Table.get index")?;
    let entry = with_store_ctx(vm, move |store| {
        table.get(store, idx).map(|r| match r {
            Ref::Func(Some(f)) => Some(f),
            _ => None,
        })
    })?
    .ok_or_else(|| range_error("Table.get index out of bounds"))?;
    match entry {
        Some(f) => {
            let (val, _) = build_wasm_func_object(vm, f, Vec::new(), Vec::new())?;
            Ok(val)
        }
        None => Ok(js_null()),
    }
}

fn wasm_table_set(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let table = table_from_this(vm, this)?;
    let idx = require_table_u32_arg(vm, arg(args, 0), "Table.set index")?;
    let val = arg(args, 1);
    let func_opt = if val.is_nullish() {
        None
    } else if let Some(f) = super::instance::read_wasm_func_from_value(vm, val) {
        Some(f)
    } else {
        return Err(type_error(
            "Table.set requires null or exported WebAssembly function",
        ));
    };
    with_store_ctx(vm, move |store| {
        table
            .set(store, idx, Ref::Func(func_opt))
            .map_err(|e| e.to_string())
    })?
    .map_err(|e| range_error(&format!("Table.set error: {e}")))?;
    Ok(js_undef())
}

fn wasm_table_grow(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let table = table_from_this(vm, this)?;
    let delta = require_table_u32_arg(vm, arg(args, 0), "Table.grow delta")?;
    let prev = with_store_ctx(vm, move |store| {
        let init = if matches!(
            table.ty(store.as_context()).element().heap_type(),
            wasmtime::HeapType::Func
        ) {
            Ref::Func(None)
        } else {
            Ref::Extern(None)
        };
        table.grow(store, delta, init).map_err(|e| e.to_string())
    })?
    .map_err(|e| range_error(&format!("Table.grow error: {e}")))?;
    Ok(js_num(prev as f64))
}

fn wasm_global_ctor(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let desc = arg(args, 0)
        .as_handle()
        .ok_or_else(|| type_error("Global descriptor must be an object"))?;
    let ty_val = vm.get_property(JsValue::from_handle(desc), "value")?;
    let val_type = match vm.format_value(ty_val).as_str() {
        "i32" => ValType::I32,
        "i64" => ValType::I64,
        "f32" => ValType::F32,
        "f64" => ValType::F64,
        other => {
            return Err(type_error(&format!(
                "unsupported Global value type: {other}"
            )));
        }
    };
    let mut_val = vm.get_property(JsValue::from_handle(desc), "mutable")?;
    let mutability = if vm.is_truthy(mut_val) {
        Mutability::Var
    } else {
        Mutability::Const
    };
    let init = js_to_wasm_val(vm, arg(args, 1), &val_type);
    let global = with_store(vm, |store| {
        Global::new(store, GlobalType::new(val_type, mutability), init)
            .map_err(|e| type_error(&format!("Global error: {e}")))
    })?;
    Ok(JsValue::from_handle(build_global_object(vm, global)?))
}

pub(super) fn build_global_object(vm: &mut Vm, global: Global) -> EcmaResult<Handle> {
    let proto = get_vm_data::<WasmRuntimeData>(vm).map(|r| r.global_proto);
    let obj = alloc_object_with_proto(vm, proto)?;
    vm.set_host_data(obj, Box::new(WasmGlobalData { global }))?;
    define_accessor(
        vm,
        obj,
        "value",
        Some(Box::new(wasm_global_get_value)),
        Some(Box::new(wasm_global_set_value)),
    )?;
    define_method(vm, obj, "valueOf", Box::new(wasm_global_get_value))?;
    Ok(obj)
}

fn wasm_global_get_value(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let global = get_this_data::<WasmGlobalData>(vm, this)
        .map(|d| d.global)
        .ok_or_else(|| type_error("invalid WebAssembly.Global"))?;
    let val = with_store_ctx(vm, move |store| global.get(store))?;
    Ok(wasm_val_to_js(&val))
}

fn wasm_global_set_value(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let global = get_this_data::<WasmGlobalData>(vm, this)
        .map(|d| d.global)
        .ok_or_else(|| type_error("invalid WebAssembly.Global"))?;
    let ty = with_store_ctx(vm, move |store| {
        global.ty(store.as_context()).content().clone()
    })?;
    let val = js_to_wasm_val(vm, arg(args, 0), &ty);
    with_store_ctx(vm, move |store| {
        global.set(store, val).map_err(|e| e.to_string())
    })?
    .map_err(|e| type_error(&format!("Global.set error: {e}")))?;
    Ok(js_undef())
}

fn compile_module_from_bytes(vm: &Vm, bytes: &[u8]) -> EcmaResult<Module> {
    let engine = get_vm_data::<WasmRuntimeData>(vm)
        .ok_or_else(|| type_error("WebAssembly not initialized"))?
        .engine
        .clone();
    Module::new(&engine, bytes).map_err(|e| EcmaError::Thrown(format!("CompileError: {e}")))
}

fn build_module_object(vm: &mut Vm, module: Module) -> EcmaResult<Handle> {
    let proto = get_vm_data::<WasmRuntimeData>(vm).map(|r| r.module_proto);
    let obj = alloc_object_with_proto(vm, proto)?;
    vm.set_host_data(obj, Box::new(WasmModuleData { module }))?;
    Ok(obj)
}

fn wasm_module_ctor(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let bytes = extract_wasm_bytes(vm, arg(args, 0))?;
    let module = compile_module_from_bytes(vm, &bytes)?;
    Ok(JsValue::from_handle(build_module_object(vm, module)?))
}

fn wasm_compile(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let res = extract_wasm_bytes(vm, arg(args, 0)).and_then(|b| compile_module_from_bytes(vm, &b));
    match res {
        Ok(m) => {
            let mod_obj = build_module_object(vm, m)?;
            make_resolved_promise(vm, JsValue::from_handle(mod_obj))
        }
        Err(e) => {
            let reason = js_str(vm, &e.to_string())?;
            make_rejected_promise(vm, reason)
        }
    }
}

fn wasm_instantiate(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let src = arg(args, 0);
    let imports = args.get(1).copied();
    if let Some(h) = src.as_handle()
        && let Some(md) = vm.host_data::<WasmModuleData>(h)
    {
        let module = md.module.clone();
        return match instantiate_module(vm, &module, imports) {
            Ok(inst) => make_resolved_promise(vm, JsValue::from_handle(inst)),
            Err(e) => {
                let reason = js_str(vm, &e.to_string())?;
                make_rejected_promise(vm, reason)
            }
        };
    }
    let res = extract_wasm_bytes(vm, src).and_then(|bytes| {
        let module = compile_module_from_bytes(vm, &bytes)?;
        let inst_obj = instantiate_module(vm, &module, imports)?;
        let mod_obj = build_module_object(vm, module)?;
        let pair = alloc_object(vm)?;
        vm.define_property(
            pair,
            "module",
            JsValue::from_handle(mod_obj),
            PropertyAttributes::new(true, true, true),
        )?;
        vm.define_property(
            pair,
            "instance",
            JsValue::from_handle(inst_obj),
            PropertyAttributes::new(true, true, true),
        )?;
        Ok(pair)
    });
    match res {
        Ok(pair) => make_resolved_promise(vm, JsValue::from_handle(pair)),
        Err(e) => {
            let reason = js_str(vm, &e.to_string())?;
            make_rejected_promise(vm, reason)
        }
    }
}

fn wasm_instance_ctor(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let mod_obj = arg(args, 0)
        .as_handle()
        .ok_or_else(|| type_error("Instance requires WebAssembly.Module"))?;
    let module = vm
        .host_data::<WasmModuleData>(mod_obj)
        .ok_or_else(|| type_error("Instance requires WebAssembly.Module"))?
        .module
        .clone();
    let inst = instantiate_module(vm, &module, args.get(1).copied())?;
    Ok(JsValue::from_handle(inst))
}
