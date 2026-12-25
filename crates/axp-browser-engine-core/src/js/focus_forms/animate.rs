//! Web Animations API (`Element.prototype.animate`) returning a stateful `Animation` object.

use std::any::Any;
use std::collections::HashMap;

use ecmar::heap::CellRef;
use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::js::dom_bridge::with_bridge;
use crate::js::dom_extras::{camel_to_kebab, set_style_prop};
use crate::js::ecmar_rt::{
    arg, arg_str, define_accessor, define_method, get_prop, get_this_data, get_this_data_mut,
    get_vm_data, install_host_data_object, js_bool, js_null, js_num, js_str, js_undef,
    make_dom_exception_obj, make_pending_promise, make_resolved_promise, pin_internal_gc_root,
    set_vm_data,
};
use crate::js::element::{ElementHandle, require_live_handle};
use crate::js::event_ctors::build_event_object;
use crate::js::web_apis::{TimerEntry, push_host_timer};

const MAX_TIMER_DELAY_MS: f64 = 60_000.0;

#[derive(Clone, Copy)]
struct AnimationRegistryRoot(Handle);

struct AnimationRegistry {
    next_id: u64,
    active: HashMap<u64, Handle>,
}

impl Default for AnimationRegistry {
    fn default() -> Self {
        Self {
            next_id: 1,
            active: HashMap::new(),
        }
    }
}

impl HostData for AnimationRegistry {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for &handle in self.active.values() {
            visitor(JsValue::from_handle(handle));
        }
    }
}

fn ensure_registry_root(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = get_vm_data::<AnimationRegistryRoot>(vm) {
        return Ok(root.0);
    }
    let holder = install_host_data_object(vm, None, AnimationRegistry::default())?;
    pin_internal_gc_root(vm, holder);
    set_vm_data(vm, AnimationRegistryRoot(holder));
    Ok(holder)
}

fn register_animation(vm: &mut Vm, anim: Handle) -> EcmaResult<u64> {
    let root = ensure_registry_root(vm)?;
    let Some(reg) = vm.host_data_mut::<AnimationRegistry>(root) else {
        return Ok(0);
    };
    let id = reg.next_id;
    reg.next_id = reg.next_id.saturating_add(1);
    reg.active.insert(id, anim);
    Ok(id)
}

fn lookup_active_animation(vm: &Vm, reg_id: u64) -> Option<Handle> {
    let root = get_vm_data::<AnimationRegistryRoot>(vm)?;
    vm.host_data::<AnimationRegistry>(root.0)?
        .active
        .get(&reg_id)
        .copied()
}

fn unregister_animation(vm: &mut Vm, reg_id: u64) {
    if let Some(root) = get_vm_data::<AnimationRegistryRoot>(vm).copied()
        && let Some(reg) = vm.host_data_mut::<AnimationRegistry>(root.0)
    {
        reg.active.remove(&reg_id);
    }
}

struct AnimationOptions {
    duration_ms: f64,
    fill: String,
    iterations: f64,
    delay_ms: f64,
    id: String,
}

impl Default for AnimationOptions {
    fn default() -> Self {
        Self {
            duration_ms: 0.0,
            fill: "none".to_owned(),
            iterations: 1.0,
            delay_ms: 0.0,
            id: String::new(),
        }
    }
}

impl AnimationOptions {
    fn active_end_time(&self) -> f64 {
        if !self.iterations.is_finite() {
            return f64::INFINITY;
        }
        self.delay_ms.max(0.0) + self.duration_ms * self.iterations
    }

    fn commits_on_finish(&self) -> bool {
        self.fill == "forwards" || self.fill == "both"
    }
}

struct AnimationState {
    reg_id: u64,
    target: ElementHandle,
    final_styles: Vec<(String, String)>,
    opts: AnimationOptions,
    play_state: String,
    current_time: Option<f64>,
    start_time: Option<f64>,
    playback_rate: f64,
    ready: JsValue,
    finished: JsValue,
    resolve: JsValue,
    reject: JsValue,
    settled: bool,
    onfinish: JsValue,
    oncancel: JsValue,
    onremove: JsValue,
    listeners: HashMap<String, Vec<JsValue>>,
}

impl HostData for AnimationState {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        visitor(self.ready);
        visitor(self.finished);
        visitor(self.resolve);
        visitor(self.reject);
        visitor(self.onfinish);
        visitor(self.oncancel);
        visitor(self.onremove);
        for cbs in self.listeners.values() {
            for &cb in cbs {
                visitor(cb);
            }
        }
    }
}

