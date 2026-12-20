//! `WebAssembly.Instance` linking, native math imports, and exported function calls.

use std::sync::{Mutex, mpsc};

use boa_engine::object::{FunctionObjectBuilder, ObjectInitializer};
use boa_engine::property::Attribute;
use boa_engine::{
    Context, JsArgs, JsNativeError, JsObject, JsResult, JsString, JsValue, NativeFunction,
    js_string,
};
use boa_gc::{Gc, GcRefCell};
use wasmtime::{
    Caller, Extern, ExternType, Func, FuncType, Global, Instance, Memory, Module, Ref, Table, Val,
    ValType,
};

use super::install::{
    HostArg, HostChannel, WASM_FUEL_BUDGET, WasmFuncData, WasmGlobalData, WasmMemoryData,
    WasmRuntimeData, WasmStoreState, WasmTableData, WorkerMsg, build_global_object,
    build_memory_object, build_table_object, create_configured_store, refresh_js_memory_buffer,
    sync_js_to_wasm_memory, with_store,
};

fn resolve_import_value(
    imports_arg: Option<&JsValue>,
    mod_name: &str,
    field_name: &str,
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let Some(root) = imports_arg.and_then(JsValue::as_object) else {
        return Ok(JsValue::undefined());
    };
    let ns = root.get(JsString::from(mod_name), ctx)?;
    if let Some(ns_obj) = ns.as_object() {
        return ns_obj.get(JsString::from(field_name), ctx);
    }
    if let Some((a, b)) = mod_name.split_once('.') {
        let outer = root.get(JsString::from(a), ctx)?;
        if let Some(outer_obj) = outer.as_object() {
            let inner = outer_obj.get(JsString::from(b), ctx)?;
            if let Some(inner_obj) = inner.as_object() {
                return inner_obj.get(JsString::from(field_name), ctx);
            }
        }
    }
    Ok(JsValue::undefined())
}

fn resolve_import_extern(
    mod_name: &str,
    name: &str,
    ty: ExternType,
    val: &JsValue,
    memories: &mut Vec<JsObject>,
    callbacks: &mut Vec<JsObject>,
    ctx: &mut Context,
) -> JsResult<Extern> {
    Ok(match ty {
        ExternType::Memory(mt) => {
            if let Some(obj) = val.as_object()
                && let Some(md) = obj.downcast_ref::<WasmMemoryData>()
            {
                let mem = md.memory;
                sync_js_to_wasm_memory(&obj, ctx)?;
                memories.push(obj.clone());
                Extern::Memory(mem)
            } else {
                let mem = with_store(ctx, |s| {
                    Memory::new(s, mt)
                        .map_err(|e| JsNativeError::error().with_message(e.to_string()).into())
                })?;
                Extern::Memory(mem)
            }
        }
        ExternType::Table(tt) => {
            if let Some(obj) = val.as_object()
                && let Some(td) = obj.downcast_ref::<WasmTableData>()
            {
                Extern::Table(td.table)
            } else {
                let tbl = with_store(ctx, |s| {
                    let init = if matches!(tt.element().heap_type(), wasmtime::HeapType::Func) {
                        Ref::Func(None)
                    } else {
                        Ref::Extern(None)
                    };
                    Table::new(s, tt, init)
                        .map_err(|e| JsNativeError::error().with_message(e.to_string()).into())
                })?;
                Extern::Table(tbl)
            }
        }
        ExternType::Global(gt) => {
            if let Some(obj) = val.as_object()
                && let Some(gd) = obj.downcast_ref::<WasmGlobalData>()
            {
                Extern::Global(gd.global)
            } else {
                let wv = js_to_wasm_val(val, gt.content(), ctx)?;
                let g = with_store(ctx, |s| {
                    Global::new(s, gt, wv)
                        .map_err(|e| JsNativeError::error().with_message(e.to_string()).into())
                })?;
                Extern::Global(g)
            }
        }
        ExternType::Func(ft) => {
            Extern::Func(bind_import_func(mod_name, name, ft, val, callbacks, ctx)?)
        }
        ExternType::Tag(_) => {
            return Err(JsNativeError::error()
                .with_message("LinkError: WebAssembly.Tag imports are unsupported")
                .into());
        }
    })
}

