//! Install working core Web IDL constructors using metadata generated from WPT `.idl` files.
//!
//! Only interfaces backed by working engine features (or standard constructable Event/Geometry
//! types) are installed. Non-working features stay undefined so feature detection stays accurate.

use ecmar::{EcmaResult, Handle, HeapKind, JsValue, Vm};

use crate::js::ecmar_rt::{
    alloc_object, arg, arg_str, define_ctor_meta, define_method, define_readonly_prop,
    define_to_string_tag, get_prop, js_bool, js_null, js_num, js_str, set_prop, type_error,
};
use crate::js::event_ctors::build_event_object;
use crate::js::idl_ctor_meta::IDL_WINDOW_INTERFACES;

type NativeCtor = fn(&mut Vm, JsValue, &[JsValue]) -> EcmaResult<JsValue>;

/// Working non-constructable core interfaces backed by real engine objects.
const NON_CONSTRUCTABLE_CORE: &[&str] = &[
    "XMLDocument",
    "DOMImplementation",
    "MutationRecord",
    "NodeIterator",
    "Location",
    "History",
    "Navigator",
    "Screen",
    "StyleSheetList",
    "MediaList",
    "CSSRule",
    "CSSRuleList",
    "CSSStyleRule",
    "CSSImportRule",
    "CSSMediaRule",
    "CSSFontFaceRule",
    "CSSKeyframesRule",
    "CSSKeyframeRule",
    "CSSNamespaceRule",
    "CSSSupportsRule",
    "MediaQueryList",
    "ResizeObserverEntry",
    "Selection",
    "VisualViewport",
    "Performance",
    "PerformanceEntry",
    "PerformanceMeasure",
    "Crypto",
    "SubtleCrypto",
    "CanvasRenderingContext2D",
    "XMLHttpRequestUpload",
    "XPathResult",
];

fn lookup_idl_spec(name: &str) -> Option<(&'static str, Option<&'static str>, u8, bool)> {
    let idx = IDL_WINDOW_INTERFACES
        .binary_search_by_key(&name, |entry| entry.0)
        .ok()?;
    Some(IDL_WINDOW_INTERFACES[idx])
}

fn find_ctor_proto(vm: &mut Vm, window: Handle, name: &str) -> Option<Handle> {
    let val = vm
        .get_global(name)
        .filter(|v| !v.is_undefined())
        .or_else(|| {
            get_prop(vm, window, name)
                .ok()
                .filter(|v| !v.is_undefined())
        })?;
    let ctor_h = val.as_handle()?;
    if !matches!(ctor_h.kind(), HeapKind::NativeFn | HeapKind::Function) {
        return None;
    }
    get_prop(vm, ctor_h, "prototype")
        .ok()
        .and_then(|v| v.as_handle())
        .filter(|h| matches!(h.kind(), HeapKind::Object | HeapKind::Function))
}

/// Look up `globalThis[name].prototype` for wiring runtime object instances.
pub(crate) fn core_iface_proto(vm: &mut Vm, name: &str) -> Option<Handle> {
    let ctor = vm.get_global(name)?.as_handle()?;
    get_prop(vm, ctor, "prototype")
        .ok()
        .and_then(|v| v.as_handle())
        .filter(|h| matches!(h.kind(), HeapKind::Object | HeapKind::Function))
}

/// Set `obj`'s internal prototype to `globalThis[iface_name].prototype` when installed.
pub(crate) fn set_instance_proto(vm: &mut Vm, obj: Handle, iface_name: &str) {
    let Some(proto) = core_iface_proto(vm, iface_name) else {
        return;
    };
    if let Some(mut js_obj) = vm.heap.obj_mut(obj) {
        js_obj.set_proto(Some(proto));
    }
}

/// Allocate an array-like list object inheriting from `globalThis[iface_name].prototype`
/// with indexed own properties, `length`, and `item(index)`.
pub(crate) fn alloc_dom_list(
    vm: &mut Vm,
    vals: Vec<JsValue>,
    iface_name: &str,
) -> EcmaResult<Handle> {
    let len = vals.len();
    let proto = core_iface_proto(vm, iface_name).or_else(|| vm.object_proto());
    let obj = vm.heap.alloc_object(proto)?;
    for (i, val) in vals.into_iter().enumerate() {
        define_readonly_prop(vm, obj, &i.to_string(), val)?;
    }
    define_readonly_prop(vm, obj, "length", js_num(len as f64))?;
    define_method(
        vm,
        obj,
        "item",
        Box::new(|vm, this, args| {
            let Some(h) = this.as_handle() else {
                return Ok(js_null());
            };
            let idx = vm.to_number(arg(args, 0));
            if !idx.is_finite() || idx < 0.0 {
                return Ok(js_null());
            }
            let val = get_prop(vm, h, &(idx.trunc() as usize).to_string())?;
            Ok(if val.is_undefined() { js_null() } else { val })
        }),
    )?;
    Ok(obj)
}

