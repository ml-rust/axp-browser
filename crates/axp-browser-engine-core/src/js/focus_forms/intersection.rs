//! `IntersectionObserver` implementation backed by host `ElementHandle` geometry.

use std::any::Any;
use std::cell::RefCell;

use ecmar::{EcmaResult, Handle, HeapKind, HostData, JsValue, Vm};

use crate::js::dom_bridge::with_bridge;
use crate::js::dom_ranges::build_dom_rect;
use crate::js::ecmar_rt::{
    alloc_array, alloc_object, arg, define_method, define_readonly_prop, get_prop, get_this_data,
    install_host_data_object, js_bool, js_null, js_num, js_str, js_undef, set_prop, type_error,
};
use crate::js::element::{
    ElementHandle, make_element_object, read_handle_from_value, require_live_handle,
};
use crate::js::observer::measure_element_box;

fn is_callable(val: JsValue) -> bool {
    val.as_handle().is_some_and(|h| {
        matches!(
            h.kind(),
            HeapKind::Function | HeapKind::NativeFn | HeapKind::Proxy
        )
    })
}

/// Register the `IntersectionObserver` constructor on globals and `window`.
pub(crate) fn install_intersection_observer(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    let (ctor, proto) = vm.create_constructor(Box::new(intersection_observer_ctor))?;
    crate::js::ecmar_rt::define_to_string_tag(vm, proto, "IntersectionObserver")?;
    let val = JsValue::from_handle(ctor);
    set_prop(vm, window, "IntersectionObserver", val)?;
    vm.set_global("IntersectionObserver", val);
    Ok(())
}

struct IntersectionObsState {
    callback: JsValue,
    root: JsValue,
    doc_id: Option<u32>,
    targets: RefCell<Vec<ElementHandle>>,
    records: RefCell<Vec<JsValue>>,
}

impl HostData for IntersectionObsState {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        visitor(self.callback);
        visitor(self.root);
        for &r in self.records.borrow().iter() {
            visitor(r);
        }
    }
}

fn parse_thresholds(vm: &mut Vm, opts: Option<Handle>) -> Vec<f64> {
    let Some(obj) = opts else {
        return vec![0.0];
    };
    let Ok(val) = get_prop(vm, obj, "threshold") else {
        return vec![0.0];
    };
    if let Some(arr) = val.as_handle()
        && let Ok(len_v) = get_prop(vm, arr, "length")
    {
        let len = vm.to_number(len_v) as usize;
        if len > 0 && len <= 128 {
            let mut out = Vec::with_capacity(len);
            for i in 0..len {
                if let Ok(item) = get_prop(vm, arr, &i.to_string()) {
                    let n = vm.to_number(item);
                    if n.is_finite() {
                        out.push(n.clamp(0.0, 1.0));
                    }
                }
            }
            if !out.is_empty() {
                out.sort_by(f64::total_cmp);
                return out;
            }
        }
    }
    let n = vm.to_number(val);
    if n.is_finite() {
        vec![n.clamp(0.0, 1.0)]
    } else {
        vec![0.0]
    }
}

fn intersection_observer_ctor(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let cb = arg(args, 0);
    if !is_callable(cb) {
        return Err(type_error(
            "IntersectionObserver requires a callable callback",
        ));
    }
    let opts = arg(args, 1).as_handle();
    let root = opts
        .and_then(|o| get_prop(vm, o, "root").ok())
        .filter(|v| !v.is_undefined())
        .unwrap_or_else(js_null);
    let root_margin = opts
        .and_then(|o| get_prop(vm, o, "rootMargin").ok())
        .filter(|v| !v.is_undefined())
        .map_or_else(|| "0px 0px 0px 0px".to_owned(), |v| vm.format_value(v));
    let thresholds = parse_thresholds(vm, opts);
    let t_vals: Vec<JsValue> = thresholds.into_iter().map(js_num).collect();
    let t_arr = alloc_array(vm, t_vals)?;
    let rm_val = js_str(vm, &root_margin)?;
    let st = IntersectionObsState {
        callback: cb,
        root,
        doc_id: crate::js::iframe_lifecycle::active_doc_id(vm),
        targets: RefCell::new(Vec::new()),
        records: RefCell::new(Vec::new()),
    };
    let obj = install_host_data_object(vm, vm.object_proto(), st)?;
    define_readonly_prop(vm, obj, "root", root)?;
    define_readonly_prop(vm, obj, "rootMargin", rm_val)?;
    define_readonly_prop(vm, obj, "thresholds", JsValue::from_handle(t_arr))?;
    define_method(vm, obj, "observe", Box::new(io_observe))?;
    define_method(vm, obj, "unobserve", Box::new(io_unobserve))?;
    define_method(vm, obj, "disconnect", Box::new(io_disconnect))?;
    define_method(vm, obj, "takeRecords", Box::new(io_take_records))?;
    Ok(JsValue::from_handle(obj))
}

