//! `WebAssembly` runtime initialization, `Memory`, `Table`, `Global`, `Module`, and `compile`/`instantiate`.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Mutex, mpsc};

use boa_engine::object::builtins::{AlignedVec, JsArrayBuffer, JsPromise, JsTypedArray};
use boa_engine::object::{FunctionObjectBuilder, ObjectInitializer};
use boa_engine::property::Attribute;
use boa_engine::{
    Context, Finalize, JsArgs, JsData, JsNativeError, JsObject, JsResult, JsString, JsValue,
    NativeFunction, Source, Trace, js_string,
};
use boa_gc::{Gc, GcRefCell};
use wasmtime::{
    Config, Engine, Func, Global, GlobalType, Memory, MemoryType, Module, Mutability, Ref, RefType,
    Store, StoreLimits, StoreLimitsBuilder, Table, TableType, Val, ValType,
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
            Self::I32(n) => JsValue::from(n),
            Self::I64(n) => JsValue::from(n as f64),
            Self::F32(bits) => JsValue::from(f64::from(f32::from_bits(bits))),
            Self::F64(bits) => JsValue::from(f64::from_bits(bits)),
            Self::Null => JsValue::null(),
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

pub(super) enum WorkerMsg {
    Call {
        cb_id: usize,
        args: Vec<HostArg>,
        result_tys: Vec<ValType>,
    },
    Done,
}

pub(super) struct HostChannel {
    pub(super) req_tx: mpsc::Sender<WorkerMsg>,
    pub(super) resp_rx: Mutex<mpsc::Receiver<Result<Vec<HostArg>, String>>>,
}

pub(super) struct WasmStoreState {
    limits: StoreLimits,
    pub(super) host: Option<HostChannel>,
}

#[derive(Clone, Trace, Finalize, JsData)]
pub(super) struct WasmRuntimeData {
    #[unsafe_ignore_trace]
    pub(super) engine: Engine,
    #[unsafe_ignore_trace]
    pub(super) store: Rc<RefCell<Option<Store<WasmStoreState>>>>,
}

#[derive(Clone, Trace, Finalize, JsData)]
pub(super) struct WasmMemoryData {
    #[unsafe_ignore_trace]
    pub(super) memory: Memory,
    pub(super) cached_buffer: Gc<GcRefCell<Option<JsObject>>>,
}

#[derive(Clone, Trace, Finalize, JsData)]
pub(super) struct WasmTableData {
    #[unsafe_ignore_trace]
    pub(super) table: Table,
}

#[derive(Clone, Trace, Finalize, JsData)]
pub(super) struct WasmGlobalData {
    #[unsafe_ignore_trace]
    pub(super) global: Global,
}

#[derive(Clone, Trace, Finalize, JsData)]
pub(super) struct WasmModuleData {
    #[unsafe_ignore_trace]
    pub(super) module: Module,
}

#[derive(Clone, Trace, Finalize, JsData)]
pub(super) struct WasmFuncData {
    #[unsafe_ignore_trace]
    pub(super) func: Func,
    pub(super) memories: Gc<GcRefCell<Vec<JsObject>>>,
    pub(super) callbacks: Gc<GcRefCell<Vec<JsObject>>>,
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

/// Register the global `WebAssembly` object and constructors on `context`.
pub(crate) fn install_wasm_api(context: &mut Context) -> JsResult<()> {
    let mut cfg = Config::new();
    cfg.consume_fuel(true);
    let engine = Engine::new(&cfg)
        .map_err(|e| JsNativeError::error().with_message(format!("wasmtime init error: {e}")))?;
    let store = create_configured_store(&engine);
    context.insert_data(WasmRuntimeData {
        engine,
        store: Rc::new(RefCell::new(Some(store))),
    });

    let mem_ctor = make_ctor(context, "Memory", 1, wasm_memory_ctor);
    let tbl_ctor = make_ctor(context, "Table", 1, wasm_table_ctor);
    let mod_ctor = make_ctor(context, "Module", 1, wasm_module_ctor);
    let inst_ctor = make_ctor(context, "Instance", 1, wasm_instance_ctor);
    let glb_ctor = make_ctor(context, "Global", 1, wasm_global_ctor);

    let wasm_obj = ObjectInitializer::new(context)
        .property(js_string!("Memory"), mem_ctor, Attribute::all())
        .property(js_string!("Table"), tbl_ctor, Attribute::all())
        .property(js_string!("Module"), mod_ctor, Attribute::all())
        .property(js_string!("Instance"), inst_ctor, Attribute::all())
        .property(js_string!("Global"), glb_ctor, Attribute::all())
        .function(
            NativeFunction::from_fn_ptr(wasm_compile),
            js_string!("compile"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(wasm_instantiate),
            js_string!("instantiate"),
            1,
        )
        .build();

    context.register_global_property(
        js_string!("WebAssembly"),
        wasm_obj.clone(),
        Attribute::all(),
    )?;
    if let Ok(win_val) = context.global_object().get(js_string!("window"), context)
        && let Some(win_obj) = win_val.as_object()
    {
        let _ = win_obj.set(js_string!("WebAssembly"), wasm_obj, false, context);
    }
    let _ = context.eval(Source::from_bytes(
        "WebAssembly.instantiateStreaming = function(source, imports) {\
            return Promise.resolve(source)\
                .then(function(r) { return r.arrayBuffer(); })\
                .then(function(b) { return WebAssembly.instantiate(b, imports); });\
        };",
    ));
    Ok(())
}

fn make_ctor(
    ctx: &mut Context,
    name: &str,
    len: usize,
    func: fn(&JsValue, &[JsValue], &mut Context) -> JsResult<JsValue>,
) -> JsObject {
    FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(func))
        .name(JsString::from(name))
        .length(len)
        .constructor(true)
        .build()
        .into()
}

fn make_fn(
    ctx: &mut Context,
    name: &str,
    len: usize,
    func: fn(&JsValue, &[JsValue], &mut Context) -> JsResult<JsValue>,
) -> boa_engine::object::builtins::JsFunction {
    FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(func))
        .name(JsString::from(name))
        .length(len)
        .constructor(false)
        .build()
}

pub(super) fn with_store<R>(
    ctx: &Context,
    f: impl FnOnce(&mut Store<WasmStoreState>) -> JsResult<R>,
) -> JsResult<R> {
    let rt = ctx
        .get_data::<WasmRuntimeData>()
        .ok_or_else(|| JsNativeError::error().with_message("WebAssembly not initialized"))?
        .clone();
    let mut slot = rt
        .store
        .try_borrow_mut()
        .map_err(|_| JsNativeError::error().with_message("WebAssembly store re-entrancy"))?;
    let store = slot
        .as_mut()
        .ok_or_else(|| JsNativeError::error().with_message("WebAssembly store busy"))?;
    f(store)
}

fn extract_wasm_bytes(val: &JsValue, ctx: &mut Context) -> JsResult<Vec<u8>> {
    let obj = val
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("expected BufferSource"))?;
    if let Ok(ab) = JsArrayBuffer::from_object(obj.clone()) {
        let data = ab
            .data()
            .ok_or_else(|| JsNativeError::typ().with_message("ArrayBuffer is detached"))?;
        return Ok(data.to_vec());
    }
    let typed = JsTypedArray::from_object(obj)?;
    let byte_len = typed.byte_length(ctx)?;
    let byte_off = typed.byte_offset(ctx)?;
    let buf_obj = typed
        .buffer(ctx)?
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("TypedArray buffer missing"))?;
    let ab = JsArrayBuffer::from_object(buf_obj)?;
    let data = ab
        .data()
        .ok_or_else(|| JsNativeError::typ().with_message("ArrayBuffer is detached"))?;
    let end = byte_off
        .checked_add(byte_len)
        .ok_or_else(|| JsNativeError::range().with_message("TypedArray bounds overflow"))?;
    let slice = data
        .get(byte_off..end)
        .ok_or_else(|| JsNativeError::range().with_message("TypedArray out of bounds"))?;
    Ok(slice.to_vec())
}

