//! Same-origin `<iframe>` navigation, `location` object construction, frame
//! `window` proxy wrapping, and top-level declaration scanning.

use std::any::Any;

use ecmar::heap::{HeapObject, JsProxy};
use ecmar::value::HeapKind;
use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};
use url::Url;

use crate::js::dom_bridge::with_bridge;
use crate::js::ecmar_rt::{
    arg, arg_str, define_accessor, define_method, define_stateless_method, get_prop, get_this_data,
    get_vm_data, install_host_data_object, js_bool, js_str, js_undef, set_prop, set_vm_data,
    type_error,
};
use crate::js::gc_roots::{push_gc_root, restore_gc_roots, save_gc_roots};
use crate::js::iframe::{ChildWindowHandle, child_window_store, child_window_store_mut};
use crate::js::iframe_lifecycle::{is_callable, restore_window_globals, swap_window_globals};
pub(crate) use crate::js::iframe_src::{extract_top_level_decls, reset_iframe_for_src};
use crate::js::location::{
    compute_next_hash, compute_next_href, compute_next_search, is_hash_only_change,
    validate_script_navigation_url,
};

/// Build a child iframe's `location` JS object bound to `(doc_id, iframe_slot, generation)`.
pub(crate) fn build_child_location(
    vm: &mut Vm,
    doc_id: u32,
    iframe_slot: u32,
    generation: u32,
    parent_doc_id: Option<u32>,
) -> EcmaResult<Handle> {
    let loc = install_host_data_object(
        vm,
        vm.object_proto(),
        ChildWindowHandle {
            iframe_slot,
            generation,
            doc_id,
            parent_doc_id,
            location: None,
        },
    )?;
    let mark = save_gc_roots(vm);
    push_gc_root(vm, JsValue::from_handle(loc));
    let res = attach_child_location_accessors(vm, loc);
    restore_gc_roots(vm, mark);
    res.map(|()| loc)
}

fn attach_child_location_accessors(vm: &mut Vm, loc: Handle) -> EcmaResult<()> {
    type UrlPartFn = fn(Url) -> String;
    let ro: [(&str, UrlPartFn); 5] = [
        ("protocol", |p| format!("{}:", p.scheme())),
        ("host", |p| {
            p.host_str().map_or_else(String::new, |h| {
                p.port()
                    .map_or_else(|| h.to_owned(), |pt| format!("{h}:{pt}"))
            })
        }),
        ("hostname", |p| p.host_str().unwrap_or_default().to_owned()),
        ("port", |p| {
            p.port().map_or_else(String::new, |v| v.to_string())
        }),
        ("pathname", |p| p.path().to_owned()),
    ];
    for (name, extract) in ro {
        define_accessor(
            vm,
            loc,
            name,
            Some(Box::new(move |vm, t, _| child_loc_part(vm, t, extract))),
            None,
        )?;
    }
    define_accessor(
        vm,
        loc,
        "origin",
        Some(Box::new(|vm, t, _| {
            let doc_id = get_this_data::<ChildWindowHandle>(vm, t).map(|h| h.doc_id);
            let origin = with_bridge(vm, |st| st.document_origin_for(doc_id))?;
            js_str(vm, &origin)
        })),
        None,
    )?;
    define_accessor(
        vm,
        loc,
        "href",
        Some(Box::new(child_loc_href)),
        Some(Box::new(child_loc_set_href)),
    )?;
    define_accessor(
        vm,
        loc,
        "search",
        Some(Box::new(|vm, t, _| {
            child_loc_part(vm, t, |p| {
                p.query()
                    .filter(|q| !q.is_empty())
                    .map(|q| format!("?{q}"))
                    .unwrap_or_default()
            })
        })),
        Some(Box::new(|vm, t, a| {
            let cur = read_child_loc_url(vm, t);
            let next = compute_next_search(&cur, &arg_str(vm, a, 0));
            if let Some(valid) = validate_script_navigation_url(&cur, &next) {
                crate::js::iframe::navigate_child_iframe(vm, t, &valid)?;
            }
            Ok(JsValue::undefined())
        })),
    )?;
    define_accessor(
        vm,
        loc,
        "hash",
        Some(Box::new(|vm, t, _| {
            child_loc_part(vm, t, |p| {
                p.fragment()
                    .filter(|f| !f.is_empty())
                    .map(|f| format!("#{f}"))
                    .unwrap_or_default()
            })
        })),
        Some(Box::new(|vm, t, a| {
            write_child_loc_url(
                vm,
                t,
                compute_next_hash(&read_child_loc_url(vm, t), &arg_str(vm, a, 0)),
            );
            Ok(JsValue::undefined())
        })),
    )?;
    define_method(vm, loc, "toString", Box::new(child_loc_href))?;
    define_method(vm, loc, "assign", Box::new(child_loc_set_href))?;
    define_method(vm, loc, "replace", Box::new(child_loc_set_href))?;
    define_method(
        vm,
        loc,
        "reload",
        Box::new(|_, _, _| Ok(JsValue::undefined())),
    )?;
    Ok(())
}