pub(super) fn instantiate_module(
    module: &Module,
    imports_arg: Option<&JsValue>,
    ctx: &mut Context,
) -> JsResult<JsObject> {
    let mut externs = Vec::new();
    let mut memories = Vec::new();
    let mut callbacks = Vec::new();

    for imp in module.imports() {
        let val = resolve_import_value(imports_arg, imp.module(), imp.name(), ctx)?;
        let ext = resolve_import_extern(
            imp.module(),
            imp.name(),
            imp.ty(),
            &val,
            &mut memories,
            &mut callbacks,
            ctx,
        )?;
        externs.push(ext);
    }

    let instance = with_store(ctx, |store| {
        let _ = store.set_fuel(WASM_FUEL_BUDGET);
        Instance::new(store, module, &externs).map_err(|e| {
            JsNativeError::error()
                .with_message(format!("LinkError: {e}"))
                .into()
        })
    })?;

    let mut exported_func_data = Vec::new();
    let exports_obj = ObjectInitializer::new(ctx).build();
    let export_names: Vec<String> = module.exports().map(|e| e.name().to_owned()).collect();
    for name in export_names {
        let Some(ext) = with_store(ctx, |s| Ok(instance.get_export(s, &name)))? else {
            continue;
        };
        let js_val: JsValue = match ext {
            Extern::Memory(m) => {
                let obj = build_memory_object(m, ctx);
                memories.push(obj.clone());
                obj.into()
            }
            Extern::Table(t) => build_table_object(t, ctx).into(),
            Extern::Global(g) => build_global_object(g, ctx).into(),
            Extern::Func(f) => {
                let (obj, fd) = build_wasm_func_object(f, Vec::new(), callbacks.clone(), ctx);
                exported_func_data.push(fd);
                obj.into()
            }
            _ => JsValue::undefined(),
        };
        exports_obj.set(JsString::from(name), js_val, false, ctx)?;
    }
    for fd in exported_func_data {
        if let Ok(mut slot) = fd.memories.try_borrow_mut() {
            slot.clone_from(&memories);
        }
    }
    Ok(ObjectInitializer::new(ctx)
        .property(
            js_string!("exports"),
            exports_obj,
            Attribute::READONLY | Attribute::ENUMERABLE,
        )
        .build())
}

pub(super) fn read_wasm_func_from_value(val: &JsValue, ctx: &mut Context) -> Option<Func> {
    let obj = val.as_object()?;
    if let Some(fd) = obj.downcast_ref::<WasmFuncData>() {
        return Some(fd.func);
    }
    let inner = obj.get(js_string!("__axp_wasm_fn"), ctx).ok()?;
    inner
        .as_object()
        .and_then(|o| o.downcast_ref::<WasmFuncData>().map(|d| d.func))
}