fn set_proto_handle(vm: &mut Vm, obj: Handle, proto: Handle) {
    if let Some(mut js_obj) = vm.heap.obj_mut(obj) {
        js_obj.set_proto(Some(proto));
    }
}

/// Walk WPT IDL parent edges to the nearest exposed ancestor prototype.
fn resolve_exposed_parent_proto(vm: &mut Vm, window: Handle, name: &str) -> Option<Handle> {
    let mut current = name;
    for _ in 0..16 {
        let (_, Some(parent), _, _) = lookup_idl_spec(current)? else {
            return None;
        };
        if let Some(proto) = find_ctor_proto(vm, window, parent) {
            return Some(proto);
        }
        current = parent;
    }
    None
}

fn illegal_ctor(_vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    Err(type_error("Illegal constructor"))
}

fn install_one_ctor(
    vm: &mut Vm,
    window: Handle,
    name: &str,
    ctor_fn: NativeCtor,
) -> EcmaResult<Option<(Handle, Handle)>> {
    if vm.get_global(name).is_some_and(|v| !v.is_undefined()) {
        return Ok(None);
    }
    let Some((_, _parent, expected_len, _has_ctor)) = lookup_idl_spec(name) else {
        return Ok(None);
    };
    let (ctor, proto) = vm.create_constructor(Box::new(ctor_fn))?;
    define_ctor_meta(vm, ctor, name, u32::from(expected_len))?;
    define_to_string_tag(vm, proto, name)?;
    if let Some(parent_proto) = resolve_exposed_parent_proto(vm, window, name) {
        set_proto_handle(vm, proto, parent_proto);
    }
    let val = JsValue::from_handle(ctor);
    set_prop(vm, window, name, val)?;
    vm.set_global(name, val);
    Ok(Some((ctor, proto)))
}

fn read_opt_num(vm: &Vm, val: JsValue) -> f64 {
    if val.is_undefined() {
        return 0.0;
    }
    let n = vm.to_number(val);
    if n.is_finite() { n } else { 0.0 }
}

fn make_dom_rect_readonly(vm: &mut Vm, x: f64, y: f64, w: f64, h: f64) -> EcmaResult<JsValue> {
    let obj = alloc_object(vm)?;
    set_instance_proto(vm, obj, "DOMRectReadOnly");
    define_readonly_prop(vm, obj, "x", js_num(x))?;
    define_readonly_prop(vm, obj, "y", js_num(y))?;
    define_readonly_prop(vm, obj, "width", js_num(w))?;
    define_readonly_prop(vm, obj, "height", js_num(h))?;
    define_readonly_prop(vm, obj, "top", js_num(y.min(y + h)))?;
    define_readonly_prop(vm, obj, "right", js_num(x.max(x + w)))?;
    define_readonly_prop(vm, obj, "bottom", js_num(y.max(y + h)))?;
    define_readonly_prop(vm, obj, "left", js_num(x.min(x + w)))?;
    define_method(
        vm,
        obj,
        "toJSON",
        Box::new(|vm, this, _| {
            let Some(o) = this.as_handle() else {
                return Ok(JsValue::undefined());
            };
            let out = alloc_object(vm)?;
            for k in [
                "x", "y", "width", "height", "top", "right", "bottom", "left",
            ] {
                let v = get_prop(vm, o, k)?;
                set_prop(vm, out, k, v)?;
            }
            Ok(JsValue::from_handle(out))
        }),
    )?;
    Ok(JsValue::from_handle(obj))
}

fn dom_rect_readonly_ctor(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let x = read_opt_num(vm, arg(args, 0));
    let y = read_opt_num(vm, arg(args, 1));
    let w = read_opt_num(vm, arg(args, 2));
    let h = read_opt_num(vm, arg(args, 3));
    make_dom_rect_readonly(vm, x, y, w, h)
}

fn dom_rect_readonly_from_rect(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let (mut x, mut y, mut w, mut h) = (0.0, 0.0, 0.0, 0.0);
    if let Some(o) = arg(args, 0).as_handle() {
        let xv = get_prop(vm, o, "x")?;
        let yv = get_prop(vm, o, "y")?;
        let wv = get_prop(vm, o, "width")?;
        let hv = get_prop(vm, o, "height")?;
        x = read_opt_num(vm, xv);
        y = read_opt_num(vm, yv);
        w = read_opt_num(vm, wv);
        h = read_opt_num(vm, hv);
    }
    make_dom_rect_readonly(vm, x, y, w, h)
}

