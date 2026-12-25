//! Same-origin `<iframe>` navigation, frame `window` proxy wrapping, and
//! `location` / top-level declaration re-exports.

use std::any::Any;

use ecmar::heap::{HeapObject, JsProxy};
use ecmar::value::HeapKind;
use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::js::dom_bridge::with_bridge;
use crate::js::ecmar_rt::{
    arg, arg_str, define_stateless_method, get_prop, get_this_data, get_vm_data,
    install_host_data_object, js_bool, js_str, js_undef, pin_internal_gc_root, set_prop,
    set_vm_data, type_error,
};
use crate::js::iframe::{ChildWindowHandle, child_window_store, child_window_store_mut};
use crate::js::iframe_lifecycle::{is_callable, restore_window_globals, swap_window_globals};
pub(crate) use crate::js::iframe_src::{
    build_child_location, child_loc_set_href, extract_top_level_decls, reset_iframe_for_src,
};

#[derive(Clone, Copy)]
struct FrameProxyFnCacheRoot(Handle);

#[derive(Clone, Copy)]
struct FrameProxyFnCache {
    win_get: JsValue,
    win_set: JsValue,
    fn_apply: JsValue,
    timer_apply: JsValue,
    fn_construct: JsValue,
    inst_get: JsValue,
    inst_set: JsValue,
    inst_apply: JsValue,
}

impl HostData for FrameProxyFnCache {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        visitor(self.win_get);
        visitor(self.win_set);
        visitor(self.fn_apply);
        visitor(self.timer_apply);
        visitor(self.fn_construct);
        visitor(self.inst_get);
        visitor(self.inst_set);
        visitor(self.inst_apply);
    }
}

fn ensure_frame_proxy_fns(vm: &mut Vm) -> EcmaResult<FrameProxyFnCache> {
    if let Some(root) = get_vm_data::<FrameProxyFnCacheRoot>(vm)
        && let Some(cache) = vm.host_data::<FrameProxyFnCache>(root.0)
    {
        return Ok(*cache);
    }
    let holder = vm.heap.alloc_object(None)?;
    pin_internal_gc_root(vm, holder);
    let cache = FrameProxyFnCache {
        win_get: vm.alloc_stateless_method(frame_proxy_get)?,
        win_set: vm.alloc_stateless_method(frame_proxy_set)?,
        fn_apply: vm.alloc_stateless_method(frame_proxy_fn_apply)?,
        timer_apply: vm.alloc_stateless_method(frame_proxy_timer_apply)?,
        fn_construct: vm.alloc_stateless_method(frame_proxy_fn_construct)?,
        inst_get: vm.alloc_stateless_method(frame_instance_proxy_get)?,
        inst_set: vm.alloc_stateless_method(frame_instance_proxy_set)?,
        inst_apply: vm.alloc_stateless_method(frame_instance_fn_apply)?,
    };
    vm.set_host_data(holder, Box::new(cache))?;
    set_vm_data(vm, FrameProxyFnCacheRoot(holder));
    Ok(cache)
}

#[derive(Clone, Copy)]
struct FrameProxyTarget {
    target_doc_id: Option<u32>,
    target_win: Handle,
}

impl HostData for FrameProxyTarget {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        visitor(JsValue::from_handle(self.target_win));
    }
}

/// Return `Some(target_doc_id)` when `val` is a `WindowProxy` for a cross-origin frame.
pub(crate) fn is_cross_origin_frame_proxy(vm: &Vm, val: JsValue) -> Option<Option<u32>> {
    let h = val.as_handle()?;
    let handler_h = vm.heap.proxy(h)?.handler.as_handle()?;
    let data = vm.host_data::<FrameProxyTarget>(handler_h)?;
    crate::js::cross_origin::is_cross_origin_target(vm, data.target_doc_id)
        .then_some(data.target_doc_id)
}

