//! `navigator.xr` (`XRSystem`) and `XRSession` bindings for W3C WebXR Device API 1.0.

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::js::ecmar_rt::{
    alloc_object, arg, arg_f64, define_accessor, define_method, define_readonly_prop, get_prop,
    get_this_data, install_host_data_object, js_bool, js_num, js_str, js_undef,
    make_dom_exception_obj, make_rejected_promise, make_resolved_promise, make_type_error_obj,
    pin_internal_gc_root, range_error, set_prop, set_vm_data, type_error,
};
use crate::js::events::{is_valid_listener, parse_listener_options};
use crate::js::gc_roots::{push_gc_root, restore_gc_roots, save_gc_roots};
use crate::js::iframe_lifecycle::{active_doc_id, call_in_doc};
use crate::js::web_std::is_callable;

use super::frame::attach_frame_proto;
use super::math::RigidTransform;
use super::objects::{
    attach_input_source_array_proto, attach_ref_space_proto, attach_render_state_proto,
    attach_rigid_transform_proto, attach_viewport_proto, attach_webgl_layer_proto, illegal_ctor,
    input_source_event_ctor, make_input_source_array, make_reference_space, make_render_state,
    make_session_event, ref_space_event_ctor, rigid_transform_ctor, session_event_ctor,
    webgl_layer_ctor,
};
use super::types::{
    MAX_XR_LISTENERS, MAX_XR_RAF_CALLBACKS, MAX_XR_SESSIONS, XrListenerEntry, XrPrototypes,
    XrRafEntry, XrRenderStateSnapshot, XrRuntimeRoot, XrRuntimeState, XrSessionHandle,
    XrSessionMode, XrSessionState, XrSystemTag, xr_runtime, xr_runtime_mut,
};

fn set_proto_chain(vm: &mut Vm, child: Handle, parent: Option<Handle>) {
    if let Some(p) = parent
        && let Some(mut obj) = vm.heap.obj_mut(child)
    {
        obj.set_proto(Some(p));
    }
}

fn event_target_proto(vm: &mut Vm) -> Option<Handle> {
    let ctor = vm.get_global("EventTarget")?;
    vm.get_property(ctor, "prototype").ok()?.as_handle()
}

fn event_proto(vm: &mut Vm) -> Option<Handle> {
    let ctor = vm.get_global("Event")?;
    vm.get_property(ctor, "prototype").ok()?.as_handle()
}

fn register_xr_ctor(
    vm: &mut Vm,
    window: Handle,
    name: &str,
    ctor_fn: ecmar::HostMethodFn,
) -> EcmaResult<(Handle, Handle)> {
    let (ctor, proto) = vm.create_constructor(ctor_fn)?;
    crate::js::ecmar_rt::define_to_string_tag(vm, proto, name)?;
    let val = JsValue::from_handle(ctor);
    set_prop(vm, window, name, val)?;
    vm.set_global(name, val);
    Ok((ctor, proto))
}

