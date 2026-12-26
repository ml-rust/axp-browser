//! `WebAssembly.Instance` linking, native math imports, and exported function calls.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex, mpsc};

use ecmar::value::HeapKind;
use ecmar::{EcmaError, EcmaResult, Handle, JsValue, PropertyAttributes, Vm};
use wasmtime::{
    AsContextMut, Caller, Extern, ExternType, Func, FuncType, Global, Instance, Memory, Module,
    Ref, Table, Val, ValType,
};

use crate::js::ecmar_rt::{
    alloc_object, alloc_object_with_proto, arg, get_vm_data, js_null, js_num, js_str, js_undef,
    pin_internal_gc_root, set_prop, type_error,
};

use super::install::{
    ActiveHost, HostArg, HostChannel, HostMsg, WASM_FUEL_BUDGET, WasmFuncData, WasmGlobalData,
    WasmRuntimeData, WasmStoreState, WasmTableData, WorkerMsg, build_global_object,
    build_table_object, create_configured_store, ensure_wasm_ready, has_active_host, with_store,
    with_store_ctx,
};
use super::memory::{
    WasmMemoryData, build_memory_object, mark_wasm_memory_dirty, sync_js_to_wasm_memory,
};

fn is_callable(val: JsValue) -> bool {
    val.as_handle().is_some_and(|h| {
        matches!(
            h.kind(),
            HeapKind::Function | HeapKind::NativeFn | HeapKind::Proxy
        )
    })
}

fn resolve_import_value(
    vm: &mut Vm,
    imports_arg: Option<JsValue>,
    mod_name: &str,
    field_name: &str,
) -> EcmaResult<JsValue> {
    let Some(root) = imports_arg.and_then(JsValue::as_handle) else {
        return Ok(js_undef());
    };
    let ns = vm.get_property(JsValue::from_handle(root), mod_name)?;
    if ns.as_handle().is_some() {
        return vm.get_property(ns, field_name);
    }
    if let Some((a, b)) = mod_name.split_once('.') {
        let outer = vm.get_property(JsValue::from_handle(root), a)?;
        if outer.as_handle().is_some() {
            let inner = vm.get_property(outer, b)?;
            if inner.as_handle().is_some() {
                return vm.get_property(inner, field_name);
            }
        }
    }
    Ok(js_undef())
}

fn resolve_import_extern(
    vm: &mut Vm,
    mod_name: &str,
    name: &str,
    ty: ExternType,
    val: JsValue,
    memories: &mut Vec<Handle>,
    callbacks: &mut Vec<JsValue>,
) -> EcmaResult<Extern> {
    Ok(match ty {
        ExternType::Memory(mt) => {
            if let Some(obj) = val.as_handle()
                && let Some(md) = vm.host_data::<WasmMemoryData>(obj)
            {
                let mem = md.memory;
                sync_js_to_wasm_memory(vm, obj)?;
                memories.push(obj);
                Extern::Memory(mem)
            } else {
                let mem = with_store(vm, |s| {
                    Memory::new(s, mt).map_err(|e| EcmaError::Thrown(e.to_string()))
                })?;
                Extern::Memory(mem)
            }
        }
        ExternType::Table(tt) => {
            if let Some(obj) = val.as_handle()
                && let Some(td) = vm.host_data::<WasmTableData>(obj)
            {
                Extern::Table(td.table)
            } else {
                let tbl = with_store(vm, |s| {
                    let init = if matches!(tt.element().heap_type(), wasmtime::HeapType::Func) {
                        Ref::Func(None)
                    } else {
                        Ref::Extern(None)
                    };
                    Table::new(s, tt, init).map_err(|e| EcmaError::Thrown(e.to_string()))
                })?;
                Extern::Table(tbl)
            }
        }
        ExternType::Global(gt) => {
            if let Some(obj) = val.as_handle()
                && let Some(gd) = vm.host_data::<WasmGlobalData>(obj)
            {
                Extern::Global(gd.global)
            } else {
                let wv = js_to_wasm_val(vm, val, gt.content());
                let g = with_store(vm, |s| {
                    Global::new(s, gt, wv).map_err(|e| EcmaError::Thrown(e.to_string()))
                })?;
                Extern::Global(g)
            }
        }
        ExternType::Func(ft) => {
            Extern::Func(bind_import_func(vm, mod_name, name, ft, val, callbacks)?)
        }
        ExternType::Tag(_) => {
            return Err(EcmaError::Thrown(
                "LinkError: WebAssembly.Tag imports are unsupported".into(),
            ));
        }
    })
}