fn resolve_live_target_win(vm: &Vm, data: FrameProxyTarget, fallback: JsValue) -> JsValue {
    if let Some(doc_id) = data.target_doc_id
        && let Some(store) = child_window_store(vm)
        && let Some(&(_, win_h)) = store.windows.get(&doc_id)
    {
        return JsValue::from_handle(win_h);
    }
    if data.target_doc_id.is_some() {
        return JsValue::from_handle(data.target_win);
    }
    fallback
}

fn call_reflect_method(vm: &mut Vm, name: &str, args: &[JsValue]) -> EcmaResult<JsValue> {
    let reflect = vm
        .get_global("Reflect")
        .ok_or_else(|| type_error("Reflect global missing"))?;
    let f = vm.get_property(reflect, name)?;
    vm.call_value(f, reflect, args)
}

/// Wrap a parent/top `window` in a `Proxy` that switches frame context during method calls.
pub(crate) fn wrap_frame_window_proxy(
    vm: &mut Vm,
    target_win: Handle,
    target_doc_id: Option<u32>,
) -> EcmaResult<JsValue> {
    let generation = target_doc_id.and_then(|_| {
        vm.host_data::<ChildWindowHandle>(target_win)
            .map(|h| h.generation)
    });
    if let (Some(doc_id), Some(g)) = (target_doc_id, generation)
        && let Some(store) = child_window_store(vm)
        && let Some(&(cached_gen, proxy_h)) = store.window_proxies.get(&doc_id)
        && cached_gen == g
    {
        let handler_h = vm.heap.proxy(proxy_h).and_then(|p| p.handler.as_handle());
        if let Some(px) = vm.heap.proxy_mut(proxy_h) {
            px.target = JsValue::from_handle(target_win);
        }
        if let Some(hh) = handler_h
            && let Some(data) = vm.host_data_mut::<FrameProxyTarget>(hh)
        {
            data.target_win = target_win;
        }
        return Ok(JsValue::from_handle(proxy_h));
    }
    let fns = ensure_frame_proxy_fns(vm)?;
    let data = FrameProxyTarget {
        target_doc_id,
        target_win,
    };
    let handler = install_host_data_object(vm, vm.object_proto(), data)?;
    set_prop(vm, handler, "get", fns.win_get)?;
    set_prop(vm, handler, "set", fns.win_set)?;
    define_stateless_method(vm, handler, "has", frame_proxy_has)?;
    define_stateless_method(
        vm,
        handler,
        "getOwnPropertyDescriptor",
        frame_proxy_get_own_desc,
    )?;
    define_stateless_method(vm, handler, "defineProperty", frame_proxy_define_prop)?;
    define_stateless_method(vm, handler, "deleteProperty", frame_proxy_delete)?;
    define_stateless_method(vm, handler, "getPrototypeOf", frame_proxy_get_proto)?;
    define_stateless_method(vm, handler, "setPrototypeOf", frame_proxy_set_proto)?;
    define_stateless_method(vm, handler, "isExtensible", frame_proxy_is_extensible)?;
    define_stateless_method(
        vm,
        handler,
        "preventExtensions",
        frame_proxy_prevent_extensions,
    )?;
    define_stateless_method(vm, handler, "ownKeys", frame_proxy_own_keys)?;
    let proxy = vm.heap.alloc(HeapObject::Proxy(JsProxy {
        target: JsValue::from_handle(target_win),
        handler: JsValue::from_handle(handler),
        revoked: false,
        callable: false,
        private_bag: None,
    }))?;
    if let (Some(doc_id), Some(g)) = (target_doc_id, generation)
        && let Some(store) = child_window_store_mut(vm)
    {
        store.window_proxies.insert(doc_id, (g, proxy));
    }
    Ok(JsValue::from_handle(proxy))
}