/// Install `navigator.xr` and all WebXR Device API 1.0 constructors on `window` and `globalThis`.
pub(crate) fn install_webxr_apis(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    let holder = install_host_data_object(vm, None, XrRuntimeState::default())?;
    pin_internal_gc_root(vm, holder);
    set_vm_data(vm, XrRuntimeRoot(holder));

    let et_proto = event_target_proto(vm);
    let ev_proto = event_proto(vm);

    let (_, system_proto) = register_xr_ctor(vm, window, "XRSystem", Box::new(illegal_ctor))?;
    set_proto_chain(vm, system_proto, et_proto);
    attach_system_proto(vm, system_proto)?;

    let (_, session_proto) = register_xr_ctor(vm, window, "XRSession", Box::new(illegal_ctor))?;
    set_proto_chain(vm, session_proto, et_proto);
    attach_session_proto(vm, session_proto)?;

    let (_, frame_proto) = register_xr_ctor(vm, window, "XRFrame", Box::new(illegal_ctor))?;
    attach_frame_proto(vm, frame_proto)?;

    let (_, render_state_proto) =
        register_xr_ctor(vm, window, "XRRenderState", Box::new(illegal_ctor))?;
    attach_render_state_proto(vm, render_state_proto)?;

    let (_, space_proto) = register_xr_ctor(vm, window, "XRSpace", Box::new(illegal_ctor))?;
    let (_, ref_space_proto) =
        register_xr_ctor(vm, window, "XRReferenceSpace", Box::new(illegal_ctor))?;
    set_proto_chain(vm, ref_space_proto, Some(space_proto));
    attach_ref_space_proto(vm, ref_space_proto)?;

    let (_, pose_proto) = register_xr_ctor(vm, window, "XRPose", Box::new(illegal_ctor))?;
    let (_, viewer_pose_proto) =
        register_xr_ctor(vm, window, "XRViewerPose", Box::new(illegal_ctor))?;
    set_proto_chain(vm, viewer_pose_proto, Some(pose_proto));

    let (_, view_proto) = register_xr_ctor(vm, window, "XRView", Box::new(illegal_ctor))?;
    let (_, rigid_transform_proto) = register_xr_ctor(
        vm,
        window,
        "XRRigidTransform",
        Box::new(rigid_transform_ctor),
    )?;
    attach_rigid_transform_proto(vm, rigid_transform_proto)?;

    let (_, viewport_proto) = register_xr_ctor(vm, window, "XRViewport", Box::new(illegal_ctor))?;
    attach_viewport_proto(vm, viewport_proto)?;

    let (layer_ctor, webgl_layer_proto) =
        register_xr_ctor(vm, window, "XRWebGLLayer", Box::new(webgl_layer_ctor))?;
    attach_webgl_layer_proto(vm, layer_ctor, webgl_layer_proto)?;

    let (_, input_source_proto) =
        register_xr_ctor(vm, window, "XRInputSource", Box::new(illegal_ctor))?;
    let (_, input_source_array_proto) =
        register_xr_ctor(vm, window, "XRInputSourceArray", Box::new(illegal_ctor))?;
    attach_input_source_array_proto(vm, input_source_array_proto)?;

    let (_, session_event_proto) =
        register_xr_ctor(vm, window, "XRSessionEvent", Box::new(session_event_ctor))?;
    set_proto_chain(vm, session_event_proto, ev_proto);

    let (_, input_source_event_proto) = register_xr_ctor(
        vm,
        window,
        "XRInputSourceEvent",
        Box::new(input_source_event_ctor),
    )?;
    set_proto_chain(vm, input_source_event_proto, ev_proto);

    let (_, ref_space_event_proto) = register_xr_ctor(
        vm,
        window,
        "XRReferenceSpaceEvent",
        Box::new(ref_space_event_ctor),
    )?;
    set_proto_chain(vm, ref_space_event_proto, ev_proto);

    if let Some(state) = xr_runtime_mut(vm) {
        state.protos = XrPrototypes {
            system_proto: Some(system_proto),
            session_proto: Some(session_proto),
            frame_proto: Some(frame_proto),
            render_state_proto: Some(render_state_proto),
            space_proto: Some(space_proto),
            ref_space_proto: Some(ref_space_proto),
            pose_proto: Some(pose_proto),
            viewer_pose_proto: Some(viewer_pose_proto),
            view_proto: Some(view_proto),
            rigid_transform_proto: Some(rigid_transform_proto),
            viewport_proto: Some(viewport_proto),
            webgl_layer_proto: Some(webgl_layer_proto),
            input_source_proto: Some(input_source_proto),
            input_source_array_proto: Some(input_source_array_proto),
            session_event_proto: Some(session_event_proto),
            input_source_event_proto: Some(input_source_event_proto),
            ref_space_event_proto: Some(ref_space_event_proto),
        };
    }

    install_navigator_xr(vm, window, system_proto)?;
    Ok(())
}