fn is_callable(vm: &Vm, val: JsValue) -> bool {
    val.as_handle().is_some_and(|h| {
        matches!(
            vm.heap.cell(h),
            Some(CellRef::Function(_) | CellRef::NativeFn(_) | CellRef::Proxy(_))
        )
    })
}

fn is_keyframe_meta(key: &str) -> bool {
    matches!(key, "offset" | "easing" | "composite")
}

fn parse_keyframes(vm: &mut Vm, val: JsValue) -> Vec<(String, String)> {
    let Some(h) = val.as_handle() else {
        return Vec::new();
    };
    let mut final_map: HashMap<String, String> = HashMap::new();
    if let Some(items) = vm.heap.array(h).map(|s| s.to_vec()) {
        for item in items {
            collect_object_frame_styles(vm, item, false, &mut final_map);
        }
    } else {
        collect_object_frame_styles(vm, val, true, &mut final_map);
    }
    final_map.into_iter().collect()
}

fn collect_object_frame_styles(
    vm: &mut Vm,
    frame_val: JsValue,
    unwrap_arrays: bool,
    out: &mut HashMap<String, String>,
) {
    let Some(frame_h) = frame_val.as_handle() else {
        return;
    };
    let keys: Vec<String> = match vm.heap.obj(frame_h) {
        Some(obj) => vm
            .shapes
            .keys(obj.shape())
            .iter()
            .filter(|k| !k.is_private())
            .map(|k| vm.shapes.key_name(*k).into_owned())
            .collect(),
        None => return,
    };
    for key in keys {
        if is_keyframe_meta(&key) {
            continue;
        }
        let Ok(raw_v) = get_prop(vm, frame_h, &key) else {
            continue;
        };
        let picked = if unwrap_arrays {
            raw_v
                .as_handle()
                .and_then(|arr_h| vm.heap.array(arr_h))
                .and_then(|items| items.last().copied())
                .unwrap_or(raw_v)
        } else {
            raw_v
        };
        if picked.is_nullish() {
            continue;
        }
        let kebab = camel_to_kebab(&key).into_owned();
        out.insert(kebab, vm.format_value(picked));
    }
}

fn parse_options(vm: &mut Vm, val: JsValue) -> AnimationOptions {
    let mut opts = AnimationOptions::default();
    if val.is_nullish() {
        return opts;
    }
    let Some(h) = val.as_handle() else {
        let n = vm.to_number(val);
        if n.is_finite() && n > 0.0 {
            opts.duration_ms = n;
        }
        return opts;
    };
    if let Ok(d) = get_prop(vm, h, "duration")
        && !d.is_nullish()
    {
        let n = vm.to_number(d);
        if n.is_finite() && n > 0.0 {
            opts.duration_ms = n;
        }
    }
    if let Ok(f) = get_prop(vm, h, "fill")
        && !f.is_nullish()
    {
        opts.fill = vm.format_value(f);
    }
    if let Ok(it) = get_prop(vm, h, "iterations")
        && !it.is_nullish()
    {
        let n = vm.to_number(it);
        if !n.is_nan() && n >= 0.0 {
            opts.iterations = n;
        }
    }
    if let Ok(delay) = get_prop(vm, h, "delay")
        && !delay.is_nullish()
    {
        let n = vm.to_number(delay);
        if n.is_finite() {
            opts.delay_ms = n;
        }
    }
    if let Ok(id) = get_prop(vm, h, "id")
        && !id.is_nullish()
    {
        opts.id = vm.format_value(id);
    }
    opts
}

fn apply_final_styles(vm: &Vm, target: &ElementHandle, styles: &[(String, String)]) {
    for (prop, value) in styles {
        set_style_prop(vm, target, prop, value);
    }
}

fn dispatch_animation_event(vm: &mut Vm, anim: Handle, event_type: &str) {
    let anim_val = JsValue::from_handle(anim);
    let (handler, listeners) = match vm.host_data::<AnimationState>(anim) {
        Some(st) => {
            let h = match event_type {
                "finish" => st.onfinish,
                "cancel" => st.oncancel,
                "remove" => st.onremove,
                _ => js_null(),
            };
            let list = st.listeners.get(event_type).cloned().unwrap_or_default();
            (h, list)
        }
        None => return,
    };
    if !is_callable(vm, handler) && listeners.is_empty() {
        return;
    }
    let Ok(ev_h) = build_event_object(vm, event_type, false, false, None, anim_val) else {
        return;
    };
    let ev_val = JsValue::from_handle(ev_h);
    if is_callable(vm, handler) {
        let _ = vm.call_value(handler, anim_val, &[ev_val]);
    }
    for cb in listeners {
        if is_callable(vm, cb) {
            let _ = vm.call_value(cb, anim_val, &[ev_val]);
        }
    }
}