fn frame_proxy_set(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let data = get_this_data::<FrameProxyTarget>(vm, this).copied();
    let fallback = arg(args, 0);
    let key = arg_str(vm, args, 1);
    let val = arg(args, 2);
    if let Some(data) = data
        && crate::js::cross_origin::is_cross_origin_target(vm, data.target_doc_id)
    {
        if key == "location" {
            let raw = vm.format_value(val);
            let live_h = resolve_live_target_win(vm, data, fallback)
                .as_handle()
                .unwrap_or(data.target_win);
            crate::js::cross_origin::navigate_target_window_location(
                vm,
                data.target_doc_id,
                live_h,
                raw,
                false,
            )?;
            return Ok(js_bool(true));
        }
        return Err(crate::js::cross_origin::throw_cross_origin_security_error(
            vm,
            data.target_doc_id,
            &key,
        ));
    }
    let target = data.map_or(fallback, |d| resolve_live_target_win(vm, d, fallback));
    vm.set_property(target, &key, val)?;
    if let Some(data) = data
        && with_bridge(vm, |s| s.active_doc).ok() == Some(data.target_doc_id)
    {
        crate::js::iframe_globals::mirror_child_global_set(vm, data.target_doc_id, key, val);
    }
    Ok(js_bool(true))
}

fn frame_proxy_has(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(data) = get_this_data::<FrameProxyTarget>(vm, this).copied() else {
        return Ok(js_bool(false));
    };
    let key_val = arg(args, 1);
    let key = arg_str(vm, args, 1);
    if crate::js::cross_origin::is_cross_origin_target(vm, data.target_doc_id) {
        if crate::js::cross_origin::is_cross_origin_silent_key(vm, key_val, &key) {
            return Ok(js_bool(false));
        }
        if crate::js::cross_origin::is_allowed_cross_origin_window_key(vm, data.target_doc_id, &key)
        {
            return Ok(js_bool(true));
        }
        return Err(crate::js::cross_origin::throw_cross_origin_security_error(
            vm,
            data.target_doc_id,
            &key,
        ));
    }
    let target = resolve_live_target_win(vm, data, arg(args, 0));
    let val = vm.get_property(target, &key)?;
    Ok(js_bool(!val.is_undefined()))
}

fn frame_proxy_get_own_desc(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(data) = get_this_data::<FrameProxyTarget>(vm, this).copied() else {
        return Ok(js_undef());
    };
    let key_val = arg(args, 1);
    let key = arg_str(vm, args, 1);
    let target = resolve_live_target_win(vm, data, arg(args, 0));
    if crate::js::cross_origin::is_cross_origin_target(vm, data.target_doc_id) {
        if crate::js::cross_origin::is_cross_origin_silent_key(vm, key_val, &key) {
            return Ok(js_undef());
        }
        if !crate::js::cross_origin::is_allowed_cross_origin_window_key(
            vm,
            data.target_doc_id,
            &key,
        ) {
            return Err(crate::js::cross_origin::throw_cross_origin_security_error(
                vm,
                data.target_doc_id,
                &key,
            ));
        }
        let target_h = target.as_handle().unwrap_or(data.target_win);
        if key == "location" {
            return crate::js::cross_origin::make_cross_origin_window_location_desc(
                vm,
                data.target_doc_id,
                target_h,
            );
        }
        let val = crate::js::cross_origin::cross_origin_window_get_value(
            vm,
            data.target_doc_id,
            target_h,
            JsValue::undefined(),
            &key,
        )?;
        return crate::js::cross_origin::make_data_desc(vm, val, false, false, true);
    }
    call_reflect_method(vm, "getOwnPropertyDescriptor", &[target, key_val])
}