fn read_child_loc_url(vm: &Vm, this: JsValue) -> String {
    get_this_data::<ChildWindowHandle>(vm, this)
        .and_then(|h| {
            with_bridge(vm, |st| {
                let cur = st.child_frames.get(&h.doc_id).map(|c| c.url.clone());
                match cur {
                    Some(u) if !u.is_empty() && u != "about:blank" => Some(u),
                    _ => st.base_url.clone(),
                }
            })
            .ok()
            .flatten()
        })
        .unwrap_or_else(|| "about:blank".to_owned())
}

fn write_child_loc_url(vm: &Vm, this: JsValue, next: String) {
    if let Some(id) = get_this_data::<ChildWindowHandle>(vm, this).map(|h| h.doc_id) {
        let _ = with_bridge(vm, |st| {
            if let Some(frame) = st.child_frames.get_mut(&id) {
                frame.url = next;
            }
        });
    }
}

fn child_loc_part(
    vm: &mut Vm,
    this: JsValue,
    f: impl FnOnce(Url) -> String,
) -> EcmaResult<JsValue> {
    let u = read_child_loc_url(vm, this);
    let part = Url::parse(&u).map_or_else(|_| String::new(), f);
    js_str(vm, &part)
}

fn child_loc_href(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let u = read_child_loc_url(vm, this);
    let s = Url::parse(&u).map_or(u, |p| p.to_string());
    js_str(vm, &s)
}

pub(crate) fn child_loc_set_href(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let raw = arg_str(vm, args, 0);
    let current = read_child_loc_url(vm, this);
    let next = compute_next_href(&current, raw.clone());
    if is_hash_only_change(&current, &next) {
        write_child_loc_url(vm, this, next);
    } else if let Some(valid) = validate_script_navigation_url(&current, &raw) {
        crate::js::iframe::navigate_child_iframe(vm, this, &valid)?;
    }
    Ok(JsValue::undefined())
}