fn install_navigator_xr(vm: &mut Vm, window: Handle, system_proto: Handle) -> EcmaResult<()> {
    let nav = match get_prop(vm, window, "navigator")
        .ok()
        .and_then(|v| v.as_handle())
    {
        Some(h) => h,
        None => {
            let h = alloc_object(vm)?;
            set_prop(vm, window, "navigator", JsValue::from_handle(h))?;
            vm.set_global("navigator", JsValue::from_handle(h));
            h
        }
    };
    let xr = install_host_data_object(vm, Some(system_proto), XrSystemTag)?;
    define_readonly_prop(vm, nav, "xr", JsValue::from_handle(xr))?;
    Ok(())
}

fn attach_system_proto(vm: &mut Vm, proto: Handle) -> EcmaResult<()> {
    define_method(
        vm,
        proto,
        "isSessionSupported",
        Box::new(system_is_session_supported),
    )?;
    define_method(
        vm,
        proto,
        "requestSession",
        Box::new(system_request_session),
    )?;
    define_method(
        vm,
        proto,
        "addEventListener",
        Box::new(system_add_event_listener),
    )?;
    define_method(
        vm,
        proto,
        "removeEventListener",
        Box::new(system_remove_event_listener),
    )?;
    define_method(vm, proto, "dispatchEvent", Box::new(system_dispatch_event))?;
    Ok(())
}

fn attach_session_proto(vm: &mut Vm, proto: Handle) -> EcmaResult<()> {
    define_accessor(
        vm,
        proto,
        "renderState",
        Some(Box::new(session_get_render_state)),
        None,
    )?;
    define_accessor(
        vm,
        proto,
        "visibilityState",
        Some(Box::new(|vm, _, _| js_str(vm, "visible"))),
        None,
    )?;
    define_accessor(
        vm,
        proto,
        "environmentBlendMode",
        Some(Box::new(|vm, _, _| js_str(vm, "opaque"))),
        None,
    )?;
    define_accessor(
        vm,
        proto,
        "interactionMode",
        Some(Box::new(|vm, _, _| js_str(vm, "screen-space"))),
        None,
    )?;
    define_method(
        vm,
        proto,
        "updateRenderState",
        Box::new(session_update_render_state),
    )?;
    define_method(
        vm,
        proto,
        "requestReferenceSpace",
        Box::new(session_request_ref_space),
    )?;
    define_method(
        vm,
        proto,
        "requestAnimationFrame",
        Box::new(session_request_raf),
    )?;
    define_method(
        vm,
        proto,
        "cancelAnimationFrame",
        Box::new(session_cancel_raf),
    )?;
    define_method(vm, proto, "end", Box::new(session_end))?;
    define_method(
        vm,
        proto,
        "addEventListener",
        Box::new(session_add_event_listener),
    )?;
    define_method(
        vm,
        proto,
        "removeEventListener",
        Box::new(session_remove_event_listener),
    )?;
    define_method(vm, proto, "dispatchEvent", Box::new(session_dispatch_event))?;
    Ok(())
}

fn system_is_session_supported(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let raw = vm.format_value(arg(args, 0));
    let Some(mode) = XrSessionMode::parse(&raw) else {
        let err = make_type_error_obj(vm, &format!("Unknown XRSessionMode: {raw}"))?;
        return make_rejected_promise(vm, err);
    };
    let supported = xr_runtime(vm).is_some_and(|s| s.backend.is_session_supported(mode));
    make_resolved_promise(vm, js_bool(supported))
}