fn frame_proxy_define_prop(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(data) = get_this_data::<FrameProxyTarget>(vm, this).copied() else {
        return Ok(js_bool(false));
    };
    let key_val = arg(args, 1);
    let desc = arg(args, 2);
    if crate::js::cross_origin::is_cross_origin_target(vm, data.target_doc_id) {
        let key = arg_str(vm, args, 1);
        return Err(crate::js::cross_origin::throw_cross_origin_security_error(
            vm,
            data.target_doc_id,
            &key,
        ));
    }
    let target = resolve_live_target_win(vm, data, arg(args, 0));
    call_reflect_method(vm, "defineProperty", &[target, key_val, desc])
}

fn frame_proxy_delete(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(data) = get_this_data::<FrameProxyTarget>(vm, this).copied() else {
        return Ok(js_bool(false));
    };
    let key_val = arg(args, 1);
    if crate::js::cross_origin::is_cross_origin_target(vm, data.target_doc_id) {
        let key = arg_str(vm, args, 1);
        return Err(crate::js::cross_origin::throw_cross_origin_security_error(
            vm,
            data.target_doc_id,
            &key,
        ));
    }
    let target = resolve_live_target_win(vm, data, arg(args, 0));
    call_reflect_method(vm, "deleteProperty", &[target, key_val])
}

fn frame_proxy_get_proto(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(data) = get_this_data::<FrameProxyTarget>(vm, this).copied() else {
        return Ok(JsValue::null());
    };
    if crate::js::cross_origin::is_cross_origin_target(vm, data.target_doc_id) {
        return Ok(JsValue::null());
    }
    let target = resolve_live_target_win(vm, data, arg(args, 0));
    call_reflect_method(vm, "getPrototypeOf", &[target])
}

fn frame_proxy_set_proto(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(data) = get_this_data::<FrameProxyTarget>(vm, this).copied() else {
        return Ok(js_bool(false));
    };
    let proto = arg(args, 1);
    if crate::js::cross_origin::is_cross_origin_target(vm, data.target_doc_id) {
        return Ok(js_bool(proto.is_null()));
    }
    let target = resolve_live_target_win(vm, data, arg(args, 0));
    call_reflect_method(vm, "setPrototypeOf", &[target, proto])
}

fn frame_proxy_is_extensible(
    _vm: &mut Vm,
    _this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    Ok(js_bool(true))
}

fn frame_proxy_prevent_extensions(
    _vm: &mut Vm,
    _this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    Ok(js_bool(false))
}

fn frame_proxy_own_keys(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(data) = get_this_data::<FrameProxyTarget>(vm, this).copied() else {
        return crate::js::cross_origin::cross_origin_window_own_keys(vm, None);
    };
    if crate::js::cross_origin::is_cross_origin_target(vm, data.target_doc_id) {
        return crate::js::cross_origin::cross_origin_window_own_keys(vm, data.target_doc_id);
    }
    let target = resolve_live_target_win(vm, data, arg(args, 0));
    let keys: Vec<String> = target
        .as_handle()
        .and_then(|h| vm.heap.obj(h))
        .map(|o| {
            if let Some(dict) = o.dict() {
                dict.entries
                    .iter()
                    .filter(|(k, _, _)| !k.is_private())
                    .map(|(k, _, _)| vm.shapes.key_name(*k).to_string())
                    .collect()
            } else {
                vm.shapes
                    .keys(o.shape())
                    .iter()
                    .filter(|k| !k.is_private())
                    .map(|k| vm.shapes.key_name(*k).to_string())
                    .collect()
            }
        })
        .unwrap_or_default();
    let mut vals = Vec::with_capacity(keys.len());
    for k in keys {
        vals.push(js_str(vm, &k)?);
    }
    Ok(JsValue::from_handle(crate::js::ecmar_rt::alloc_array(
        vm, vals,
    )?))
}

