//! Isolated realm lifecycle, timer draining, outcome capture, and parent bridging.

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Instant;

use ecmar::{EcmaResult, Handle, HostData, JsValue, Realm, Vm};

use crate::js::backend::JsLimits;
use crate::js::blob::snapshot_blobs;
use crate::js::dom_bridge::with_bridge;
use crate::js::ecmar_rt::{
    alloc_object, arg, arg_str, get_prop, get_vm_data, js_bool, js_null, js_num, js_str, js_undef,
    make_vm_config, set_vm_data,
};
use crate::js::gc_roots::{push_gc_root, push_gc_roots, restore_gc_roots, save_gc_roots};
use crate::js::iframe::{ensure_child_frame_doc, swap_active_doc};
use crate::js::iframe_lifecycle::is_callable;

use super::apis::install_isolated_globals;

#[derive(Clone, Debug)]
enum CapturedOutcome {
    Undefined,
    Null,
    Bool(bool),
    Number(f64),
    Text(String),
    Json(String),
    Reject(String),
}

#[derive(Clone)]
struct PendingTimer {
    id: u64,
    callback: JsValue,
    args: Vec<JsValue>,
}

/// GC-traced timer queue attached to a rooted holder object on the isolated realm.
#[derive(Default)]
struct TimerListData(RefCell<Vec<PendingTimer>>);

impl HostData for TimerListData {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        if let Ok(q) = self.0.try_borrow() {
            for t in q.iter() {
                visitor(t.callback);
                for &a in &t.args {
                    visitor(a);
                }
            }
        }
    }
}

pub(super) struct IsolatedHostData {
    pub(super) origin: Instant,
    pub(super) blobs: HashMap<String, (Vec<u8>, String)>,
    pub(super) elements_by_id: HashMap<String, String>,
    outcome: Rc<RefCell<Option<CapturedOutcome>>>,
    next_timer_id: Cell<u64>,
    pub(super) rng_state: Cell<u64>,
    max_timers: usize,
    timers_holder: Handle,
    pub(super) xhr_proto: Option<Handle>,
}

fn snapshot_child_context(
    vm: &Vm,
    doc_id: u32,
    generation: u32,
) -> Result<(JsLimits, HashMap<String, String>), String> {
    with_bridge(vm, |state| {
        ensure_child_frame_doc(state, doc_id, generation);
        let prev = swap_active_doc(state, Some(doc_id));
        let mut elements = HashMap::new();
        for slot in state.dom.iter_slots() {
            if let Some(id) = slot.attr("id")
                && !id.is_empty()
            {
                elements.insert(id.to_owned(), state.dom.text_content(slot.slot_index));
            }
        }
        let limits = state.limits;
        let _ = swap_active_doc(state, prev);
        (limits, elements)
    })
    .map_err(|err| format!("isolated iframe snapshot failed: {err}"))
}

fn invoke_isolated_onerror(vm: &mut Vm, msg: &str) {
    let onerror = vm
        .get_global("onerror")
        .filter(|v| !v.is_undefined() && !v.is_null())
        .or_else(|| {
            vm.get_global("window")
                .and_then(|v| v.as_handle())
                .and_then(|w| get_prop(vm, w, "onerror").ok())
                .filter(|v| !v.is_undefined() && !v.is_null())
        });
    if let Some(handler) = onerror
        && let Ok(msg_val) = js_str(vm, msg)
        && let Ok(empty) = js_str(vm, "")
    {
        let zero = js_num(0.0);
        let win = vm.get_global("window").unwrap_or_else(js_undef);
        let _ = vm.call_value(handler, win, &[msg_val, empty, zero, zero, msg_val]);
    }
}

type OutcomeSlot = Rc<RefCell<Option<CapturedOutcome>>>;

fn init_isolated_realm(
    parent_vm: &Vm,
    doc_id: u32,
    generation: u32,
) -> Result<(Realm, OutcomeSlot, JsLimits), String> {
    let (limits, elements_by_id) = snapshot_child_context(parent_vm, doc_id, generation)?;
    let outcome: Rc<RefCell<Option<CapturedOutcome>>> = Rc::new(RefCell::new(None));
    let mut realm = Realm::with_config(make_vm_config(limits, None))
        .map_err(|err| format!("isolated realm init failed: {err}"))?;
    if !limits.allow_jit {
        realm.set_jit_enabled(false);
    }
    let blobs = snapshot_blobs(parent_vm);
    let vm = realm.vm_mut();
    let timers_holder =
        alloc_object(vm).map_err(|err| format!("isolated timer holder alloc failed: {err}"))?;
    vm.set_host_data(timers_holder, Box::new(TimerListData::default()))
        .map_err(|err| format!("isolated timer host data failed: {err}"))?;
    vm.set_global("__axp_iso_timers", JsValue::from_handle(timers_holder));
    set_vm_data(
        vm,
        IsolatedHostData {
            origin: Instant::now(),
            blobs,
            elements_by_id,
            outcome: Rc::clone(&outcome),
            next_timer_id: Cell::new(1),
            rng_state: Cell::new(0x9e37_79b9_7f4a_7c15),
            max_timers: limits.max_timers,
            timers_holder,
            xhr_proto: None,
        },
    );
    install_isolated_globals(vm, limits.allow_jit).map_err(|err| err.to_string())?;
    Ok((realm, outcome, limits))
}