fn system_request_session(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let raw = vm.format_value(arg(args, 0));
    let Some(mode) = XrSessionMode::parse(&raw) else {
        let err = make_type_error_obj(vm, &format!("Unknown XRSessionMode: {raw}"))?;
        return make_rejected_promise(vm, err);
    };
    let supported = xr_runtime(vm).is_some_and(|s| s.backend.is_session_supported(mode));
    if !supported {
        let err = make_dom_exception_obj(
            vm,
            "NotSupportedError",
            &format!("XRSessionMode '{raw}' is not supported"),
        )?;
        return make_rejected_promise(vm, err);
    }
    let doc_id = active_doc_id(vm);
    let proto = xr_runtime(vm)
        .and_then(|s| s.protos.session_proto)
        .or_else(|| vm.object_proto());
    let (id, session_count) = xr_runtime(vm)
        .map(|s| (s.next_session_id.saturating_add(1), s.sessions.len()))
        .ok_or_else(|| type_error("XR runtime not initialized"))?;
    if session_count >= MAX_XR_SESSIONS {
        let err = make_dom_exception_obj(
            vm,
            "NotSupportedError",
            "Maximum active XRSession count reached",
        )?;
        return make_rejected_promise(vm, err);
    }
    let session_obj = install_host_data_object(vm, proto, XrSessionHandle { id })?;
    let input_sources = make_input_source_array(vm)?;
    define_readonly_prop(vm, session_obj, "inputSources", input_sources)?;
    let session_val = JsValue::from_handle(session_obj);
    if let Some(state) = xr_runtime_mut(vm) {
        state.next_session_id = id;
        state.sessions.push(XrSessionState {
            id,
            doc_id,
            mode,
            ended: false,
            js_object: session_val,
            render_state: XrRenderStateSnapshot::default(),
            pending_render_state: None,
            listeners: Vec::new(),
        });
    }
    make_resolved_promise(vm, session_val)
}

fn push_listener(
    vm: &mut Vm,
    target_list: &mut Vec<XrListenerEntry>,
    event_type: String,
    capture: bool,
    once: bool,
    callback: JsValue,
) -> EcmaResult<()> {
    if target_list.len() >= MAX_XR_LISTENERS {
        return Err(range_error("maximum XR event listeners exceeded"));
    }
    let _ = vm;
    target_list.push(XrListenerEntry {
        event_type,
        capture,
        once,
        callback,
    });
    Ok(())
}

fn dispatch_listeners(
    vm: &mut Vm,
    doc_id: Option<u32>,
    target: JsValue,
    event_obj: JsValue,
    listeners: Vec<XrListenerEntry>,
) -> EcmaResult<()> {
    let mark = save_gc_roots(vm);
    push_gc_root(vm, target);
    push_gc_root(vm, event_obj);
    for l in &listeners {
        push_gc_root(vm, l.callback);
    }
    let res = (|| -> EcmaResult<()> {
        for l in listeners {
            if is_callable(vm, l.callback) {
                let _ = call_in_doc(vm, doc_id, l.callback, target, &[event_obj])?;
            }
        }
        Ok(())
    })();
    restore_gc_roots(vm, mark);
    res
}

fn system_add_event_listener(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let event_type = vm.format_value(arg(args, 0));
    let cb = arg(args, 1);
    if cb.is_nullish() {
        return Ok(js_undef());
    }
    if !is_valid_listener(cb) {
        return Err(type_error("addEventListener requires a callable listener"));
    }
    let (capture, once) = parse_listener_options(vm, arg(args, 2));
    let mut list = xr_runtime_mut(vm)
        .map(|s| std::mem::take(&mut s.system_listeners))
        .unwrap_or_default();
    let res = push_listener(vm, &mut list, event_type, capture, once, cb);
    if let Some(s) = xr_runtime_mut(vm) {
        s.system_listeners = list;
    }
    res?;
    Ok(js_undef())
}

fn system_remove_event_listener(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let event_type = vm.format_value(arg(args, 0));
    let cb = arg(args, 1);
    let (capture, _) = parse_listener_options(vm, arg(args, 2));
    if let Some(s) = xr_runtime_mut(vm) {
        s.system_listeners
            .retain(|l| !(l.event_type == event_type && l.capture == capture && l.callback == cb));
    }
    Ok(js_undef())
}