fn opt_u32_prop(obj: &JsObject, key: &str, ctx: &mut Context) -> JsResult<Option<u32>> {
    let v = obj.get(JsString::from(key), ctx)?;
    if v.is_undefined() || v.is_null() {
        return Ok(None);
    }
    let n = v.to_number(ctx)?;
    if !n.is_finite() || n < 0.0 || n > f64::from(u32::MAX) {
        return Err(JsNativeError::range()
            .with_message(format!("WebAssembly {key} out of range"))
            .into());
    }
    Ok(Some(n as u32))
}

fn wasm_memory_ctor(_this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let desc = args
        .get_or_undefined(0)
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("Memory descriptor must be an object"))?;
    let initial = opt_u32_prop(&desc, "initial", ctx)?.ok_or_else(|| {
        JsNativeError::typ().with_message("Memory descriptor missing initial property")
    })?;
    let maximum = opt_u32_prop(&desc, "maximum", ctx)?;
    let mem = with_store(ctx, |store| {
        Memory::new(store, MemoryType::new(initial, maximum)).map_err(|e| {
            JsNativeError::range()
                .with_message(format!("Memory alloc error: {e}"))
                .into()
        })
    })?;
    Ok(build_memory_object(mem, ctx).into())
}

fn apply_proto(obj: JsObject, name: &str, ctx: &mut Context) -> JsObject {
    if let Ok(wa) = ctx.global_object().get(js_string!("WebAssembly"), ctx)
        && let Some(proto) = wa
            .as_object()
            .and_then(|w| w.get(JsString::from(name), ctx).ok())
            .and_then(|c| c.as_object())
            .and_then(|c| c.get(js_string!("prototype"), ctx).ok())
            .and_then(|p| p.as_object())
    {
        obj.set_prototype(Some(proto));
    }
    obj
}