fn wrap_frame_fn_proxy(
    vm: &mut Vm,
    target_fn: JsValue,
    data: FrameProxyTarget,
    is_timer: bool,
) -> EcmaResult<JsValue> {
    let fns = ensure_frame_proxy_fns(vm)?;
    let fn_handler = install_host_data_object(vm, vm.object_proto(), data)?;
    let apply_fn = if is_timer {
        fns.timer_apply
    } else {
        fns.fn_apply
    };
    set_prop(vm, fn_handler, "apply", apply_fn)?;
    set_prop(vm, fn_handler, "construct", fns.fn_construct)?;
    Ok(JsValue::from_handle(vm.heap.alloc(HeapObject::Proxy(
        JsProxy {
            target: target_fn,
            handler: JsValue::from_handle(fn_handler),
            revoked: false,
            callable: true,
            private_bag: None,
        },
    ))?))
}

fn frame_proxy_cross_origin_get(
    vm: &mut Vm,
    data: FrameProxyTarget,
    target: JsValue,
    key_val: JsValue,
    key: &str,
    receiver: JsValue,
) -> EcmaResult<JsValue> {
    if crate::js::cross_origin::is_cross_origin_silent_key(vm, key_val, key) {
        return Ok(js_undef());
    }
    if !crate::js::cross_origin::is_allowed_cross_origin_window_key(vm, data.target_doc_id, key) {
        return Err(crate::js::cross_origin::throw_cross_origin_security_error(
            vm,
            data.target_doc_id,
            key,
        ));
    }
    let target_h = target.as_handle().unwrap_or(data.target_win);
    crate::js::cross_origin::cross_origin_window_get_value(
        vm,
        data.target_doc_id,
        target_h,
        receiver,
        key,
    )
}

fn frame_proxy_get(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(data) = get_this_data::<FrameProxyTarget>(vm, this).copied() else {
        return Ok(js_undef());
    };
    let key_val = arg(args, 1);
    let key = arg_str(vm, args, 1);
    let target = resolve_live_target_win(vm, data, arg(args, 0));
    if crate::js::cross_origin::is_cross_origin_target(vm, data.target_doc_id) {
        return frame_proxy_cross_origin_get(vm, data, target, key_val, &key, arg(args, 2));
    }
    if matches!(key.as_str(), "window" | "self" | "globalThis" | "frames") {
        let receiver = arg(args, 2);
        return Ok(if receiver.is_undefined() {
            target
        } else {
            receiver
        });
    }
    if data.target_doc_id.is_none() && matches!(key.as_str(), "parent" | "top") {
        let is_actual_top = with_bridge(vm, |st| {
            let root = st.frame_tree.root_frame_id();
            let self_fid = st.frame_tree.frame_id_for_doc(None).unwrap_or(root);
            self_fid == root
        })
        .unwrap_or(true);
        if is_actual_top {
            let receiver = arg(args, 2);
            return Ok(if receiver.is_undefined() {
                target
            } else {
                receiver
            });
        }
    }
    if key == "length" {
        let count = crate::js::cross_origin::connected_iframe_count(vm, data.target_doc_id)?;
        return Ok(crate::js::ecmar_rt::js_num(count as f64));
    }
    if let Some(idx) = crate::js::cross_origin::parse_frame_index(&key) {
        return crate::js::cross_origin::connected_iframe_window_at(vm, data.target_doc_id, idx);
    }
    if key == "opener" {
        let val = vm.get_property(target, "opener")?;
        return Ok(if val.is_undefined() {
            JsValue::null()
        } else {
            val
        });
    }
    let same_frame = with_bridge(vm, |s| s.active_doc).ok() == Some(data.target_doc_id);
    let mut val = vm.get_property(target, &key)?;
    if same_frame
        && val.is_undefined()
        && let Some(g) = vm.get_global(&key)
        && !g.is_undefined()
    {
        val = g;
    }
    if !is_callable(val) || key == "postMessage" || is_builtin_ctor_key(&key) {
        return Ok(val);
    }
    let is_timer = matches!(
        key.as_str(),
        "requestAnimationFrame" | "setTimeout" | "setInterval"
    );
    let is_frame_method = is_timer
        || matches!(
            key.as_str(),
            "queueMicrotask"
                | "fetch"
                | "getComputedStyle"
                | "getSelection"
                | "addEventListener"
                | "removeEventListener"
                | "dispatchEvent"
                | "matchMedia"
        );
    if same_frame && !is_frame_method {
        return Ok(val);
    }
    wrap_frame_fn_proxy(vm, val, data, is_timer)
}

