//! `WebAssembly.Table` constructor, storage, and JS identity-preserving methods.

use std::any::Any;

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};
use wasmtime::{AsContext, Ref, RefType, Table, TableType};

use crate::js::ecmar_rt::{
    alloc_object_with_proto, arg, define_accessor, define_method, get_this_data, get_vm_data,
    js_null, js_num, js_undef, range_error, type_error,
};

use super::install::{
    WasmRuntimeData, ensure_wasm_ready, opt_u32_prop, with_store, with_store_ctx,
};
use super::instance::{build_wasm_func_object, read_wasm_func_from_value};

pub(super) struct WasmTableData {
    pub(super) table: Table,
    pub(super) entries: Vec<Option<JsValue>>,
}

impl HostData for WasmTableData {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for val in self.entries.iter().flatten() {
            visitor(*val);
        }
    }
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

pub(super) fn wasm_table_ctor(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let _ = ensure_wasm_ready(vm)?;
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
    let initial_len = with_store_ctx(vm, move |store| table.size(store.as_context()))? as usize;
    let proto = get_vm_data::<WasmRuntimeData>(vm).map(|r| r.table_proto);
    let obj = alloc_object_with_proto(vm, proto)?;
    vm.set_host_data(
        obj,
        Box::new(WasmTableData {
            table,
            entries: vec![None; initial_len],
        }),
    )?;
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

fn parse_table_func_arg(
    vm: &Vm,
    val: JsValue,
    op_label: &str,
) -> EcmaResult<(Option<wasmtime::Func>, Option<JsValue>)> {
    if val.is_nullish() {
        Ok((None, None))
    } else if let Some(f) = read_wasm_func_from_value(vm, val) {
        Ok((Some(f), Some(val)))
    } else {
        Err(type_error(&format!(
            "{op_label} requires null or exported WebAssembly function"
        )))
    }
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
    let cached = get_this_data::<WasmTableData>(vm, this)
        .and_then(|d| d.entries.get(idx as usize).copied().flatten());
    if let Some(val) = cached {
        return Ok(val);
    }
    match entry {
        Some(f) => {
            let (val, _) = build_wasm_func_object(vm, f, None, Vec::new(), Vec::new())?;
            if let Some(h) = this.as_handle()
                && let Some(td) = vm.host_data_mut::<WasmTableData>(h)
                && let Some(slot) = td.entries.get_mut(idx as usize)
            {
                *slot = Some(val);
            }
            Ok(val)
        }
        None => Ok(js_null()),
    }
}

fn wasm_table_set(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let table = table_from_this(vm, this)?;
    let idx = require_table_u32_arg(vm, arg(args, 0), "Table.set index")?;
    let (func_opt, entry_val) = parse_table_func_arg(vm, arg(args, 1), "Table.set")?;
    with_store_ctx(vm, move |store| {
        table
            .set(store, idx, Ref::Func(func_opt))
            .map_err(|e| e.to_string())
    })?
    .map_err(|e| range_error(&format!("Table.set error: {e}")))?;
    if let Some(h) = this.as_handle()
        && let Some(td) = vm.host_data_mut::<WasmTableData>(h)
        && let Some(slot) = td.entries.get_mut(idx as usize)
    {
        *slot = entry_val;
    }
    Ok(js_undef())
}

fn wasm_table_grow(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let table = table_from_this(vm, this)?;
    let delta = require_table_u32_arg(vm, arg(args, 0), "Table.grow delta")?;
    let (func_opt, entry_val) = parse_table_func_arg(vm, arg(args, 1), "Table.grow")?;
    let prev = with_store_ctx(vm, move |store| {
        let init = if matches!(
            table.ty(store.as_context()).element().heap_type(),
            wasmtime::HeapType::Func
        ) {
            Ref::Func(func_opt)
        } else {
            Ref::Extern(None)
        };
        table.grow(store, delta, init).map_err(|e| e.to_string())
    })?
    .map_err(|e| range_error(&format!("Table.grow error: {e}")))?;
    if let Some(h) = this.as_handle()
        && let Some(td) = vm.host_data_mut::<WasmTableData>(h)
    {
        let extra = usize::try_from(delta).unwrap_or(0);
        td.entries
            .resize(td.entries.len().saturating_add(extra), entry_val);
    }
    Ok(js_num(prev as f64))
}