fn finish_animation(vm: &mut Vm, anim: Handle) -> EcmaResult<()> {
    let anim_val = JsValue::from_handle(anim);
    let (reg_id, resolve, should_settle, target, styles_to_apply) =
        match vm.host_data_mut::<AnimationState>(anim) {
            Some(st) => {
                if st.play_state == "finished" && st.settled {
                    return Ok(());
                }
                let end_time = st.opts.active_end_time();
                st.play_state = "finished".to_owned();
                st.current_time = Some(end_time);
                let should_settle = !st.settled;
                st.settled = true;
                let styles = if st.opts.commits_on_finish() {
                    Some(st.final_styles.clone())
                } else {
                    None
                };
                (st.reg_id, st.resolve, should_settle, st.target.clone(), styles)
            }
            None => return Ok(()),
        };
    unregister_animation(vm, reg_id);
    if let Some(styles) = styles_to_apply {
        apply_final_styles(vm, &target, &styles);
    }
    if should_settle {
        let _ = vm.call_value(resolve, js_undef(), &[anim_val]);
        dispatch_animation_event(vm, anim, "finish");
    }
    Ok(())
}

fn cancel_animation(vm: &mut Vm, anim: Handle) -> EcmaResult<()> {
    let (reg_id, reject, should_settle) = match vm.host_data_mut::<AnimationState>(anim) {
        Some(st) => {
            if st.play_state == "idle" && st.settled {
                return Ok(());
            }
            st.play_state = "idle".to_owned();
            st.current_time = None;
            st.start_time = None;
            let should_settle = !st.settled;
            st.settled = true;
            (st.reg_id, st.reject, should_settle)
        }
        None => return Ok(()),
    };
    unregister_animation(vm, reg_id);
    if should_settle {
        let err = make_dom_exception_obj(vm, "AbortError", "The user aborted a request.")?;
        let _ = vm.call_value(reject, js_undef(), &[err]);
        dispatch_animation_event(vm, anim, "cancel");
    }
    Ok(())
}

fn schedule_finish_timer(vm: &mut Vm, reg_id: u64, delay_ms: u64, doc_id: Option<u32>) {
    let Ok((timer_id, max_timers)) = with_bridge(vm, |state| {
        let next = state.next_timer_id;
        state.next_timer_id = state.next_timer_id.saturating_add(1);
        (next, state.limits.max_timers)
    }) else {
        return;
    };
    let Ok(cb) = vm.alloc_host_fn(Box::new(move |vm, _args| {
        if let Some(anim) = lookup_active_animation(vm, reg_id) {
            let running = vm
                .host_data::<AnimationState>(anim)
                .is_some_and(|st| st.play_state == "running");
            if running {
                finish_animation(vm, anim)?;
            }
        }
        Ok(js_undef())
    })) else {
        return;
    };
    let _ = push_host_timer(
        vm,
        TimerEntry {
            id: timer_id,
            delay_ms,
            interval_ms: None,
            nesting_level: 0,
            doc_id,
            callback: cb,
        },
        max_timers,
    );
}