const BUILTIN_CTOR_KEYS: &[&str] = &[
    "Object",
    "Array",
    "Function",
    "String",
    "Number",
    "Boolean",
    "Symbol",
    "BigInt",
    "Date",
    "RegExp",
    "Error",
    "TypeError",
    "RangeError",
    "SyntaxError",
    "ReferenceError",
    "URIError",
    "EvalError",
    "Map",
    "Set",
    "WeakMap",
    "WeakSet",
    "Promise",
    "Proxy",
    "ArrayBuffer",
    "SharedArrayBuffer",
    "DataView",
    "Int8Array",
    "Uint8Array",
    "Uint8ClampedArray",
    "Int16Array",
    "Uint16Array",
    "Int32Array",
    "Uint32Array",
    "Float32Array",
    "Float64Array",
    "BigInt64Array",
    "BigUint64Array",
    "URL",
    "URLSearchParams",
    "Headers",
    "Request",
    "Response",
    "Event",
    "CustomEvent",
    "MouseEvent",
    "KeyboardEvent",
    "MutationObserver",
    "ResizeObserver",
    "DOMException",
    "EventTarget",
    "Window",
    "Node",
    "CharacterData",
    "Document",
    "DocumentFragment",
    "ShadowRoot",
    "Text",
    "Comment",
    "CDATASection",
    "ProcessingInstruction",
    "DocumentType",
    "Element",
    "HTMLElement",
    "HTMLDialogElement",
    "SVGElement",
    "XMLHttpRequest",
    "Range",
    "StaticRange",
    "AbstractRange",
    "Selection",
    "NodeIterator",
    "TreeWalker",
    "NodeFilter",
    "XMLSerializer",
];

fn is_builtin_ctor_key(key: &str) -> bool {
    BUILTIN_CTOR_KEYS.contains(&key)
}

fn read_frame_data(vm: &Vm, this: JsValue) -> EcmaResult<FrameProxyTarget> {
    get_this_data::<FrameProxyTarget>(vm, this)
        .copied()
        .ok_or_else(|| type_error("invalid frame proxy target"))
}

fn call_in_frame_context(
    vm: &mut Vm,
    data: FrameProxyTarget,
    args: &[JsValue],
    wrap_first_cb: bool,
    keep_raw_this: bool,
) -> EcmaResult<JsValue> {
    let raw_this = arg(args, 1);
    let effective_this = if !keep_raw_this
        && raw_this
            .as_handle()
            .is_some_and(|h| h.kind() == HeapKind::Proxy)
    {
        JsValue::from_handle(data.target_win)
    } else {
        raw_this
    };
    let mut call_args: Vec<JsValue> = arg(args, 2)
        .as_handle()
        .and_then(|h| vm.heap.array(h).map(|items| items.to_vec()))
        .unwrap_or_default();
    if wrap_first_cb
        && data.target_doc_id.is_some()
        && let Some(first) = call_args.first_mut()
        && is_callable(*first)
    {
        *first = wrap_frame_fn_proxy(vm, *first, data, false)?;
    }
    let target_doc = get_prop(vm, data.target_win, "document")?;
    let target_loc = if let Some(loc) = vm
        .host_data::<ChildWindowHandle>(data.target_win)
        .and_then(|h| h.location)
    {
        JsValue::from_handle(loc)
    } else {
        get_prop(vm, data.target_win, "location")?
    };
    let target_win_val = wrap_frame_window_proxy(vm, data.target_win, data.target_doc_id)?;
    let saved = swap_window_globals(
        vm,
        data.target_doc_id,
        target_win_val,
        target_doc,
        target_loc,
    )?;
    let res = vm.call_value(arg(args, 0), effective_this, &call_args);
    if data.target_doc_id.is_some() {
        crate::js::iframe_globals::sync_window_globals_to_child(vm, &saved);
        let _ = vm.drain_microtasks();
    }
    restore_window_globals(vm, saved);
    res
}