pub(super) fn build_memory_object(memory: Memory, ctx: &mut Context) -> JsObject {
    let buf_getter = make_fn(ctx, "get buffer", 0, wasm_memory_buffer);
    let data = WasmMemoryData {
        memory,
        cached_buffer: Gc::new(GcRefCell::new(None)),
    };
    let obj = ObjectInitializer::with_native_data(data, ctx)
        .accessor(
            js_string!("buffer"),
            Some(buf_getter),
            None,
            Attribute::CONFIGURABLE | Attribute::ENUMERABLE,
        )
        .function(
            NativeFunction::from_fn_ptr(wasm_memory_grow),
            js_string!("grow"),
            1,
        )
        .build();
    apply_proto(obj, "Memory", ctx)
}

pub(super) fn refresh_js_memory_buffer(
    mem_obj: &JsObject,
    ctx: &mut Context,
) -> JsResult<JsObject> {
    let (memory, cached) = {
        let d = mem_obj
            .downcast_ref::<WasmMemoryData>()
            .ok_or_else(|| JsNativeError::typ().with_message("invalid WebAssembly.Memory"))?;
        (
            d.memory,
            d.cached_buffer.try_borrow().ok().and_then(|g| g.clone()),
        )
    };
    let bytes = with_store(ctx, |store| Ok(memory.data(store).to_vec()))?;
    if let Some(existing) = cached
        && let Ok(ab) = JsArrayBuffer::from_object(existing.clone())
        && let Some(mut dst) = ab.data_mut()
        && dst.len() == bytes.len()
    {
        dst.copy_from_slice(&bytes);
        return Ok(existing);
    }
    let block = AlignedVec::from_iter(0, bytes.iter().copied());
    let ab = JsArrayBuffer::from_byte_block(block, ctx)?;
    let ab_obj: JsObject = ab.into();
    if let Some(d) = mem_obj.downcast_ref::<WasmMemoryData>()
        && let Ok(mut slot) = d.cached_buffer.try_borrow_mut()
    {
        *slot = Some(ab_obj.clone());
    }
    Ok(ab_obj)
}

pub(super) fn sync_js_to_wasm_memory(mem_obj: &JsObject, ctx: &Context) -> JsResult<()> {
    let (memory, cached) = {
        let Some(d) = mem_obj.downcast_ref::<WasmMemoryData>() else {
            return Ok(());
        };
        (
            d.memory,
            d.cached_buffer.try_borrow().ok().and_then(|g| g.clone()),
        )
    };
    let Some(existing) = cached else {
        return Ok(());
    };
    let Ok(ab) = JsArrayBuffer::from_object(existing) else {
        return Ok(());
    };
    let Some(src) = ab.data() else {
        return Ok(());
    };
    with_store(ctx, |store| {
        if src.len() == memory.data(&*store).len() {
            let _ = memory.write(store, 0, &src);
        }
        Ok(())
    })
}