fn attach_animation_props(vm: &mut Vm, anim: Handle) -> EcmaResult<()> {
    define_accessor(
        vm,
        anim,
        "playState",
        Some(Box::new(|vm, this, _| {
            let s = get_this_data::<AnimationState>(vm, this)
                .map_or("idle", |st| st.play_state.as_str())
                .to_owned();
            js_str(vm, &s)
        })),
        None,
    )?;
    define_accessor(
        vm,
        anim,
        "currentTime",
        Some(Box::new(|vm, this, _| {
            Ok(get_this_data::<AnimationState>(vm, this)
                .and_then(|st| st.current_time)
                .map_or_else(js_null, js_num))
        })),
        Some(Box::new(|vm, this, args| {
            let val = arg(args, 0);
            let next = if val.is_nullish() {
                None
            } else {
                let n = vm.to_number(val);
                n.is_finite().then_some(n)
            };
            if let Some(st) = get_this_data_mut::<AnimationState>(vm, this) {
                st.current_time = next;
            }
            Ok(js_undef())
        })),
    )?;
    define_accessor(
        vm,
        anim,
        "startTime",
        Some(Box::new(|vm, this, _| {
            Ok(get_this_data::<AnimationState>(vm, this)
                .and_then(|st| st.start_time)
                .map_or_else(js_null, js_num))
        })),
        Some(Box::new(|vm, this, args| {
            let val = arg(args, 0);
            let next = if val.is_nullish() {
                None
            } else {
                let n = vm.to_number(val);
                n.is_finite().then_some(n)
            };
            if let Some(st) = get_this_data_mut::<AnimationState>(vm, this) {
                st.start_time = next;
            }
            Ok(js_undef())
        })),
    )?;
    define_accessor(
        vm,
        anim,
        "playbackRate",
        Some(Box::new(|vm, this, _| {
            let rate = get_this_data::<AnimationState>(vm, this).map_or(1.0, |st| st.playback_rate);
            Ok(js_num(rate))
        })),
        Some(Box::new(|vm, this, args| {
            let n = vm.to_number(arg(args, 0));
            if n.is_finite()
                && let Some(st) = get_this_data_mut::<AnimationState>(vm, this)
            {
                st.playback_rate = n;
            }
            Ok(js_undef())
        })),
    )?;
    define_accessor(
        vm,
        anim,
        "id",
        Some(Box::new(|vm, this, _| {
            let id = get_this_data::<AnimationState>(vm, this)
                .map(|st| st.opts.id.clone())
                .unwrap_or_default();
            js_str(vm, &id)
        })),
        Some(Box::new(|vm, this, args| {
            let next = arg_str(vm, args, 0);
            if let Some(st) = get_this_data_mut::<AnimationState>(vm, this) {
                st.opts.id = next;
            }
            Ok(js_undef())
        })),
    )?;
    define_accessor(
        vm,
        anim,
        "ready",
        Some(Box::new(|vm, this, _| {
            Ok(get_this_data::<AnimationState>(vm, this).map_or_else(js_undef, |st| st.ready))
        })),
        None,
    )?;
    define_accessor(
        vm,
        anim,
        "finished",
        Some(Box::new(|vm, this, _| {
            Ok(get_this_data::<AnimationState>(vm, this).map_or_else(js_undef, |st| st.finished))
        })),
        None,
    )?;
    define_accessor(
        vm,
        anim,
        "onfinish",
        Some(Box::new(|vm, this, _| {
            Ok(get_this_data::<AnimationState>(vm, this).map_or_else(js_null, |st| st.onfinish))
        })),
        Some(Box::new(|vm, this, args| {
            let v = arg(args, 0);
            let handler = if is_callable(vm, v) { v } else { js_null() };
            if let Some(st) = get_this_data_mut::<AnimationState>(vm, this) {
                st.onfinish = handler;
            }
            Ok(js_undef())
        })),
    )?;
    define_accessor(
        vm,
        anim,
        "oncancel",
        Some(Box::new(|vm, this, _| {
            Ok(get_this_data::<AnimationState>(vm, this).map_or_else(js_null, |st| st.oncancel))
        })),
        Some(Box::new(|vm, this, args| {
            let v = arg(args, 0);
            let handler = if is_callable(vm, v) { v } else { js_null() };
            if let Some(st) = get_this_data_mut::<AnimationState>(vm, this) {
                st.oncancel = handler;
            }
            Ok(js_undef())
        })),
    )?;
    define_accessor(
        vm,
        anim,
        "onremove",
        Some(Box::new(|vm, this, _| {
            Ok(get_this_data::<AnimationState>(vm, this).map_or_else(js_null, |st| st.onremove))
        })),
        Some(Box::new(|vm, this, args| {
            let v = arg(args, 0);
            let handler = if is_callable(vm, v) { v } else { js_null() };
            if let Some(st) = get_this_data_mut::<AnimationState>(vm, this) {
                st.onremove = handler;
            }
            Ok(js_undef())
        })),
    )?;
    Ok(())
}