fn bind_import_func(
    mod_name: &str,
    name: &str,
    ft: FuncType,
    val: &JsValue,
    callbacks: &mut Vec<JsObject>,
    ctx: &mut Context,
) -> JsResult<Func> {
    if let Some(f) = read_wasm_func_from_value(val, ctx) {
        return Ok(f);
    }
    if (mod_name == "global.Math" || mod_name == "Math")
        && let Some(math_name) = owned_math_name(name)
    {
        return with_store(ctx, |store| {
            Ok(Func::new(store, ft, move |_caller, params, results| {
                if let Some(out) = eval_native_math(math_name, params)
                    && let Some(dst) = results.first_mut()
                {
                    *dst = out;
                }
                Ok(())
            }))
        });
    }
    if let Some(obj) = val.as_object()
        && obj.is_callable()
    {
        let cb_id = callbacks.len();
        callbacks.push(obj);
        let result_tys: Vec<ValType> = ft.results().collect();
        return with_store(ctx, |store| {
            Ok(Func::new(
                store,
                ft,
                move |caller: Caller<'_, WasmStoreState>, params, results| {
                    let Some(host) = caller.data().host.as_ref() else {
                        return Ok(());
                    };
                    let args = params.iter().map(HostArg::from_val).collect();
                    host.req_tx
                        .send(WorkerMsg::Call {
                            cb_id,
                            args,
                            result_tys: result_tys.clone(),
                        })
                        .map_err(|_| wasmtime::Error::msg("host channel closed"))?;
                    let reply = host
                        .resp_rx
                        .lock()
                        .map_err(|_| wasmtime::Error::msg("host channel poisoned"))?
                        .recv()
                        .map_err(|_| wasmtime::Error::msg("host reply closed"))?
                        .map_err(wasmtime::Error::msg)?;
                    for (i, dst) in results.iter_mut().enumerate() {
                        if let (Some(a), Some(ty)) = (reply.get(i), result_tys.get(i)) {
                            *dst = a.to_val(ty);
                        }
                    }
                    Ok(())
                },
            ))
        });
    }
    let label = format!("{mod_name}.{name}");
    with_store(ctx, |store| {
        Ok(Func::new(store, ft, move |_caller, _params, _results| {
            Err(wasmtime::Error::msg(format!("missing import {label}")))
        }))
    })
}

fn owned_math_name(name: &str) -> Option<&'static str> {
    match name {
        "sin" => Some("sin"),
        "cos" => Some("cos"),
        "tan" => Some("tan"),
        "asin" => Some("asin"),
        "acos" => Some("acos"),
        "atan" => Some("atan"),
        "atan2" => Some("atan2"),
        "exp" => Some("exp"),
        "log" => Some("log"),
        "pow" => Some("pow"),
        "sqrt" => Some("sqrt"),
        "ceil" => Some("ceil"),
        "floor" => Some("floor"),
        "trunc" => Some("trunc"),
        "abs" => Some("abs"),
        "round" => Some("round"),
        "min" => Some("min"),
        "max" => Some("max"),
        "fround" => Some("fround"),
        _ => None,
    }
}

fn eval_native_math(name: &str, params: &[Val]) -> Option<Val> {
    let f = |i: usize| -> f64 {
        match params.get(i) {
            Some(Val::F64(b)) => f64::from_bits(*b),
            Some(Val::F32(b)) => f64::from(f32::from_bits(*b)),
            Some(Val::I32(n)) => f64::from(*n),
            Some(Val::I64(n)) => *n as f64,
            _ => 0.0,
        }
    };
    let out = match name {
        "sin" => f(0).sin(),
        "cos" => f(0).cos(),
        "tan" => f(0).tan(),
        "asin" => f(0).asin(),
        "acos" => f(0).acos(),
        "atan" => f(0).atan(),
        "atan2" => f(0).atan2(f(1)),
        "exp" => f(0).exp(),
        "log" => f(0).ln(),
        "pow" => f(0).powf(f(1)),
        "sqrt" => f(0).sqrt(),
        "ceil" => f(0).ceil(),
        "floor" => f(0).floor(),
        "trunc" => f(0).trunc(),
        "abs" => f(0).abs(),
        "round" => f(0).round(),
        "min" => f(0).min(f(1)),
        "max" => f(0).max(f(1)),
        "fround" => f64::from(f(0) as f32),
        _ => return None,
    };
    Some(Val::F64(out.to_bits()))
}