fn init_prop(vm: &mut Vm, init: Option<Handle>, key: &str, default: JsValue) -> JsValue {
    let Some(h) = init else { return default };
    get_prop(vm, h, key)
        .ok()
        .filter(|v| !v.is_undefined())
        .unwrap_or(default)
}

fn build_core_event(
    vm: &mut Vm,
    ev_type: &str,
    init: Option<Handle>,
    iface_name: &str,
) -> EcmaResult<Handle> {
    let bubbles_v = init_prop(vm, init, "bubbles", js_bool(false));
    let cancelable_v = init_prop(vm, init, "cancelable", js_bool(false));
    let bubbles = vm.is_truthy(bubbles_v);
    let cancelable = vm.is_truthy(cancelable_v);
    let ev = build_event_object(vm, ev_type, bubbles, cancelable, None, js_null())?;
    set_instance_proto(vm, ev, iface_name);
    Ok(ev)
}

fn promise_rejection_event_ctor(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    if args.len() < 2 {
        return Err(type_error(
            "PromiseRejectionEvent requires 2 arguments (type, eventInitDict)",
        ));
    }
    let Some(init) = arg(args, 1).as_handle() else {
        return Err(type_error(
            "PromiseRejectionEvent init argument must be an object",
        ));
    };
    let ev_type = arg_str(vm, args, 0);
    let ev = build_core_event(vm, &ev_type, Some(init), "PromiseRejectionEvent")?;
    let promise = init_prop(vm, Some(init), "promise", JsValue::undefined());
    let reason = init_prop(vm, Some(init), "reason", JsValue::undefined());
    define_readonly_prop(vm, ev, "promise", promise)?;
    define_readonly_prop(vm, ev, "reason", reason)?;
    Ok(JsValue::from_handle(ev))
}

fn page_transition_event_ctor(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    if args.is_empty() {
        return Err(type_error("PageTransitionEvent requires 1 argument (type)"));
    }
    let ev_type = arg_str(vm, args, 0);
    let init = arg(args, 1).as_handle();
    let ev = build_core_event(vm, &ev_type, init, "PageTransitionEvent")?;
    let persisted = init_prop(vm, init, "persisted", js_bool(false));
    let persisted_bool = vm.is_truthy(persisted);
    define_readonly_prop(vm, ev, "persisted", js_bool(persisted_bool))?;
    Ok(JsValue::from_handle(ev))
}

fn storage_event_ctor(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    if args.is_empty() {
        return Err(type_error("StorageEvent requires 1 argument (type)"));
    }
    let ev_type = arg_str(vm, args, 0);
    let init = arg(args, 1).as_handle();
    let ev = build_core_event(vm, &ev_type, init, "StorageEvent")?;
    let key = init_prop(vm, init, "key", js_null());
    let old_val = init_prop(vm, init, "oldValue", js_null());
    let new_val = init_prop(vm, init, "newValue", js_null());
    let url_default = js_str(vm, "")?;
    let url_raw = init_prop(vm, init, "url", url_default);
    let url = js_str(vm, &vm.format_value(url_raw))?;
    let area = init_prop(vm, init, "storageArea", js_null());
    define_readonly_prop(vm, ev, "key", key)?;
    define_readonly_prop(vm, ev, "oldValue", old_val)?;
    define_readonly_prop(vm, ev, "newValue", new_val)?;
    define_readonly_prop(vm, ev, "url", url)?;
    define_readonly_prop(vm, ev, "storageArea", area)?;
    Ok(JsValue::from_handle(ev))
}

fn media_query_list_event_ctor(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    if args.is_empty() {
        return Err(type_error("MediaQueryListEvent requires 1 argument (type)"));
    }
    let ev_type = arg_str(vm, args, 0);
    let init = arg(args, 1).as_handle();
    let ev = build_core_event(vm, &ev_type, init, "MediaQueryListEvent")?;
    let media_default = js_str(vm, "")?;
    let media_raw = init_prop(vm, init, "media", media_default);
    let media = js_str(vm, &vm.format_value(media_raw))?;
    let matches_raw = init_prop(vm, init, "matches", js_bool(false));
    let matches = vm.is_truthy(matches_raw);
    define_readonly_prop(vm, ev, "media", media)?;
    define_readonly_prop(vm, ev, "matches", js_bool(matches))?;
    Ok(JsValue::from_handle(ev))
}