pub(super) fn instantiate_module(
    vm: &mut Vm,
    module: &Module,
    func_export_indices: &HashMap<String, u32>,
    imports_arg: Option<JsValue>,
) -> EcmaResult<Handle> {
    let mut externs = Vec::new();
    let mut memories = Vec::new();
    let mut callbacks = Vec::new();

    for imp in module.imports() {
        let val = resolve_import_value(vm, imports_arg, imp.module(), imp.name())?;
        let ext = resolve_import_extern(
            vm,
            imp.module(),
            imp.name(),
            imp.ty(),
            val,
            &mut memories,
            &mut callbacks,
        )?;
        externs.push(ext);
    }

    let instance = with_store(vm, |store| {
        let _ = store.set_fuel(WASM_FUEL_BUDGET);
        Instance::new(store, module, &externs)
            .map_err(|e| EcmaError::Thrown(format!("LinkError: {e}")))
    })?;

    let mut exported_func_data = Vec::new();
    let exports_obj = alloc_object(vm)?;
    let export_names: Vec<String> = module.exports().map(|e| e.name().to_owned()).collect();
    for name in export_names {
        let Some(ext) = with_store(vm, |s| Ok(instance.get_export(s, &name)))? else {
            continue;
        };
        let js_val: JsValue = match ext {
            Extern::Memory(m) => {
                let obj = build_memory_object(vm, m)?;
                memories.push(obj);
                JsValue::from_handle(obj)
            }
            Extern::Table(t) => JsValue::from_handle(build_table_object(vm, t)?),
            Extern::Global(g) => JsValue::from_handle(build_global_object(vm, g)?),
            Extern::Func(f) => {
                let func_index = func_export_indices.get(&name).copied();
                let (val, fd) =
                    build_wasm_func_object(vm, f, func_index, Vec::new(), callbacks.clone())?;
                exported_func_data.push(fd);
                val
            }
            _ => js_undef(),
        };
        set_prop(vm, exports_obj, &name, js_val)?;
    }
    for &mem in &memories {
        mark_wasm_memory_dirty(vm, mem);
    }
    for fd in exported_func_data {
        if let Ok(mut slot) = fd.memories.try_borrow_mut() {
            slot.clone_from(&memories);
        }
    }
    let proto = get_vm_data::<WasmRuntimeData>(vm).map(|r| r.instance_proto);
    let inst_obj = alloc_object_with_proto(vm, proto)?;
    vm.define_property(
        inst_obj,
        "exports",
        JsValue::from_handle(exports_obj),
        PropertyAttributes::new(false, true, false),
    )?;
    Ok(inst_obj)
}

pub(super) fn read_wasm_func_from_value(vm: &Vm, val: JsValue) -> Option<Func> {
    let h = val.as_handle()?;
    let rt = get_vm_data::<WasmRuntimeData>(vm)?;
    rt.exported_funcs
        .try_borrow()
        .ok()
        .and_then(|map| map.get(&h).map(|d| d.func))
}