fn attach_animation_methods(vm: &mut Vm, anim: Handle) -> EcmaResult<()> {
    define_method(
        vm,
        anim,
        "finish",
        Box::new(|vm, this, _| {
            if let Some(h) = this.as_handle() {
                finish_animation(vm, h)?;
            }
            Ok(js_undef())
        }),
    )?;
    define_method(
        vm,
        anim,
        "cancel",
        Box::new(|vm, this, _| {
            if let Some(h) = this.as_handle() {
                cancel_animation(vm, h)?;
            }
            Ok(js_undef())
        }),
    )?;
    define_method(
        vm,
        anim,
        "pause",
        Box::new(|vm, this, _| {
            if let Some(st) = get_this_data_mut::<AnimationState>(vm, this)
                && st.play_state == "running"
            {
                st.play_state = "paused".to_owned();
            }
            Ok(js_undef())
        }),
    )?;
    define_method(
        vm,
        anim,
        "play",
        Box::new(|vm, this, _| {
            let need_promise = get_this_data::<AnimationState>(vm, this)
                .is_some_and(|st| st.play_state == "idle" && st.settled);
            let new_promise = if need_promise {
                Some(make_pending_promise(vm)?)
            } else {
                None
            };
            if let Some(st) = get_this_data_mut::<AnimationState>(vm, this) {
                st.play_state = "running".to_owned();
                if st.start_time.is_none() {
                    st.start_time = Some(0.0);
                }
                if st.current_time.is_none() {
                    st.current_time = Some(0.0);
                }
                if let Some((p, res, rej)) = new_promise {
                    st.finished = JsValue::from_handle(p);
                    st.resolve = res;
                    st.reject = rej;
                    st.settled = false;
                }
            }
            Ok(js_undef())
        }),
    )?;
    define_method(
        vm,
        anim,
        "reverse",
        Box::new(|vm, this, _| {
            if let Some(st) = get_this_data_mut::<AnimationState>(vm, this) {
                st.playback_rate = -st.playback_rate;
                if st.play_state != "running" {
                    st.play_state = "running".to_owned();
                }
            }
            Ok(js_undef())
        }),
    )?;
    define_method(
        vm,
        anim,
        "commitStyles",
        Box::new(|vm, this, _| {
            let target_and_styles = get_this_data::<AnimationState>(vm, this)
                .map(|st| (st.target.clone(), st.final_styles.clone()));
            if let Some((target, styles)) = target_and_styles {
                apply_final_styles(vm, &target, &styles);
            }
            Ok(js_undef())
        }),
    )?;
    define_method(vm, anim, "persist", Box::new(|_vm, _this, _| Ok(js_undef())))?;
    attach_animation_event_target(vm, anim)?;
    Ok(())
}

fn attach_animation_event_target(vm: &mut Vm, anim: Handle) -> EcmaResult<()> {
    define_method(
        vm,
        anim,
        "addEventListener",
        Box::new(|vm, this, args| {
            let ev_type = arg_str(vm, args, 0);
            let cb = arg(args, 1);
            if !ev_type.is_empty()
                && is_callable(vm, cb)
                && let Some(st) = get_this_data_mut::<AnimationState>(vm, this)
            {
                let list = st.listeners.entry(ev_type).or_default();
                if !list.contains(&cb) {
                    list.push(cb);
                }
            }
            Ok(js_undef())
        }),
    )?;
    define_method(
        vm,
        anim,
        "removeEventListener",
        Box::new(|vm, this, args| {
            let ev_type = arg_str(vm, args, 0);
            let cb = arg(args, 1);
            if let Some(st) = get_this_data_mut::<AnimationState>(vm, this)
                && let Some(list) = st.listeners.get_mut(&ev_type)
            {
                list.retain(|&item| item != cb);
            }
            Ok(js_undef())
        }),
    )?;
    define_method(
        vm,
        anim,
        "dispatchEvent",
        Box::new(|vm, this, args| {
            let ev_val = arg(args, 0);
            let Some(ev_h) = ev_val.as_handle() else {
                return Ok(js_bool(false));
            };
            let ev_type = get_prop(vm, ev_h, "type")
                .map(|v| vm.format_value(v))
                .unwrap_or_default();
            if let Some(anim_h) = this.as_handle() {
                dispatch_animation_event(vm, anim_h, &ev_type);
            }
            Ok(js_bool(true))
        }),
    )?;
    Ok(())
}