fn performance_mark_ctor(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    if args.is_empty() {
        return Err(type_error("PerformanceMark requires 1 argument (markName)"));
    }
    let name = arg_str(vm, args, 0);
    let init = arg(args, 1).as_handle();
    let default_time = crate::js::dom_bridge::with_bridge(vm, |s| s.elapsed_ms()).unwrap_or(0.0);
    let start_time = match init
        .and_then(|h| get_prop(vm, h, "startTime").ok())
        .filter(|v| !v.is_undefined())
    {
        Some(v) => read_opt_num(vm, v),
        None => default_time,
    };
    let detail = init_prop(vm, init, "detail", js_null());
    let obj = alloc_object(vm)?;
    set_instance_proto(vm, obj, "PerformanceMark");
    let name_val = js_str(vm, &name)?;
    let type_val = js_str(vm, "mark")?;
    define_readonly_prop(vm, obj, "name", name_val)?;
    define_readonly_prop(vm, obj, "entryType", type_val)?;
    define_readonly_prop(vm, obj, "startTime", js_num(start_time))?;
    define_readonly_prop(vm, obj, "duration", js_num(0.0))?;
    define_readonly_prop(vm, obj, "detail", detail)?;
    Ok(JsValue::from_handle(obj))
}

fn intersection_observer_entry_ctor(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let Some(init) = arg(args, 0).as_handle() else {
        return Err(type_error(
            "IntersectionObserverEntry requires an init dictionary object",
        ));
    };
    let obj = alloc_object(vm)?;
    set_instance_proto(vm, obj, "IntersectionObserverEntry");
    for field in [
        "time",
        "rootBounds",
        "boundingClientRect",
        "intersectionRect",
        "isIntersecting",
        "intersectionRatio",
        "target",
    ] {
        let val = init_prop(vm, Some(init), field, js_null());
        define_readonly_prop(vm, obj, field, val)?;
    }
    Ok(JsValue::from_handle(obj))
}

fn wire_existing_singletons(vm: &mut Vm, window: Handle) {
    let singletons: &[(&str, &str)] = &[
        ("location", "Location"),
        ("history", "History"),
        ("navigator", "Navigator"),
        ("screen", "Screen"),
        ("performance", "Performance"),
        ("crypto", "Crypto"),
        ("visualViewport", "VisualViewport"),
    ];
    for &(prop_name, iface_name) in singletons {
        let obj = get_prop(vm, window, prop_name)
            .ok()
            .and_then(|v| v.as_handle())
            .or_else(|| vm.get_global(prop_name).and_then(|v| v.as_handle()));
        if let Some(h) = obj {
            set_instance_proto(vm, h, iface_name);
        }
    }
    if let Some(crypto_h) = get_prop(vm, window, "crypto")
        .ok()
        .and_then(|v| v.as_handle())
        && let Some(subtle_h) = get_prop(vm, crypto_h, "subtle")
            .ok()
            .and_then(|v| v.as_handle())
    {
        set_instance_proto(vm, subtle_h, "SubtleCrypto");
    }
    if let Some(rect_proto) = find_ctor_proto(vm, window, "DOMRect")
        && let Some(ro_proto) = core_iface_proto(vm, "DOMRectReadOnly")
    {
        set_proto_handle(vm, rect_proto, ro_proto);
    }
}

/// Install working missing core Web IDL constructors and wire singleton prototypes.
pub(crate) fn install_core_idl_constructors(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    // Install base interfaces before subclasses (e.g. PerformanceEntry before PerformanceMark/Measure,
    // CSSRule before CSSStyleRule, DOMRectReadOnly before DOMRect).
    for &name in NON_CONSTRUCTABLE_CORE {
        let _ = install_one_ctor(vm, window, name, illegal_ctor)?;
    }
    crate::js::cssom_rules::install_css_rule_constants(vm, window)?;
    if let Some((ctor, _)) =
        install_one_ctor(vm, window, "DOMRectReadOnly", dom_rect_readonly_ctor)?
    {
        define_method(vm, ctor, "fromRect", Box::new(dom_rect_readonly_from_rect))?;
    }
    let constructable: &[(&str, NativeCtor)] = &[
        ("PromiseRejectionEvent", promise_rejection_event_ctor),
        ("PageTransitionEvent", page_transition_event_ctor),
        ("StorageEvent", storage_event_ctor),
        ("MediaQueryListEvent", media_query_list_event_ctor),
        ("PerformanceMark", performance_mark_ctor),
        (
            "IntersectionObserverEntry",
            intersection_observer_entry_ctor,
        ),
        ("XPathEvaluator", crate::js::xpath::xpath_evaluator_ctor),
    ];
    for &(name, ctor_fn) in constructable {
        let _ = install_one_ctor(vm, window, name, ctor_fn)?;
    }
    crate::js::xpath::install_xpath_globals(vm, window)?;
    wire_existing_singletons(vm, window);
    Ok(())
}