fn system_dispatch_event(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let ev = arg(args, 0);
    let event_type = ev
        .as_handle()
        .and_then(|h| get_prop(vm, h, "type").ok())
        .map(|v| vm.format_value(v))
        .unwrap_or_default();
    let fired: Vec<XrListenerEntry> = xr_runtime_mut(vm)
        .map(|s| {
            let mut out = Vec::new();
            s.system_listeners.retain(|l| {
                if l.event_type == event_type {
                    out.push(l.clone());
                    !l.once
                } else {
                    true
                }
            });
            out
        })
        .unwrap_or_default();
    dispatch_listeners(vm, None, this, ev, fired)?;
    Ok(js_bool(true))
}

fn read_session_id(vm: &Vm, this: JsValue) -> EcmaResult<u64> {
    get_this_data::<XrSessionHandle>(vm, this)
        .map(|h| h.id)
        .ok_or_else(|| type_error("invalid XRSession"))
}

fn session_get_render_state(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let id = read_session_id(vm, this)?;
    let snap = xr_runtime(vm)
        .and_then(|s| s.sessions.iter().find(|sess| sess.id == id))
        .map(|sess| sess.render_state.clone())
        .ok_or_else(|| type_error("XRSession not found"))?;
    make_render_state(vm, &snap)
}

fn session_update_render_state(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let id = read_session_id(vm, this)?;
    let init = arg(args, 0).as_handle();
    let base_snap = xr_runtime(vm)
        .and_then(|s| s.sessions.iter().find(|sess| sess.id == id))
        .map(|sess| {
            sess.pending_render_state
                .clone()
                .unwrap_or_else(|| sess.render_state.clone())
        })
        .ok_or_else(|| type_error("XRSession not found"))?;
    let mut next = base_snap;
    if let Some(h) = init {
        if let Ok(v) = get_prop(vm, h, "baseLayer")
            && !v.is_undefined()
        {
            next.base_layer = if v.is_null() { None } else { Some(v) };
        }
        if let Ok(v) = get_prop(vm, h, "depthNear")
            && !v.is_undefined()
        {
            next.depth_near = vm.to_number(v);
        }
        if let Ok(v) = get_prop(vm, h, "depthFar")
            && !v.is_undefined()
        {
            next.depth_far = vm.to_number(v);
        }
        if let Ok(v) = get_prop(vm, h, "inlineVerticalFieldOfView")
            && !v.is_undefined()
        {
            next.inline_vfov = if v.is_null() {
                None
            } else {
                Some(vm.to_number(v))
            };
        }
    }
    if let Some(state) = xr_runtime_mut(vm)
        && let Some(sess) = state.sessions.iter_mut().find(|s| s.id == id)
    {
        sess.pending_render_state = Some(next);
    }
    Ok(js_undef())
}

fn session_request_ref_space(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let id = read_session_id(vm, this)?;
    let space_type = vm.format_value(arg(args, 0));
    match space_type.as_str() {
        "viewer" | "local" | "local-floor" => {
            let space = make_reference_space(vm, id, RigidTransform::identity())?;
            make_resolved_promise(vm, space)
        }
        _ => {
            let err = make_dom_exception_obj(
                vm,
                "NotSupportedError",
                &format!("Reference space '{space_type}' is not supported"),
            )?;
            make_rejected_promise(vm, err)
        }
    }
}

fn session_request_raf(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let id = read_session_id(vm, this)?;
    let cb = arg(args, 0);
    if !is_callable(vm, cb) {
        return Err(type_error(
            "XRSession.requestAnimationFrame requires a callable",
        ));
    }
    let doc_id = active_doc_id(vm);
    let state = xr_runtime_mut(vm).ok_or_else(|| type_error("XR runtime not initialized"))?;
    let ended = state
        .sessions
        .iter()
        .find(|s| s.id == id)
        .is_none_or(|s| s.ended);
    if ended {
        return Ok(js_num(0.0));
    }
    if state.raf_queue.len() >= MAX_XR_RAF_CALLBACKS {
        return Err(range_error("maximum XR rAF callbacks exceeded"));
    }
    state.next_raf_handle = state.next_raf_handle.saturating_add(1);
    let handle = state.next_raf_handle;
    state.raf_queue.push(XrRafEntry {
        handle,
        session_id: id,
        doc_id,
        callback: cb,
    });
    Ok(js_num(handle as f64))
}