const FRAME_PROXY_FNS_GLOBAL: &str = "__axp_frame_proxy_fns";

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
    vm.set_global(FRAME_PROXY_FNS_GLOBAL, JsValue::from_handle(holder));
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
    define_stateless_method(vm, handler, "deleteProperty", frame_proxy_delete)?;
    define_stateless_method(vm, handler, "ownKeys", frame_proxy_own_keys)?;
    let proxy = vm.heap.alloc(HeapObject::Proxy(JsProxy {
        target: JsValue::from_handle(target_win),
        handler: JsValue::from_handle(handler),
        revoked: false,
        callable: false,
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
    let target = arg(args, 0);
    let key = arg_str(vm, args, 1);
    let val = arg(args, 2);
    if let Some(data) = data
        && crate::js::cross_origin::is_cross_origin_target(vm, data.target_doc_id)
    {
        if key == "location" {
            let raw = vm.format_value(val);
            crate::js::cross_origin::navigate_target_window_location(
                vm,
                data.target_doc_id,
                data.target_win,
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
    let key = arg_str(vm, args, 1);
    if crate::js::cross_origin::is_cross_origin_target(vm, data.target_doc_id) {
        if crate::js::cross_origin::is_allowed_cross_origin_window_get(&key) {
            return Ok(js_bool(true));
        }
        return Err(crate::js::cross_origin::throw_cross_origin_security_error(
            vm,
            data.target_doc_id,
            &key,
        ));
    }
    let val = vm.get_property(arg(args, 0), &key)?;
    Ok(js_bool(!val.is_undefined()))
}

fn frame_proxy_delete(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(data) = get_this_data::<FrameProxyTarget>(vm, this).copied() else {
        return Ok(js_bool(false));
    };
    let key = arg_str(vm, args, 1);
    if crate::js::cross_origin::is_cross_origin_target(vm, data.target_doc_id) {
        return Err(crate::js::cross_origin::throw_cross_origin_security_error(
            vm,
            data.target_doc_id,
            &key,
        ));
    }
    Ok(js_bool(true))
}

fn frame_proxy_own_keys(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(data) = get_this_data::<FrameProxyTarget>(vm, this).copied() else {
        return crate::js::cross_origin::cross_origin_window_own_keys(vm);
    };
    if crate::js::cross_origin::is_cross_origin_target(vm, data.target_doc_id) {
        return crate::js::cross_origin::cross_origin_window_own_keys(vm);
    }
    let target = arg(args, 0);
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
        },
    ))?))
}

fn frame_proxy_get(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(data) = get_this_data::<FrameProxyTarget>(vm, this).copied() else {
        return Ok(js_undef());
    };
    let key = arg_str(vm, args, 1);
    let cross_origin = crate::js::cross_origin::is_cross_origin_target(vm, data.target_doc_id);
    if cross_origin {
        if !crate::js::cross_origin::is_allowed_cross_origin_window_get(&key) {
            return Err(crate::js::cross_origin::throw_cross_origin_security_error(
                vm,
                data.target_doc_id,
                &key,
            ));
        }
        if key == "then" {
            return Ok(js_undef());
        }
        if key == "location" {
            return crate::js::cross_origin::make_cross_origin_location_proxy(
                vm,
                data.target_doc_id,
                data.target_win,
            );
        }
        if key == "closed" {
            let is_closed = data.target_doc_id.is_some_and(|id| {
                with_bridge(vm, |st| !st.child_frames.contains_key(&id)).unwrap_or(true)
            });
            return Ok(js_bool(is_closed));
        }
        if matches!(key.as_str(), "close" | "focus" | "blur") {
            return vm.alloc_stateless_method(crate::js::cross_origin::cross_origin_noop_fn);
        }
    }
    if matches!(key.as_str(), "window" | "self" | "globalThis" | "frames")
        || (data.target_doc_id.is_none() && matches!(key.as_str(), "parent" | "top"))
    {
        let receiver = arg(args, 2);
        return Ok(if receiver.is_undefined() {
            arg(args, 0)
        } else {
            receiver
        });
    }
    if key == "length" {
        let count = crate::js::cross_origin::connected_iframe_count(vm, data.target_doc_id)?;
        return Ok(crate::js::ecmar_rt::js_num(count as f64));
    }
    if !key.is_empty()
        && key.bytes().all(|b| b.is_ascii_digit())
        && let Ok(idx) = key.parse::<usize>()
    {
        return crate::js::cross_origin::connected_iframe_window_at(vm, data.target_doc_id, idx);
    }
    if key == "opener" {
        let val = vm.get_property(arg(args, 0), "opener")?;
        return Ok(if val.is_undefined() {
            JsValue::null()
        } else {
            val
        });
    }
    let same_frame = with_bridge(vm, |s| s.active_doc).ok() == Some(data.target_doc_id);
    let mut val = vm.get_property(arg(args, 0), &key)?;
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
    "Document",
    "DocumentFragment",
    "ShadowRoot",
    "Text",
    "Element",
    "HTMLElement",
    "SVGElement",
    "XMLHttpRequest",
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
    let target_loc = get_prop(vm, data.target_win, "location")?;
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
    let target_loc = get_prop(vm, data.target_win, "location")?;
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
        },
    ))?))
}