fn frame_proxy_fn_apply(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let data = read_frame_data(vm, this)?;
    call_in_frame_context(vm, data, args, false, false)
}

fn frame_proxy_timer_apply(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let data = read_frame_data(vm, this)?;
    call_in_frame_context(vm, data, args, true, false)
}

fn frame_instance_fn_apply(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let data = read_frame_data(vm, this)?;
    call_in_frame_context(vm, data, args, false, true)
}

fn frame_proxy_fn_construct(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let data = read_frame_data(vm, this)?;
    let target = arg(args, 0);
    let arg_array = arg(args, 1);
    let reflect = vm
        .get_global("Reflect")
        .ok_or_else(|| type_error("Reflect global missing"))?;
    let construct_fn = vm.get_property(reflect, "construct")?;
    let target_doc = get_prop(vm, data.target_win, "document")?;
    let target_loc = if let Some(loc) = vm
        .host_data::<ChildWindowHandle>(data.target_win)
        .and_then(|h| h.location)
    {
        JsValue::from_handle(loc)
    } else {
        get_prop(vm, data.target_win, "location")?
    };
    let target_win_val = wrap_frame_window_proxy(vm, data.target_win, data.target_doc_id)?;
    let saved = swap_window_globals(
        vm,
        data.target_doc_id,
        target_win_val,
        target_doc,
        target_loc,
    )?;
    let res = vm.call_value(construct_fn, reflect, &[target, arg_array]);
    restore_window_globals(vm, saved);
    wrap_instance_if_object(vm, res?, data)
}

fn frame_instance_proxy_set(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    vm.set_property(arg(args, 0), &arg_str(vm, args, 1), arg(args, 2))?;
    Ok(js_bool(true))
}

fn wrap_instance_if_object(
    vm: &mut Vm,
    val: JsValue,
    data: FrameProxyTarget,
) -> EcmaResult<JsValue> {
    let is_obj = val.as_handle().is_some_and(|h| vm.heap.obj(h).is_some());
    if !is_obj {
        return Ok(val);
    }
    let fns = ensure_frame_proxy_fns(vm)?;
    let handler = install_host_data_object(vm, vm.object_proto(), data)?;
    set_prop(vm, handler, "get", fns.inst_get)?;
    set_prop(vm, handler, "set", fns.inst_set)?;
    Ok(JsValue::from_handle(vm.heap.alloc(HeapObject::Proxy(
        JsProxy {
            target: val,
            handler: JsValue::from_handle(handler),
            revoked: false,
            callable: false,
            private_bag: None,
        },
    ))?))
}

fn frame_instance_proxy_get(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(data) = get_this_data::<FrameProxyTarget>(vm, this).copied() else {
        return Ok(js_undef());
    };
    let val = vm.get_property(arg(args, 0), &arg_str(vm, args, 1))?;
    if !is_callable(val) {
        return Ok(val);
    }
    let fns = ensure_frame_proxy_fns(vm)?;
    let fn_handler = install_host_data_object(vm, vm.object_proto(), data)?;
    set_prop(vm, fn_handler, "apply", fns.inst_apply)?;
    set_prop(vm, fn_handler, "construct", fns.fn_construct)?;
    Ok(JsValue::from_handle(vm.heap.alloc(HeapObject::Proxy(
        JsProxy {
            target: val,
            handler: JsValue::from_handle(fn_handler),
            revoked: false,
            callable: true,
            private_bag: None,
        },
    ))?))
}