fn bind_import_func(
    vm: &mut Vm,
    mod_name: &str,
    name: &str,
    ft: FuncType,
    val: JsValue,
    callbacks: &mut Vec<JsValue>,
) -> EcmaResult<Func> {
    if let Some(f) = read_wasm_func_from_value(vm, val) {
        return Ok(f);
    }
    if (mod_name == "global.Math" || mod_name == "Math")
        && let Some(math_name) = owned_math_name(name)
    {
        return with_store(vm, |store| {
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
    if is_callable(val) {
        let cb_id = callbacks.len();
        callbacks.push(val);
        let result_tys: Vec<ValType> = ft.results().collect();
        return with_store(vm, |store| {
            Ok(Func::new(
                store,
                ft,
                move |mut caller: Caller<'_, WasmStoreState>, params, results| {
                    let Some(req_tx) = caller.data().host.as_ref().map(|h| h.req_tx.clone()) else {
                        return Ok(());
                    };
                    let args = params.iter().map(HostArg::from_val).collect();
                    req_tx
                        .send(WorkerMsg::Call {
                            cb_id,
                            args,
                            result_tys: result_tys.clone(),
                        })
                        .map_err(|_| wasmtime::Error::msg("host channel closed"))?;
                    wait_for_host_reply(&mut caller, &result_tys, results)
                },
            ))
        });
    }
    let label = format!("{mod_name}.{name}");
    with_store(vm, |store| {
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

pub(super) fn wasm_func_trampoline(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let fd = this
        .as_handle()
        .and_then(|h| vm.host_data::<WasmFuncData>(h))
        .cloned()
        .ok_or_else(|| type_error("invalid WebAssembly exported function receiver"))?;
    invoke_wasm_func(vm, &fd, args)
}

pub(super) fn build_wasm_func_object(
    vm: &mut Vm,
    func: Func,
    func_index: Option<u32>,
    memories: Vec<Handle>,
    callbacks: Vec<JsValue>,
) -> EcmaResult<(JsValue, WasmFuncData)> {
    let data = WasmFuncData {
        func,
        memories: Rc::new(RefCell::new(memories)),
        callbacks: Rc::new(RefCell::new(callbacks)),
    };
    let holder = vm.heap.alloc_object(None)?;
    vm.set_host_data(holder, Box::new(data.clone()))?;
    let rt = get_vm_data::<WasmRuntimeData>(vm)
        .ok_or_else(|| type_error("WebAssembly not initialized"))?
        .clone();
    let fn_val = vm.call_value(
        rt.pristine_bind,
        rt.wasm_trampoline,
        &[JsValue::from_handle(holder)],
    )?;
    let fn_h = fn_val
        .as_handle()
        .ok_or_else(|| type_error("failed to allocate WebAssembly exported function"))?;
    let param_count = with_store_ctx(vm, move |s| func.ty(s).params().len())?;
    let name_str = func_index.map_or_else(String::new, |i| i.to_string());
    let name_val = js_str(vm, &name_str)?;
    let meta_attrs = PropertyAttributes::new(false, false, true);
    vm.define_property(fn_h, "name", name_val, meta_attrs)?;
    vm.define_property(fn_h, "length", js_num(param_count as f64), meta_attrs)?;
    pin_internal_gc_root(vm, fn_h);
    if let Ok(mut map) = rt.exported_funcs.try_borrow_mut() {
        map.insert(fn_h, data.clone());
    }
    Ok((fn_val, data))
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

pub(super) fn js_to_wasm_val(vm: &Vm, val: JsValue, ty: &ValType) -> Val {
    let n = vm.to_number(val);
    match ty {
        ValType::I32 => {
            let truncated = if n.is_finite() { n.trunc() } else { 0.0 };
            Val::I32((truncated as i64 as u32) as i32)
        }
        ValType::I64 => Val::I64(n as i64),
        ValType::F32 => Val::F32((n as f32).to_bits()),
        ValType::F64 => Val::F64(n.to_bits()),
        ValType::Ref(rt) if matches!(rt.heap_type(), wasmtime::HeapType::Func) => {
            Val::FuncRef(None)
        }
        _ => Val::ExternRef(None),
    }
}

pub(super) fn wasm_val_to_js(val: &Val) -> JsValue {
    match *val {
        Val::I32(n) => js_num(f64::from(n)),
        Val::I64(n) => js_num(n as f64),
        Val::F32(bits) => js_num(f64::from(f32::from_bits(bits))),
        Val::F64(bits) => js_num(f64::from_bits(bits)),
        Val::FuncRef(None) | Val::ExternRef(None) => js_null(),
        _ => js_undef(),
    }
}

fn wait_for_host_reply(
    caller: &mut Caller<'_, WasmStoreState>,
    result_tys: &[ValType],
    results: &mut [Val],
) -> Result<(), wasmtime::Error> {
    let (req_tx, resp_rx) = match caller.data().host.as_ref() {
        Some(h) => (h.req_tx.clone(), Arc::clone(&h.resp_rx)),
        None => return Ok(()),
    };
    loop {
        let msg = resp_rx
            .lock()
            .map_err(|_| wasmtime::Error::msg("host channel poisoned"))?
            .recv()
            .map_err(|_| wasmtime::Error::msg("host reply closed"))?;
        match msg {
            HostMsg::Reply(reply) => {
                let reply = reply.map_err(wasmtime::Error::msg)?;
                for (i, dst) in results.iter_mut().enumerate() {
                    if let (Some(a), Some(ty)) = (reply.get(i), result_tys.get(i)) {
                        *dst = a.to_val(ty);
                    }
                }
                return Ok(());
            }
            HostMsg::Reenter {
                func,
                args,
                result_tys: reenter_tys,
            } => {
                let mut out: Vec<Val> = reenter_tys.iter().map(default_val).collect();
                let r = func
                    .call(caller.as_context_mut(), &args, &mut out)
                    .map(|()| out)
                    .map_err(|e| format!("RuntimeError: {e}"));
                req_tx
                    .send(WorkerMsg::ReenterDone(r))
                    .map_err(|_| wasmtime::Error::msg("host channel closed"))?;
            }
            HostMsg::StoreOp(op) => {
                op(caller.as_context_mut());
                req_tx
                    .send(WorkerMsg::StoreOpDone)
                    .map_err(|_| wasmtime::Error::msg("host channel closed"))?;
            }
        }
    }
}

fn invoke_wasm_func(vm: &mut Vm, fd: &WasmFuncData, args: &[JsValue]) -> EcmaResult<JsValue> {
    let memories: Vec<Handle> = fd
        .memories
        .try_borrow()
        .map(|m| m.clone())
        .unwrap_or_default();
    let callbacks: Vec<JsValue> = fd
        .callbacks
        .try_borrow()
        .map(|c| c.clone())
        .unwrap_or_default();
    for &mem in &memories {
        sync_js_to_wasm_memory(vm, mem)?;
    }
    let func = fd.func;
    let ft = with_store_ctx(vm, move |s| func.ty(s))?;
    let mut w_args = Vec::new();
    for (i, ty) in ft.params().enumerate() {
        w_args.push(js_to_wasm_val(vm, arg(args, i), &ty));
    }
    let result_tys: Vec<ValType> = ft.results().collect();
    let mut w_res: Vec<Val> = result_tys.iter().map(default_val).collect();
    let res = if has_active_host(vm) {
        invoke_reentrant(
            vm, func, w_args, &mut w_res, result_tys, &callbacks, &memories,
        )
    } else if callbacks.is_empty() {
        with_store(vm, |store| {
            let _ = store.set_fuel(WASM_FUEL_BUDGET);
            func.call(store, &w_args, &mut w_res)
                .map_err(|e| EcmaError::Thrown(format!("RuntimeError: {e:#}")))
        })
    } else {
        invoke_with_callbacks(vm, func, w_args, &mut w_res, &callbacks, &memories)
    };
    for &mem in &memories {
        mark_wasm_memory_dirty(vm, mem);
    }
    res?;
    Ok(match w_res.first() {
        Some(v) => wasm_val_to_js(v),
        None => js_undef(),
    })
}

fn marshal_js_callback_reply(
    vm: &mut Vm,
    val: JsValue,
    result_tys: &[ValType],
) -> Result<Vec<HostArg>, String> {
    match result_tys {
        [] => Ok(Vec::new()),
        [ty] => {
            let wv = js_to_wasm_val(vm, val, ty);
            Ok(vec![HostArg::from_val(&wv)])
        }
        tys => {
            val.as_handle().ok_or_else(|| {
                "expected array-like return value for multi-value callback".to_owned()
            })?;
            let mut out = Vec::with_capacity(tys.len());
            for (i, ty) in tys.iter().enumerate() {
                let key = i.to_string();
                let elem = vm.get_property(val, &key).map_err(|e| e.to_string())?;
                let wv = js_to_wasm_val(vm, elem, ty);
                out.push(HostArg::from_val(&wv));
            }
            Ok(out)
        }
    }
}

fn recv_worker_msg(rt: &WasmRuntimeData) -> Option<WorkerMsg> {
    rt.active_host
        .try_borrow()
        .ok()
        .and_then(|g| g.as_ref().and_then(|h| h.req_rx.recv().ok()))
}

fn send_host_msg(rt: &WasmRuntimeData, msg: HostMsg) -> bool {
    rt.active_host
        .try_borrow()
        .ok()
        .and_then(|g| g.as_ref().map(|h| h.resp_tx.send(msg).is_ok()))
        .unwrap_or(false)
}

fn dispatch_host_call(
    vm: &mut Vm,
    callbacks: &[JsValue],
    memories: &[Handle],
    cb_id: usize,
    args: &[HostArg],
    result_tys: &[ValType],
) -> Result<Vec<HostArg>, String> {
    for &mem in memories {
        mark_wasm_memory_dirty(vm, mem);
    }
    let reply = match callbacks.get(cb_id) {
        Some(&cb) => {
            let js_args: Vec<JsValue> = args.iter().map(|a| a.to_js()).collect();
            match vm.call_value(cb, js_undef(), &js_args) {
                Ok(v) => marshal_js_callback_reply(vm, v, result_tys),
                Err(e) => Err(e.to_string()),
            }
        }
        None => Err("invalid callback id".to_owned()),
    };
    for &mem in memories {
        let _ = sync_js_to_wasm_memory(vm, mem);
    }
    reply
}

fn drive_host_until(
    vm: &mut Vm,
    rt: &WasmRuntimeData,
    callbacks: &[JsValue],
    memories: &[Handle],
    reentrant: bool,
) -> EcmaResult<Vec<Val>> {
    while let Some(msg) = recv_worker_msg(rt) {
        match msg {
            WorkerMsg::Done => return Ok(Vec::new()),
            WorkerMsg::ReenterDone(res) => {
                return res.map_err(EcmaError::Thrown);
            }
            WorkerMsg::Call {
                cb_id,
                args,
                result_tys,
            } => {
                let reply = dispatch_host_call(vm, callbacks, memories, cb_id, &args, &result_tys);
                if !send_host_msg(rt, HostMsg::Reply(reply)) {
                    break;
                }
            }
            WorkerMsg::StoreOpDone => {
                return Err(type_error("unexpected WebAssembly StoreOpDone"));
            }
        }
    }
    if reentrant {
        Err(type_error("WebAssembly worker closed during re-entry"))
    } else {
        Ok(Vec::new())
    }
}

fn invoke_reentrant(
    vm: &mut Vm,
    func: Func,
    w_args: Vec<Val>,
    w_res: &mut [Val],
    result_tys: Vec<ValType>,
    callbacks: &[JsValue],
    memories: &[Handle],
) -> EcmaResult<()> {
    let rt = get_vm_data::<WasmRuntimeData>(vm)
        .ok_or_else(|| type_error("WebAssembly not initialized"))?
        .clone();
    if !send_host_msg(
        &rt,
        HostMsg::Reenter {
            func,
            args: w_args,
            result_tys,
        },
    ) {
        return Err(type_error("WebAssembly worker closed"));
    }
    let out = drive_host_until(vm, &rt, callbacks, memories, true)?;
    if out.len() == w_res.len() {
        w_res.copy_from_slice(&out);
    }
    Ok(())
}

fn invoke_with_callbacks(
    vm: &mut Vm,
    func: Func,
    w_args: Vec<Val>,
    w_res: &mut [Val],
    callbacks: &[JsValue],
    memories: &[Handle],
) -> EcmaResult<()> {
    let engine = ensure_wasm_ready(vm)?;
    let rt = get_vm_data::<WasmRuntimeData>(vm)
        .ok_or_else(|| type_error("WebAssembly not initialized"))?
        .clone();
    let mut store = rt
        .store
        .try_borrow_mut()
        .map_err(|_| type_error("WebAssembly store re-entrancy"))?
        .take()
        .ok_or_else(|| type_error("WebAssembly store busy"))?;
    let (req_tx, req_rx) = mpsc::channel();
    let (resp_tx, resp_rx) = mpsc::channel();
    store.data_mut().host = Some(HostChannel {
        req_tx: req_tx.clone(),
        resp_rx: Arc::new(Mutex::new(resp_rx)),
    });
    let _ = store.set_fuel(WASM_FUEL_BUDGET);
    if let Ok(mut slot) = rt.active_host.try_borrow_mut() {
        *slot = Some(ActiveHost { req_rx, resp_tx });
    }

    let out_init = w_res.to_vec();
    let (returned_store, call_res) = std::thread::scope(|s| {
        let handle = s.spawn(move || {
            let mut out = out_init;
            let r = func.call(&mut store, &w_args, &mut out);
            let _ = req_tx.send(WorkerMsg::Done);
            (store, out, r)
        });
        let _ = drive_host_until(vm, &rt, callbacks, memories, false);
        match handle.join() {
            Ok((st, out, r)) => {
                w_res.copy_from_slice(&out);
                (
                    Some(st),
                    r.map_err(|e| EcmaError::Thrown(format!("RuntimeError: {e:#}"))),
                )
            }
            Err(_) => (None, Err(EcmaError::Thrown("wasm worker panicked".into()))),
        }
    });
    if let Ok(mut slot) = rt.active_host.try_borrow_mut() {
        *slot = None;
    }
    let mut restored_store = returned_store.unwrap_or_else(|| create_configured_store(&engine));
    restored_store.data_mut().host = None;
    if let Ok(mut slot) = rt.store.try_borrow_mut() {
        *slot = Some(restored_store);
    }
    call_res
}

#[cfg(test)]
mod tests {
    use crate::dom::parse_html_chunked;
    use crate::js::{FetchCacheMap, FrameJsRealm, JsLimits};

    #[test]
    fn wasm_export_supports_reentrant_call_through_js_import() {
        let mut dom = parse_html_chunked(r#"<!doctype html><body><div id="out"></div></body>"#);
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        let script = r#"
            // (module
            //   (import "env" "cb" (func $cb (param i32) (result i32)))
            //   (func (export "entry") (param i32) (result i32)
            //     local.get 0
            //     i32.const 0
            //     i32.gt_s
            //     if (result i32)
            //       local.get 0
            //       i32.const 1
            //       i32.sub
            //       call $cb
            //       i32.const 10
            //       i32.add
            //     else
            //       i32.const 7
            //     end))
            var bytes = new Uint8Array([
                0x00,0x61,0x73,0x6d,0x01,0x00,0x00,0x00,
                0x01,0x06,0x01,0x60,0x01,0x7f,0x01,0x7f,
                0x02,0x0a,0x01,0x03,0x65,0x6e,0x76,0x02,0x63,0x62,0x00,0x00,
                0x03,0x02,0x01,0x00,
                0x07,0x09,0x01,0x05,0x65,0x6e,0x74,0x72,0x79,0x00,0x01,
                0x0a,0x19,0x01,0x17,0x00,
                0x20,0x00,0x41,0x00,0x4a,0x04,0x7f,
                0x20,0x00,0x41,0x01,0x6b,0x10,0x00,0x41,0x0a,0x6a,
                0x05,0x41,0x07,0x0b,0x0b
            ]);
            var mod = new WebAssembly.Module(bytes);
            var inst;
            inst = new WebAssembly.Instance(mod, {
                env: {
                    cb: function(x) { return inst.exports.entry(x); }
                }
            });
            document.getElementById('out').textContent = String(inst.exports.entry(2));
        "#;
        realm
            .eval_script(
                &mut dom,
                script,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("eval reentrant wasm");
        let out = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(dom.text_content(out.slot_index), "27");
    }

    #[test]
    fn wasm_exported_function_metadata_bind_isolation_and_table_identity() {
        let mut dom = parse_html_chunked(r#"<!doctype html><body><div id="out"></div></body>"#);
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        let script = r#"
            var W = new Uint8Array([
                0,0x61,0x73,0x6d,1,0,0,0,
                1,6,1,0x60,1,0x7f,1,0x7f,
                3,2,1,0,
                7,5,1,1,0x66,0,0,
                0x0a,6,1,4,0,0x20,0,0x0b
            ]);
            var results = [];
            var i = new WebAssembly.Instance(new WebAssembly.Module(W));
            results.push('call=' + (i.exports.f(5) === 5));
            results.push('name=' + i.exports.f.name);
            results.push('length=' + i.exports.f.length);
            var nd = Object.getOwnPropertyDescriptor(i.exports.f, 'name');
            var ld = Object.getOwnPropertyDescriptor(i.exports.f, 'length');
            results.push('nameDesc=' + (nd.writable === false && nd.enumerable === false && nd.configurable === true));
            results.push('lenDesc=' + (ld.writable === false && ld.enumerable === false && ld.configurable === true));
            results.push('same=' + (i.exports.f === i.exports.f));
            var newErr = '';
            try { new i.exports.f(); } catch (e) { newErr = e.name; }
            results.push('new=' + newErr);
            results.push('toString=' + String(i.exports.f));

            var b = Function.prototype.bind;
            var n = 0;
            Function.prototype.bind = function() { n++; return b.apply(this, arguments); };
            try { new WebAssembly.Instance(new WebAssembly.Module(W)); } finally { Function.prototype.bind = b; }
            results.push('bindPatched=' + n);

            delete Function.prototype.bind;
            var bindDeletedVal = -1;
            try { bindDeletedVal = new WebAssembly.Instance(new WebAssembly.Module(W)).exports.f(7); }
            finally { Object.defineProperty(Function.prototype, 'bind', { value: b, writable: true, configurable: true }); }
            results.push('bindDeleted=' + bindDeletedVal);

            var tb = new WebAssembly.Table({ initial: 1, element: 'anyfunc' });
            tb.set(0, i.exports.f);
            results.push('tableSetGet=' + (tb.get(0) === i.exports.f));
            results.push('tablePrevLen=' + tb.grow(2, i.exports.f));
            results.push('tableGrow1=' + (tb.get(1) === i.exports.f));
            results.push('tableGrow2=' + (tb.get(2) === i.exports.f));
            var badSet = '';
            try { tb.set(0, function() {}); } catch (e) { badSet = e.name; }
            results.push('badSet=' + badSet);
            var badGrow = '';
            try { tb.grow(1, function() {}); } catch (e) { badGrow = e.name; }
            results.push('badGrow=' + badGrow);

            document.getElementById('out').textContent = results.join('|');
        "#;
        realm
            .eval_script(
                &mut dom,
                script,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("eval wasm exported function checks");
        let out = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(
            dom.text_content(out.slot_index),
            [
                "call=true",
                "name=0",
                "length=1",
                "nameDesc=true",
                "lenDesc=true",
                "same=true",
                "new=TypeError",
                // ecmar 1609620 rejects digit-leading names in `is_valid_native_fn_name`.
                "toString=function () { [native code] }",
                "bindPatched=0",
                "bindDeleted=7",
                "tableSetGet=true",
                "tablePrevLen=1",
                "tableGrow1=true",
                "tableGrow2=true",
                "badSet=TypeError",
                "badGrow=TypeError",
            ]
            .join("|")
        );
    }
}