fn session_cancel_raf(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let id = read_session_id(vm, this)?;
    let raw = arg_f64(vm, args, 0).unwrap_or(0.0);
    if !raw.is_finite() || raw <= 0.0 {
        return Ok(js_undef());
    }
    let handle = raw as u64;
    if let Some(state) = xr_runtime_mut(vm) {
        state
            .raf_queue
            .retain(|e| !(e.session_id == id && e.handle == handle));
    }
    Ok(js_undef())
}

fn session_end(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let id = read_session_id(vm, this)?;
    let (already_ended, doc_id, session_obj, end_listeners) = {
        let Some(state) = xr_runtime_mut(vm) else {
            return make_resolved_promise(vm, js_undef());
        };
        state.raf_queue.retain(|e| e.session_id != id);
        let Some(sess) = state.sessions.iter_mut().find(|s| s.id == id) else {
            return make_resolved_promise(vm, js_undef());
        };
        if sess.ended {
            (true, sess.doc_id, sess.js_object, Vec::new())
        } else {
            sess.ended = true;
            let mut fired = Vec::new();
            sess.listeners.retain(|l| {
                if l.event_type == "end" {
                    fired.push(l.clone());
                    !l.once
                } else {
                    true
                }
            });
            (false, sess.doc_id, sess.js_object, fired)
        }
    };
    if !already_ended && !end_listeners.is_empty() {
        let ev = make_session_event(vm, "end", session_obj)?;
        dispatch_listeners(vm, doc_id, session_obj, ev, end_listeners)?;
    }
    make_resolved_promise(vm, js_undef())
}

fn session_add_event_listener(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let id = read_session_id(vm, this)?;
    let event_type = vm.format_value(arg(args, 0));
    let cb = arg(args, 1);
    if cb.is_nullish() {
        return Ok(js_undef());
    }
    if !is_valid_listener(cb) {
        return Err(type_error("addEventListener requires a callable listener"));
    }
    let (capture, once) = parse_listener_options(vm, arg(args, 2));
    let Some(state) = xr_runtime_mut(vm) else {
        return Ok(js_undef());
    };
    if let Some(sess) = state.sessions.iter_mut().find(|s| s.id == id) {
        if sess.listeners.len() >= MAX_XR_LISTENERS {
            return Err(range_error("maximum XRSession listeners exceeded"));
        }
        sess.listeners.push(XrListenerEntry {
            event_type,
            capture,
            once,
            callback: cb,
        });
    }
    Ok(js_undef())
}

fn session_remove_event_listener(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let id = read_session_id(vm, this)?;
    let event_type = vm.format_value(arg(args, 0));
    let cb = arg(args, 1);
    let (capture, _) = parse_listener_options(vm, arg(args, 2));
    if let Some(state) = xr_runtime_mut(vm)
        && let Some(sess) = state.sessions.iter_mut().find(|s| s.id == id)
    {
        sess.listeners
            .retain(|l| !(l.event_type == event_type && l.capture == capture && l.callback == cb));
    }
    Ok(js_undef())
}

fn session_dispatch_event(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let id = read_session_id(vm, this)?;
    let ev = arg(args, 0);
    let event_type = ev
        .as_handle()
        .and_then(|h| get_prop(vm, h, "type").ok())
        .map(|v| vm.format_value(v))
        .unwrap_or_default();
    let (doc_id, fired) = xr_runtime_mut(vm)
        .and_then(|s| s.sessions.iter_mut().find(|sess| sess.id == id))
        .map(|sess| {
            let mut out = Vec::new();
            sess.listeners.retain(|l| {
                if l.event_type == event_type {
                    out.push(l.clone());
                    !l.once
                } else {
                    true
                }
            });
            (sess.doc_id, out)
        })
        .unwrap_or_default();
    dispatch_listeners(vm, doc_id, this, ev, fired)?;
    Ok(js_bool(true))
}