fn wasm_memory_buffer(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let obj = this
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("invalid WebAssembly.Memory"))?;
    Ok(refresh_js_memory_buffer(&obj, ctx)?.into())
}

fn wasm_memory_grow(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let obj = this
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("invalid WebAssembly.Memory"))?;
    let memory = obj
        .downcast_ref::<WasmMemoryData>()
        .ok_or_else(|| JsNativeError::typ().with_message("invalid WebAssembly.Memory"))?
        .memory;
    let delta = args.get_or_undefined(0).to_number(ctx)?;
    if !delta.is_finite() || delta < 0.0 || delta > f64::from(u32::MAX) {
        return Err(JsNativeError::range()
            .with_message("Memory.grow delta out of range")
            .into());
    }
    sync_js_to_wasm_memory(&obj, ctx)?;
    let prev = with_store(ctx, |store| {
        memory.grow(store, delta as u64).map_err(|e| {
            JsNativeError::range()
                .with_message(format!("Memory.grow error: {e}"))
                .into()
        })
    })?;
    if let Some(d) = obj.downcast_ref::<WasmMemoryData>()
        && let Ok(mut slot) = d.cached_buffer.try_borrow_mut()
    {
        *slot = None;
    }
    let _ = refresh_js_memory_buffer(&obj, ctx)?;
    Ok(JsValue::from(prev as f64))
}

fn parse_table_ref_type(val: &JsValue, ctx: &mut Context) -> JsResult<RefType> {
    let s = val.to_string(ctx)?.to_std_string_escaped();
    match s.as_str() {
        "funcref" | "anyfunc" => Ok(RefType::FUNCREF),
        "externref" => Ok(RefType::EXTERNREF),
        other => Err(JsNativeError::typ()
            .with_message(format!("unsupported Table element type: {other}"))
            .into()),
    }
}

fn wasm_table_ctor(_this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let desc = args
        .get_or_undefined(0)
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("Table descriptor must be an object"))?;
    let elem = parse_table_ref_type(&desc.get(js_string!("element"), ctx)?, ctx)?;
    let initial = opt_u32_prop(&desc, "initial", ctx)?.ok_or_else(|| {
        JsNativeError::typ().with_message("Table descriptor missing initial property")
    })?;
    let maximum = opt_u32_prop(&desc, "maximum", ctx)?;
    let init_ref = if matches!(elem.heap_type(), wasmtime::HeapType::Func) {
        Ref::Func(None)
    } else {
        Ref::Extern(None)
    };
    let table = with_store(ctx, |store| {
        Table::new(store, TableType::new(elem, initial, maximum), init_ref).map_err(|e| {
            JsNativeError::range()
                .with_message(format!("Table alloc error: {e}"))
                .into()
        })
    })?;
    Ok(build_table_object(table, ctx).into())
}