/// Implementation of `Element.prototype.animate(keyframes, options)`.
pub(crate) fn element_animate(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let target = require_live_handle(vm, this)?;
    let final_styles = parse_keyframes(vm, arg(args, 0));
    let opts = parse_options(vm, arg(args, 1));
    let doc_id = target.doc_id;
    let total_ms = opts.active_end_time();
    let instant_finish = total_ms == 0.0;
    let should_schedule_timer = !instant_finish && total_ms.is_finite();
    let (finished_h, resolve, reject) = make_pending_promise(vm)?;

    let state = AnimationState {
        reg_id: 0,
        target,
        final_styles,
        opts,
        play_state: "running".to_owned(),
        current_time: Some(0.0),
        start_time: Some(0.0),
        playback_rate: 1.0,
        ready: js_undef(),
        finished: JsValue::from_handle(finished_h),
        resolve,
        reject,
        settled: false,
        onfinish: js_null(),
        oncancel: js_null(),
        onremove: js_null(),
        listeners: HashMap::new(),
    };

    let anim = install_host_data_object(vm, vm.object_proto(), state)?;
    let anim_val = JsValue::from_handle(anim);
    let ready = make_resolved_promise(vm, anim_val)?;
    if let Some(st) = vm.host_data_mut::<AnimationState>(anim) {
        st.ready = ready;
    }
    attach_animation_props(vm, anim)?;
    attach_animation_methods(vm, anim)?;

    let reg_id = register_animation(vm, anim)?;
    if let Some(st) = vm.host_data_mut::<AnimationState>(anim) {
        st.reg_id = reg_id;
    }

    if instant_finish {
        finish_animation(vm, anim)?;
    } else if should_schedule_timer {
        let clamped_ms = total_ms.round().clamp(0.0, MAX_TIMER_DELAY_MS) as u64;
        schedule_finish_timer(vm, reg_id, clamped_ms, doc_id);
    }
    Ok(anim_val)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::rc::Rc;

    use ecmar::Realm;

    use crate::dom::parse_html_chunked;
    use crate::js::backend::JsLimits;
    use crate::js::dom_bridge::{DomBridgeState, install_dom_globals};

    fn run(html: &str, script: &str) -> Vec<String> {
        let dom = parse_html_chunked(html);
        let state = Rc::new(RefCell::new(DomBridgeState::new(
            dom,
            JsLimits::default(),
            Some("http://127.0.0.1:8080/index.html".to_owned()),
            crate::js::FetchCacheMap::default(),
            HashMap::new(),
            HashMap::new(),
        )));
        let mut realm = Realm::new().expect("realm init");
        let vm = realm.vm_mut();
        let _window = install_dom_globals(vm, Rc::clone(&state)).expect("install globals");
        vm.eval_source(script).expect("eval script");
        let _ = vm.drain_microtasks();
        state.borrow().console_logs.clone()
    }

    #[test]
    fn element_animate_lifecycle_and_forwards_fill() {
        let logs = run(
            r#"<html><body><div id="tile"></div></body></html>"#,
            r#"
            const el = document.getElementById("tile");
            const anim = el.animate([{ opacity: 0 }, { opacity: 1 }], { duration: 10, fill: "forwards" });
            let evs = [];
            anim.addEventListener("finish", () => evs.push("ev-finish"));
            anim.onfinish = () => evs.push("onfinish");
            anim.finished.then((a) => console.log("finished:" + (a === anim) + ":" + a.playState));
            console.log("initial:" + anim.playState + ":" + anim.playbackRate + ":" + (typeof anim.ready.then));
            anim.pause();
            console.log("paused:" + anim.playState);
            anim.play();
            console.log("playing:" + anim.playState);
            anim.finish();
            console.log("after:" + anim.playState + ":" + el.style.opacity + ":" + evs.join(","));

            const el2 = document.createElement("div");
            const anim2 = el2.animate({ transform: ["scale(1)", "scale(2)"] }, 100);
            let cancelled = false;
            anim2.oncancel = () => { cancelled = true; };
            anim2.finished.catch((e) => console.log("rejected:" + e.name));
            anim2.cancel();
            console.log("cancel:" + anim2.playState + ":" + cancelled);
            anim2.commitStyles();
            console.log("committed:" + el2.style.transform);
            "#,
        );
        assert_eq!(
            logs,
            vec![
                "initial:running:1:function",
                "paused:paused",
                "playing:running",
                "after:finished:1:onfinish,ev-finish",
                "cancel:idle:true",
                "committed:scale(2)",
                "finished:true:finished",
                "rejected:AbortError",
            ]
        );
    }
}