pub(super) fn build_wasm_func_object(
    func: Func,
    memories: Vec<JsObject>,
    callbacks: Vec<JsObject>,
    ctx: &mut Context,
) -> (JsObject, WasmFuncData) {
    let data = WasmFuncData {
        func,
        memories: Gc::new(GcRefCell::new(memories)),
        callbacks: Gc::new(GcRefCell::new(callbacks)),
    };
    let native = NativeFunction::from_copy_closure_with_captures(
        |_this, args, fd, ctx| invoke_wasm_func(fd, args, ctx),
        data.clone(),
    );
    let f = FunctionObjectBuilder::new(ctx.realm(), native)
        .name(js_string!("wasmExport"))
        .length(0)
        .constructor(false)
        .build();
    let obj: JsObject = f.into();
    let tag = ObjectInitializer::with_native_data(data.clone(), ctx).build();
    let _ = obj.set(js_string!("__axp_wasm_fn"), tag, false, ctx);
    (obj, data)
}

pub(super) fn default_val(ty: &ValType) -> Val {
    match ty {
        ValType::I32 => Val::I32(0),
        ValType::I64 => Val::I64(0),
        ValType::F32 => Val::F32(0),
        ValType::F64 => Val::F64(0),
        ValType::Ref(rt) if matches!(rt.heap_type(), wasmtime::HeapType::Func) => {
            Val::FuncRef(None)
        }
        _ => Val::ExternRef(None),
    }
}

pub(super) fn js_to_wasm_val(val: &JsValue, ty: &ValType, ctx: &mut Context) -> JsResult<Val> {
    Ok(match ty {
        ValType::I32 => Val::I32(val.to_i32(ctx)?),
        ValType::I64 => Val::I64(val.to_number(ctx)? as i64),
        ValType::F32 => Val::F32((val.to_number(ctx)? as f32).to_bits()),
        ValType::F64 => Val::F64(val.to_number(ctx)?.to_bits()),
        ValType::Ref(rt) if matches!(rt.heap_type(), wasmtime::HeapType::Func) => {
            Val::FuncRef(None)
        }
        _ => Val::ExternRef(None),
    })
}

pub(super) fn wasm_val_to_js(val: &Val) -> JsValue {
    match *val {
        Val::I32(n) => JsValue::from(n),
        Val::I64(n) => JsValue::from(n as f64),
        Val::F32(bits) => JsValue::from(f64::from(f32::from_bits(bits))),
        Val::F64(bits) => JsValue::from(f64::from_bits(bits)),
        Val::FuncRef(None) | Val::ExternRef(None) => JsValue::null(),
        _ => JsValue::undefined(),
    }
}

fn invoke_wasm_func(fd: &WasmFuncData, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let memories: Vec<JsObject> = fd
        .memories
        .try_borrow()
        .map(|m| m.clone())
        .unwrap_or_default();
    let callbacks: Vec<JsObject> = fd
        .callbacks
        .try_borrow()
        .map(|c| c.clone())
        .unwrap_or_default();
    for mem in &memories {
        sync_js_to_wasm_memory(mem, ctx)?;
    }
    let ft = with_store(ctx, |s| Ok(fd.func.ty(s)))?;
    let mut w_args = Vec::new();
    for (i, ty) in ft.params().enumerate() {
        w_args.push(js_to_wasm_val(args.get_or_undefined(i), &ty, ctx)?);
    }
    let mut w_res: Vec<Val> = ft.results().map(|t| default_val(&t)).collect();
    let func = fd.func;
    let res = if callbacks.is_empty() {
        with_store(ctx, |store| {
            let _ = store.set_fuel(WASM_FUEL_BUDGET);
            func.call(store, &w_args, &mut w_res).map_err(|e| {
                JsNativeError::error()
                    .with_message(format!("RuntimeError: {e}"))
                    .into()
            })
        })
    } else {
        invoke_with_callbacks(func, w_args, &mut w_res, &callbacks, ctx)
    };
    for mem in &memories {
        let _ = refresh_js_memory_buffer(mem, ctx);
    }
    res?;
    Ok(match w_res.first() {
        Some(v) => wasm_val_to_js(v),
        None => JsValue::undefined(),
    })
}