/// Evaluate `document.write` iframe `scripts` in a fresh isolated `ecmar::Realm`.
///
/// Returns an error string when script evaluation throws without calling `top.currentReject`.
pub(crate) fn eval_written_doc_scripts_isolated(
    parent_vm: &mut Vm,
    doc_id: u32,
    generation: u32,
    scripts: &[String],
) -> Option<String> {
    let (mut realm, outcome, limits) = match init_isolated_realm(parent_vm, doc_id, generation) {
        Ok(res) => res,
        Err(msg) => return Some(msg),
    };
    let vm = realm.vm_mut();
    let mut first_err = scripts
        .iter()
        .find_map(|code| vm.eval_source(code).err().map(|e| e.to_string()));
    if let Some(timer_err) = drain_jobs_and_timers(vm, limits.max_timer_drains)
        && first_err.is_none()
    {
        first_err = Some(timer_err);
    }
    if outcome.borrow().is_none()
        && let Some(ref msg) = first_err
    {
        invoke_isolated_onerror(vm, msg);
    }
    if let Some(res) = outcome.borrow().clone() {
        let reject_msg = match &res {
            CapturedOutcome::Reject(msg) => Some(format!("top.currentReject: {msg}")),
            _ => None,
        };
        bridge_outcome_to_parent(parent_vm, res);
        return reject_msg;
    }
    if let Some(ref msg) = first_err {
        bridge_outcome_to_parent(parent_vm, CapturedOutcome::Reject(msg.clone()));
    }
    first_err
}

fn with_timers_mut<R>(vm: &mut Vm, f: impl FnOnce(&mut Vec<PendingTimer>) -> R) -> Option<R> {
    let holder = get_vm_data::<IsolatedHostData>(vm)?.timers_holder;
    let mut q = vm
        .host_data_mut::<TimerListData>(holder)?
        .0
        .try_borrow_mut()
        .ok()?;
    Some(f(&mut q))
}

fn drain_microtasks_and_rejections(vm: &mut Vm, first_err: &mut Option<String>) {
    if let Err(e) = vm.drain_microtasks()
        && first_err.is_none()
    {
        *first_err = Some(e.to_string());
    }
    if let Some(reason) = vm.take_unhandled_rejections().into_iter().next()
        && first_err.is_none()
    {
        *first_err = Some(format!("UnhandledPromiseRejection: {reason}"));
    }
}

fn drain_jobs_and_timers(vm: &mut Vm, max_drains: usize) -> Option<String> {
    let mut first_err: Option<String> = None;
    drain_microtasks_and_rejections(vm, &mut first_err);
    let global = vm.get_global("globalThis").unwrap_or_else(js_undef);
    for _ in 0..max_drains {
        let Some(timer) = with_timers_mut(vm, |q| (!q.is_empty()).then(|| q.remove(0))).flatten()
        else {
            break;
        };
        let mark = save_gc_roots(vm);
        push_gc_root(vm, global);
        push_gc_root(vm, timer.callback);
        push_gc_roots(vm, &timer.args);
        if let Err(e) = vm.call_value(timer.callback, global, &timer.args)
            && first_err.is_none()
        {
            first_err = Some(e.to_string());
        }
        drain_microtasks_and_rejections(vm, &mut first_err);
        restore_gc_roots(vm, mark);
    }
    first_err
}

fn json_method(vm: &mut Vm, name: &str, arg_val: JsValue) -> Option<JsValue> {
    let json = vm.get_global("JSON")?;
    let func = vm.get_property(json, name).ok()?;
    if !is_callable(func) {
        return None;
    }
    vm.call_value(func, json, &[arg_val]).ok()
}