pub(super) fn build_table_object(table: Table, ctx: &mut Context) -> JsObject {
    let len_getter = make_fn(ctx, "get length", 0, wasm_table_length);
    let obj = ObjectInitializer::with_native_data(WasmTableData { table }, ctx)
        .accessor(
            js_string!("length"),
            Some(len_getter),
            None,
            Attribute::CONFIGURABLE | Attribute::ENUMERABLE,
        )
        .function(
            NativeFunction::from_fn_ptr(wasm_table_get),
            js_string!("get"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(wasm_table_set),
            js_string!("set"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(wasm_table_grow),
            js_string!("grow"),
            1,
        )
        .build();
    apply_proto(obj, "Table", ctx)
}

fn table_from_this(this: &JsValue) -> JsResult<Table> {
    this.as_object()
        .and_then(|o| o.downcast_ref::<WasmTableData>().map(|d| d.table))
        .ok_or_else(|| {
            JsNativeError::typ()
                .with_message("invalid WebAssembly.Table")
                .into()
        })
}

fn wasm_table_length(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let table = table_from_this(this)?;
    let len = with_store(ctx, |store| Ok(table.size(store)))?;
    Ok(JsValue::from(len as f64))
}

fn require_table_u32_arg(val: &JsValue, ctx: &mut Context, label: &str) -> JsResult<u64> {
    let n = val.to_number(ctx)?;
    if !n.is_finite() || n < 0.0 || n > f64::from(u32::MAX) {
        return Err(JsNativeError::range()
            .with_message(format!("{label} out of range"))
            .into());
    }
    Ok(n as u64)
}

fn wasm_table_get(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let table = table_from_this(this)?;
    let idx = require_table_u32_arg(args.get_or_undefined(0), ctx, "Table.get index")?;
    let entry = with_store(ctx, |store| {
        table.get(store, idx).ok_or_else(|| {
            JsNativeError::range()
                .with_message("Table.get index out of bounds")
                .into()
        })
    })?;
    Ok(match entry {
        Ref::Func(Some(f)) => build_wasm_func_object(f, Vec::new(), Vec::new(), ctx)
            .0
            .into(),
        _ => JsValue::null(),
    })
}

fn wasm_table_set(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let table = table_from_this(this)?;
    let idx = require_table_u32_arg(args.get_or_undefined(0), ctx, "Table.set index")?;
    let val = args.get_or_undefined(1);
    let r = if val.is_null() || val.is_undefined() {
        Ref::Func(None)
    } else if let Some(f) = super::instance::read_wasm_func_from_value(val, ctx) {
        Ref::Func(Some(f))
    } else {
        return Err(JsNativeError::typ()
            .with_message("Table.set requires null or exported WebAssembly function")
            .into());
    };
    with_store(ctx, |store| {
        table.set(store, idx, r).map_err(|e| {
            JsNativeError::range()
                .with_message(format!("Table.set error: {e}"))
                .into()
        })
    })?;
    Ok(JsValue::undefined())
}

fn wasm_table_grow(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let table = table_from_this(this)?;
    let delta = require_table_u32_arg(args.get_or_undefined(0), ctx, "Table.grow delta")?;
    let prev = with_store(ctx, |store| {
        let init = if matches!(
            table.ty(&*store).element().heap_type(),
            wasmtime::HeapType::Func
        ) {
            Ref::Func(None)
        } else {
            Ref::Extern(None)
        };
        table.grow(store, delta, init).map_err(|e| {
            JsNativeError::range()
                .with_message(format!("Table.grow error: {e}"))
                .into()
        })
    })?;
    Ok(JsValue::from(prev as f64))
}

fn wasm_global_ctor(_this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let desc = args
        .get_or_undefined(0)
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("Global descriptor must be an object"))?;
    let val_type = match desc
        .get(js_string!("value"), ctx)?
        .to_string(ctx)?
        .to_std_string_escaped()
        .as_str()
    {
        "i32" => ValType::I32,
        "i64" => ValType::I64,
        "f32" => ValType::F32,
        "f64" => ValType::F64,
        other => {
            return Err(JsNativeError::typ()
                .with_message(format!("unsupported Global value type: {other}"))
                .into());
        }
    };
    let mutability = if desc.get(js_string!("mutable"), ctx)?.to_boolean() {
        Mutability::Var
    } else {
        Mutability::Const
    };
    let init = js_to_wasm_val(args.get_or_undefined(1), &val_type, ctx)?;
    let global = with_store(ctx, |store| {
        Global::new(store, GlobalType::new(val_type, mutability), init).map_err(|e| {
            JsNativeError::typ()
                .with_message(format!("Global error: {e}"))
                .into()
        })
    })?;
    Ok(build_global_object(global, ctx).into())
}

pub(super) fn build_global_object(global: Global, ctx: &mut Context) -> JsObject {
    let g = make_fn(ctx, "get value", 0, wasm_global_get_value);
    let s = make_fn(ctx, "set value", 1, wasm_global_set_value);
    let obj = ObjectInitializer::with_native_data(WasmGlobalData { global }, ctx)
        .accessor(
            js_string!("value"),
            Some(g),
            Some(s),
            Attribute::CONFIGURABLE | Attribute::ENUMERABLE,
        )
        .function(
            NativeFunction::from_fn_ptr(wasm_global_get_value),
            js_string!("valueOf"),
            0,
        )
        .build();
    apply_proto(obj, "Global", ctx)
}

fn wasm_global_get_value(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let global = this
        .as_object()
        .and_then(|o| o.downcast_ref::<WasmGlobalData>().map(|d| d.global))
        .ok_or_else(|| JsNativeError::typ().with_message("invalid WebAssembly.Global"))?;
    let val = with_store(ctx, |store| Ok(global.get(store)))?;
    Ok(wasm_val_to_js(&val))
}

fn wasm_global_set_value(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let global = this
        .as_object()
        .and_then(|o| o.downcast_ref::<WasmGlobalData>().map(|d| d.global))
        .ok_or_else(|| JsNativeError::typ().with_message("invalid WebAssembly.Global"))?;
    let ty = with_store(ctx, |store| Ok(global.ty(store).content().clone()))?;
    let val = js_to_wasm_val(args.get_or_undefined(0), &ty, ctx)?;
    with_store(ctx, |store| {
        global.set(store, val).map_err(|e| {
            JsNativeError::typ()
                .with_message(format!("Global.set error: {e}"))
                .into()
        })
    })?;
    Ok(JsValue::undefined())
}

fn compile_module_from_bytes(bytes: &[u8], ctx: &Context) -> JsResult<Module> {
    let engine = ctx
        .get_data::<WasmRuntimeData>()
        .ok_or_else(|| JsNativeError::error().with_message("WebAssembly not initialized"))?
        .engine
        .clone();
    Module::new(&engine, bytes).map_err(|e| {
        JsNativeError::error()
            .with_message(format!("CompileError: {e}"))
            .into()
    })
}

fn build_module_object(module: Module, ctx: &mut Context) -> JsObject {
    let obj = ObjectInitializer::with_native_data(WasmModuleData { module }, ctx).build();
    apply_proto(obj, "Module", ctx)
}

fn wasm_module_ctor(_this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let bytes = extract_wasm_bytes(args.get_or_undefined(0), ctx)?;
    let module = compile_module_from_bytes(&bytes, ctx)?;
    Ok(build_module_object(module, ctx).into())
}

fn wasm_compile(_this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let res = extract_wasm_bytes(args.get_or_undefined(0), ctx)
        .and_then(|b| compile_module_from_bytes(&b, ctx));
    Ok(match res {
        Ok(m) => JsPromise::resolve(build_module_object(m, ctx), ctx).into(),
        Err(e) => JsPromise::reject(e, ctx).into(),
    })
}

fn wasm_instantiate(_this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let src = args.get_or_undefined(0);
    let imports = args.get(1);
    if let Some(obj) = src.as_object()
        && let Some(md) = obj.downcast_ref::<WasmModuleData>()
    {
        let module = md.module.clone();
        return Ok(match instantiate_module(&module, imports, ctx) {
            Ok(inst) => JsPromise::resolve(apply_proto(inst, "Instance", ctx), ctx).into(),
            Err(e) => JsPromise::reject(e, ctx).into(),
        });
    }
    let res = extract_wasm_bytes(src, ctx).and_then(|bytes| {
        let module = compile_module_from_bytes(&bytes, ctx)?;
        let inst_obj = apply_proto(instantiate_module(&module, imports, ctx)?, "Instance", ctx);
        let mod_obj = build_module_object(module, ctx);
        let pair = ObjectInitializer::new(ctx)
            .property(js_string!("module"), mod_obj, Attribute::all())
            .property(js_string!("instance"), inst_obj, Attribute::all())
            .build();
        Ok(pair)
    });
    Ok(match res {
        Ok(pair) => JsPromise::resolve(pair, ctx).into(),
        Err(e) => JsPromise::reject(e, ctx).into(),
    })
}

fn wasm_instance_ctor(_this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let mod_obj = args
        .get_or_undefined(0)
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("Instance requires WebAssembly.Module"))?;
    let module = mod_obj
        .downcast_ref::<WasmModuleData>()
        .ok_or_else(|| JsNativeError::typ().with_message("Instance requires WebAssembly.Module"))?
        .module
        .clone();
    Ok(apply_proto(
        instantiate_module(&module, args.get(1), ctx)?,
        "Instance",
        ctx,
    )
    .into())
}