fn marshal_js_callback_reply(
    val: &JsValue,
    result_tys: &[ValType],
    ctx: &mut Context,
) -> Result<Vec<HostArg>, String> {
    match result_tys {
        [] => Ok(Vec::new()),
        [ty] => {
            let wv = js_to_wasm_val(val, ty, ctx).map_err(|e| e.to_string())?;
            Ok(vec![HostArg::from_val(&wv)])
        }
        tys => {
            let obj = val.as_object().ok_or_else(|| {
                "expected array-like return value for multi-value callback".to_owned()
            })?;
            let mut out = Vec::with_capacity(tys.len());
            for (i, ty) in tys.iter().enumerate() {
                let elem = obj.get(i as u32, ctx).map_err(|e| e.to_string())?;
                let wv = js_to_wasm_val(&elem, ty, ctx).map_err(|e| e.to_string())?;
                out.push(HostArg::from_val(&wv));
            }
            Ok(out)
        }
    }
}

fn invoke_with_callbacks(
    func: Func,
    w_args: Vec<Val>,
    w_res: &mut [Val],
    callbacks: &[JsObject],
    ctx: &mut Context,
) -> JsResult<()> {
    let rt = ctx
        .get_data::<WasmRuntimeData>()
        .ok_or_else(|| JsNativeError::error().with_message("WebAssembly not initialized"))?
        .clone();
    let mut store = rt
        .store
        .try_borrow_mut()
        .map_err(|_| JsNativeError::error().with_message("WebAssembly store re-entrancy"))?
        .take()
        .ok_or_else(|| JsNativeError::error().with_message("WebAssembly store busy"))?;
    let (req_tx, req_rx) = mpsc::channel();
    let (resp_tx, resp_rx) = mpsc::channel();
    store.data_mut().host = Some(HostChannel {
        req_tx: req_tx.clone(),
        resp_rx: Mutex::new(resp_rx),
    });
    let _ = store.set_fuel(WASM_FUEL_BUDGET);

    let out_init = w_res.to_vec();
    let (returned_store, call_res) = std::thread::scope(|s| {
        let handle = s.spawn(move || {
            let mut out = out_init;
            let r = func.call(&mut store, &w_args, &mut out);
            let _ = req_tx.send(WorkerMsg::Done);
            (store, out, r)
        });
        while let Ok(msg) = req_rx.recv() {
            match msg {
                WorkerMsg::Done => break,
                WorkerMsg::Call {
                    cb_id,
                    args,
                    result_tys,
                } => {
                    let reply = match callbacks.get(cb_id) {
                        Some(cb) => {
                            let js_args: Vec<JsValue> = args.iter().map(|a| a.to_js()).collect();
                            match cb.call(&JsValue::undefined(), &js_args, ctx) {
                                Ok(v) => marshal_js_callback_reply(&v, &result_tys, ctx),
                                Err(e) => Err(e.to_string()),
                            }
                        }
                        None => Err("invalid callback id".to_owned()),
                    };
                    if resp_tx.send(reply).is_err() {
                        break;
                    }
                }
            }
        }
        match handle.join() {
            Ok((st, out, r)) => {
                w_res.copy_from_slice(&out);
                (
                    Some(st),
                    r.map_err(|e| {
                        JsNativeError::error()
                            .with_message(format!("RuntimeError: {e}"))
                            .into()
                    }),
                )
            }
            Err(_) => (
                None,
                Err(JsNativeError::error()
                    .with_message("wasm worker panicked")
                    .into()),
            ),
        }
    });
    let mut restored_store = returned_store.unwrap_or_else(|| create_configured_store(&rt.engine));
    restored_store.data_mut().host = None;
    if let Ok(mut slot) = rt.store.try_borrow_mut() {
        *slot = Some(restored_store);
    }
    call_res
}