fn io_observe(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = require_live_handle(vm, arg(args, 0))?;
    let (w, h) = measure_element_box(vm, &target);
    let iw = w.min(1280.0);
    let ih = h.min(720.0);
    let ratio = if w > 0.0 && h > 0.0 {
        ((iw * ih) / (w * h)).clamp(0.0, 1.0)
    } else {
        1.0
    };
    let time = with_bridge(vm, |s| s.elapsed_ms()).unwrap_or(0.0);
    let b_rect = build_dom_rect(vm, 0.0, 0.0, w, h)?;
    let i_rect = build_dom_rect(vm, 0.0, 0.0, iw, ih)?;
    let r_rect = build_dom_rect(vm, 0.0, 0.0, 1280.0, 720.0)?;
    let t_val = JsValue::from_handle(make_element_object(target.clone(), vm)?);
    let entry = alloc_object(vm)?;
    crate::js::idl_core_ctors::set_instance_proto(vm, entry, "IntersectionObserverEntry");
    define_readonly_prop(vm, entry, "target", t_val)?;
    define_readonly_prop(
        vm,
        entry,
        "boundingClientRect",
        JsValue::from_handle(b_rect),
    )?;
    define_readonly_prop(vm, entry, "intersectionRect", JsValue::from_handle(i_rect))?;
    define_readonly_prop(vm, entry, "rootBounds", JsValue::from_handle(r_rect))?;
    define_readonly_prop(vm, entry, "intersectionRatio", js_num(ratio))?;
    define_readonly_prop(vm, entry, "isIntersecting", js_bool(ratio > 0.0))?;
    define_readonly_prop(vm, entry, "time", js_num(time))?;
    let delivery = if let Some(st) = get_this_data::<IntersectionObsState>(vm, this) {
        let mut targets = st.targets.borrow_mut();
        if !targets.contains(&target) {
            targets.push(target);
        }
        st.records.borrow_mut().push(JsValue::from_handle(entry));
        Some((st.callback, st.doc_id))
    } else {
        None
    };
    if let Some((cb, doc_id)) = delivery
        && let Ok((timer_id, max_timers)) = with_bridge(vm, |state| {
            let next = state.next_timer_id;
            state.next_timer_id = state.next_timer_id.saturating_add(1);
            (next, state.limits.max_timers)
        })
    {
        let obs_val = this;
        let deliver_fn = vm.alloc_host_method(Box::new(move |vm, _, _| {
            let taken = get_this_data::<IntersectionObsState>(vm, obs_val)
                .map(|st| std::mem::take(&mut *st.records.borrow_mut()))
                .unwrap_or_default();
            if taken.is_empty() {
                return Ok(js_undef());
            }
            let arr = alloc_array(vm, taken)?;
            let _ = crate::js::iframe_lifecycle::call_in_doc(
                vm,
                doc_id,
                cb,
                obs_val,
                &[JsValue::from_handle(arr), obs_val],
            )?;
            Ok(js_undef())
        }))?;
        let _ = crate::js::web_apis::push_host_timer(
            vm,
            crate::js::web_apis::TimerEntry {
                id: timer_id,
                delay_ms: 0,
                interval_ms: None,
                nesting_level: 0,
                doc_id,
                callback: deliver_fn,
            },
            max_timers,
        );
    }
    Ok(js_undef())
}

fn io_unobserve(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    if let Some(target) = read_handle_from_value(vm, arg(args, 0))
        && let Some(st) = get_this_data::<IntersectionObsState>(vm, this)
    {
        st.targets.borrow_mut().retain(|t| t != &target);
    }
    Ok(js_undef())
}

fn io_disconnect(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    if let Some(st) = get_this_data::<IntersectionObsState>(vm, this) {
        st.targets.borrow_mut().clear();
        st.records.borrow_mut().clear();
    }
    Ok(js_undef())
}

fn io_take_records(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let taken = get_this_data::<IntersectionObsState>(vm, this)
        .map(|st| std::mem::take(&mut *st.records.borrow_mut()))
        .unwrap_or_default();
    Ok(JsValue::from_handle(alloc_array(vm, taken)?))
}