fn bridge_outcome_to_parent(parent: &mut Vm, outcome: CapturedOutcome) {
    let (cb_name, arg_val) = match outcome {
        CapturedOutcome::Reject(msg) => (
            "currentReject",
            js_str(parent, &msg).unwrap_or_else(|_| js_undef()),
        ),
        CapturedOutcome::Undefined => ("currentResolve", js_undef()),
        CapturedOutcome::Null => ("currentResolve", js_null()),
        CapturedOutcome::Bool(b) => ("currentResolve", js_bool(b)),
        CapturedOutcome::Number(n) => ("currentResolve", js_num(n)),
        CapturedOutcome::Text(s) => (
            "currentResolve",
            js_str(parent, &s).unwrap_or_else(|_| js_undef()),
        ),
        CapturedOutcome::Json(j) => {
            let raw = js_str(parent, &j).unwrap_or_else(|_| js_undef());
            let val = json_method(parent, "parse", raw).unwrap_or(raw);
            ("currentResolve", val)
        }
    };
    let global = parent.get_global("globalThis").unwrap_or_else(js_undef);
    if let Some(cb) = parent.get_global(cb_name).filter(|&v| is_callable(v)) {
        let _ = parent.call_value(cb, global, &[arg_val]);
        let _ = parent.drain_microtasks();
    }
}

fn capture_value(vm: &mut Vm, val: JsValue) -> CapturedOutcome {
    if val.is_undefined() {
        return CapturedOutcome::Undefined;
    }
    if val.is_null() {
        return CapturedOutcome::Null;
    }
    if let Some(b) = val.as_bool() {
        return CapturedOutcome::Bool(b);
    }
    if let Some(n) = val.as_number() {
        return CapturedOutcome::Number(n);
    }
    if !val.is_string()
        && let Some(s) = json_method(vm, "stringify", val).filter(|v| v.is_string())
    {
        return CapturedOutcome::Json(vm.format_value(s));
    }
    CapturedOutcome::Text(vm.format_value(val))
}

pub(super) fn iso_set_timeout(vm: &mut Vm, args: &[JsValue]) -> EcmaResult<JsValue> {
    let cb = arg(args, 0);
    if !is_callable(cb) {
        return Ok(js_num(0.0));
    }
    let cb_args: Vec<JsValue> = args.get(2..).map(<[JsValue]>::to_vec).unwrap_or_default();
    let Some((id, max_timers)) = get_vm_data::<IsolatedHostData>(vm).map(|d| {
        let id = d.next_timer_id.get();
        d.next_timer_id.set(id.wrapping_add(1));
        (id, d.max_timers)
    }) else {
        return Ok(js_num(0.0));
    };
    let queued = with_timers_mut(vm, |q| {
        if q.len() >= max_timers {
            return false;
        }
        q.push(PendingTimer {
            id,
            callback: cb,
            args: cb_args,
        });
        true
    });
    Ok(js_num(if queued == Some(false) {
        0.0
    } else {
        id as f64
    }))
}

pub(super) fn iso_clear_timeout(vm: &mut Vm, args: &[JsValue]) -> EcmaResult<JsValue> {
    let id = vm.to_number(arg(args, 0)) as u64;
    let _ = with_timers_mut(vm, |q| {
        if let Some(pos) = q.iter().position(|t| t.id == id) {
            q.remove(pos);
        }
    });
    Ok(js_undef())
}

fn record_outcome(vm: &Vm, val: CapturedOutcome) {
    if let Some(d) = get_vm_data::<IsolatedHostData>(vm)
        && let Ok(mut slot) = d.outcome.try_borrow_mut()
    {
        *slot = Some(val);
    }
}

pub(super) fn iso_resolve(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let val = capture_value(vm, arg(args, 0));
    record_outcome(vm, val);
    Ok(js_undef())
}

pub(super) fn iso_reject(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    record_outcome(vm, CapturedOutcome::Reject(arg_str(vm, args, 0)));
    Ok(js_undef())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn isolated_global_proxy_mirrors_this_window_self_and_global_this() {
        let mut realm = Realm::with_config(make_vm_config(JsLimits::default(), None))
            .expect("isolated realm init should succeed");
        let vm = realm.vm_mut();
        install_isolated_globals(vm, true).expect("install_isolated_globals should succeed");

        let res = vm
            .eval_source("let g = this; g.myHelper = () => 123; myHelper() === 123")
            .expect("eval should succeed");
        assert_eq!(res.as_bool(), Some(true));

        let alias_check = vm
            .eval_source(
                "window.wProp = 10; self.sProp = 20; globalThis.gProp = 30; \
                 wProp === 10 && sProp === 20 && gProp === 30 \
                 && this === window && window === self && self === globalThis",
            )
            .expect("alias check eval should succeed");
        assert_eq!(alias_check.as_bool(), Some(true));
    }
}
