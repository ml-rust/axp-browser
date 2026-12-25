//! Iterable pair and value iterator builders extracted from [`super::ecmar_rt`].

use std::any::Any;
use std::cell::Cell;

use ecmar::{EcmaResult, HostData, HostMethodFn, JsValue, Vm};

use super::ecmar_rt::{
    alloc_array, alloc_object, define_method, define_symbol_iterator, get_this_data,
    install_host_data_object, js_bool, js_num, js_str, js_undef, set_prop, type_error,
};

/// Projection mode for key/value pair iterators (`entries`, `keys`, `values`).
#[derive(Clone, Copy)]
pub enum PairIterKind {
    /// Yield `[key, value]` arrays.
    Entries,
    /// Yield `key` strings.
    Keys,
    /// Yield `value` strings.
    Values,
}

/// Projection mode for ordered value iterators (`DOMTokenList`, etc.).
#[derive(Clone, Copy)]
pub enum ValueIterKind {
    /// Yield `[index, value]` arrays.
    Entries,
    /// Yield numeric indices.
    Keys,
    /// Yield `value` strings.
    Values,
}

struct IterState<T> {
    items: Vec<T>,
    index: Cell<usize>,
    kind: u8,
}

impl<T: 'static> HostData for IterState<T> {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

fn iter_return_this(_vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    Ok(this)
}

fn make_iter_result(vm: &mut Vm, value: JsValue, done: bool) -> EcmaResult<JsValue> {
    let next_obj = alloc_object(vm)?;
    set_prop(vm, next_obj, "value", value)?;
    set_prop(vm, next_obj, "done", js_bool(done))?;
    Ok(JsValue::from_handle(next_obj))
}

fn iter_next_item<T: Clone + 'static>(
    vm: &mut Vm,
    this: JsValue,
) -> EcmaResult<(u8, Option<(usize, T)>)> {
    let state = get_this_data::<IterState<T>>(vm, this)
        .ok_or_else(|| type_error("invalid iterator receiver"))?;
    let idx = state.index.get();
    if idx >= state.items.len() {
        return Ok((state.kind, None));
    }
    state.index.set(idx + 1);
    Ok((state.kind, Some((idx, state.items[idx].clone()))))
}

fn build_iterator<T: Clone + 'static>(
    vm: &mut Vm,
    items: Vec<T>,
    kind: u8,
    next: HostMethodFn,
) -> EcmaResult<JsValue> {
    let state = IterState {
        items,
        index: Cell::new(0),
        kind,
    };
    let obj = install_host_data_object(vm, vm.object_proto(), state)?;
    define_method(vm, obj, "next", next)?;
    define_symbol_iterator(vm, obj, Box::new(iter_return_this))?;
    Ok(JsValue::from_handle(obj))
}

/// Build an iterable iterator object (`next()` and `[Symbol.iterator]()`) over string pairs.
pub fn build_pair_iterator(
    vm: &mut Vm,
    items: Vec<(String, String)>,
    kind: PairIterKind,
) -> EcmaResult<JsValue> {
    build_iterator(vm, items, kind as u8, Box::new(pair_iter_next))
}

fn pair_iter_next(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let (kind, pair) = iter_next_item::<(String, String)>(vm, this)?;
    let Some((_, (k, v))) = pair else {
        return make_iter_result(vm, js_undef(), true);
    };
    let val = match kind {
        0 => {
            let k_js = js_str(vm, &k)?;
            let v_js = js_str(vm, &v)?;
            JsValue::from_handle(alloc_array(vm, vec![k_js, v_js])?)
        }
        1 => js_str(vm, &k)?,
        _ => js_str(vm, &v)?,
    };
    make_iter_result(vm, val, false)
}

/// Build an iterable iterator object (`next()` and `[Symbol.iterator]()`) over ordered strings.
pub fn build_value_iterator(
    vm: &mut Vm,
    items: Vec<String>,
    kind: ValueIterKind,
) -> EcmaResult<JsValue> {
    build_iterator(vm, items, kind as u8, Box::new(value_iter_next))
}

fn value_iter_next(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let (kind, entry) = iter_next_item::<String>(vm, this)?;
    let Some((idx, v)) = entry else {
        return make_iter_result(vm, js_undef(), true);
    };
    let val = match kind {
        0 => {
            let v_js = js_str(vm, &v)?;
            JsValue::from_handle(alloc_array(vm, vec![js_num(idx as f64), v_js])?)
        }
        1 => js_num(idx as f64),
        _ => js_str(vm, &v)?,
    };
    make_iter_result(vm, val, false)
}
