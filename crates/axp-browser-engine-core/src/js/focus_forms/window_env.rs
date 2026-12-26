//! Window lifecycle (`open`/`opener`/`closed`/`close`), `ScreenOrientation`, `DataTransfer`,
//! `requestIdleCallback`, `scheduler.postTask`/`yield`, `navigator.mediaCapabilities`,
//! and `install_section5_apis`.

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use ecmar::{EcmaResult, Handle, HeapKind, HostData, JsValue, Vm};

use super::dom_tools::install_dom_ranges_globals;
use super::focus::install_focus_and_invoker_apis;
use super::forms::install_forms_media_table_apis;
use super::html_forms::install_html_form_control_apis;
use super::html_tables::install_html_table_apis;
use super::intersection::install_intersection_observer;
use crate::js::ecmar_rt::{
    alloc_array, alloc_object, arg, arg_f64, arg_str, define_accessor, define_method,
    define_readonly_prop, get_prop, get_this_data, get_vm_data, get_vm_data_mut,
    install_host_data_object, js_bool, js_null, js_num, js_str, js_undef, make_dom_exception_obj,
    make_rejected_promise, make_resolved_promise, pin_internal_gc_root, set_prop, set_vm_data,
    type_error,
};
use crate::js::iframe_lifecycle::{active_doc_id, call_in_doc};
use crate::js::media_api::can_play_mime;
use crate::js::web_apis::{TimerEntry, push_host_timer};

/// Install all Section 5 APIs onto `window`, `doc`, and `el_proto`.
pub(crate) fn install_section5_apis(
    vm: &mut Vm,
    window: Handle,
    doc: Handle,
    el_proto: Handle,
) -> EcmaResult<()> {
    install_dom_ranges_globals(vm, window, doc)?;
    install_intersection_observer(vm, window)?;
    install_focus_and_invoker_apis(vm, doc, el_proto)?;
    super::editing::install_editing_apis(vm, doc, el_proto)?;
    super::interaction::install_interaction_apis(vm, window, doc, el_proto)?;
    super::geometry_events::install_geometry_and_event_apis(vm, window)?;
    install_forms_media_table_apis(vm, el_proto)?;
    install_html_table_apis(vm, el_proto)?;
    install_html_form_control_apis(vm, el_proto)?;
    super::reflect_attrs::install_reflected_attrs(vm, el_proto)?;
    super::aria_reflect::install_aria_mixin_attrs(vm, el_proto)?;
    install_window_lifecycle_apis(vm, window)?;
    install_screen_orientation(vm, window)?;
    install_data_transfer(vm, window)?;
    install_scheduling_apis(vm, window)?;
    install_media_capabilities(vm, window)?;
    Ok(())
}

#[derive(Default)]
struct WindowClosedState {
    closed: bool,
}

fn install_window_lifecycle_apis(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    set_vm_data(vm, WindowClosedState { closed: false });
    define_readonly_prop(vm, window, "opener", js_null())?;
    define_accessor(
        vm,
        window,
        "closed",
        Some(Box::new(|vm, _this, _args| {
            let closed = get_vm_data::<WindowClosedState>(vm).is_some_and(|s| s.closed);
            Ok(js_bool(closed))
        })),
        None,
    )?;
    define_method(
        vm,
        window,
        "close",
        Box::new(|vm, _this, _args| {
            if let Some(st) = get_vm_data_mut::<WindowClosedState>(vm) {
                st.closed = true;
            }
            Ok(js_undef())
        }),
    )?;
    define_method(vm, window, "open", Box::new(window_open))?;
    vm.register_host_fn(
        "open",
        Box::new(|vm, args| window_open(vm, js_undef(), args)),
    )?;
    super::dialogs::install_dialog_handlers(vm, window)?;
    Ok(())
}

struct ChildWinClosed(Cell<bool>);

impl HostData for ChildWinClosed {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

fn window_open(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let url = arg_str(vm, args, 0);
    let target = arg_str(vm, args, 1);
    let opener = vm.get_global("window").unwrap_or_else(js_null);
    let child = install_host_data_object(vm, vm.object_proto(), ChildWinClosed(Cell::new(false)))?;
    define_readonly_prop(vm, child, "opener", opener)?;
    let name_val = js_str(vm, &target)?;
    define_readonly_prop(vm, child, "name", name_val)?;
    let loc = alloc_object(vm)?;
    let href = if url.is_empty() {
        js_str(vm, "about:blank")?
    } else {
        js_str(vm, &url)?
    };
    define_readonly_prop(vm, loc, "href", href)?;
    define_readonly_prop(vm, child, "location", JsValue::from_handle(loc))?;
    define_accessor(
        vm,
        child,
        "closed",
        Some(Box::new(|vm, this, _args| {
            let c = get_this_data::<ChildWinClosed>(vm, this).is_some_and(|s| s.0.get());
            Ok(js_bool(c))
        })),
        None,
    )?;
    define_method(
        vm,
        child,
        "close",
        Box::new(|vm, this, _args| {
            if let Some(s) = get_this_data::<ChildWinClosed>(vm, this) {
                s.0.set(true);
            }
            Ok(js_undef())
        }),
    )?;
    define_method(
        vm,
        child,
        "postMessage",
        Box::new(|_vm, _this, _args| Ok(js_undef())),
    )?;
    Ok(JsValue::from_handle(child))
}

fn install_screen_orientation(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    let screen = match get_prop(vm, window, "screen")
        .ok()
        .and_then(|v| v.as_handle())
    {
        Some(s) => s,
        None => {
            let s = alloc_object(vm)?;
            define_readonly_prop(vm, s, "width", js_num(1280.0))?;
            define_readonly_prop(vm, s, "height", js_num(720.0))?;
            define_readonly_prop(vm, s, "availWidth", js_num(1280.0))?;
            define_readonly_prop(vm, s, "availHeight", js_num(720.0))?;
            define_readonly_prop(vm, s, "colorDepth", js_num(24.0))?;
            define_readonly_prop(vm, s, "pixelDepth", js_num(24.0))?;
            let screen_val = JsValue::from_handle(s);
            set_prop(vm, window, "screen", screen_val)?;
            vm.set_global("screen", screen_val);
            s
        }
    };
    if vm.get_global("screen").is_none_or(|v| v.is_undefined()) {
        vm.set_global("screen", JsValue::from_handle(screen));
    }
    let orientation = alloc_object(vm)?;
    let orient_type = js_str(vm, "landscape-primary")?;
    define_readonly_prop(vm, orientation, "type", orient_type)?;
    define_readonly_prop(vm, orientation, "angle", js_num(0.0))?;
    define_method(
        vm,
        orientation,
        "lock",
        Box::new(|vm, _this, _args| make_resolved_promise(vm, js_undef())),
    )?;
    define_method(
        vm,
        orientation,
        "unlock",
        Box::new(|_vm, _this, _args| Ok(js_undef())),
    )?;
    define_readonly_prop(vm, screen, "orientation", JsValue::from_handle(orientation))?;
    Ok(())
}

struct DataTransferState {
    data: RefCell<HashMap<String, String>>,
    drop_effect: RefCell<String>,
    effect_allowed: RefCell<String>,
    files: RefCell<Vec<Handle>>,
}

impl HostData for DataTransferState {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        if let Ok(files) = self.files.try_borrow() {
            for &h in files.iter() {
                visitor(JsValue::from_handle(h));
            }
        }
    }
}

/// Attach `File` handles to a `DataTransfer` object so `.files` exposes them as a `FileList`.
#[allow(dead_code)]
pub(crate) fn set_data_transfer_files(vm: &mut Vm, dt_obj: Handle, files: Vec<Handle>) {
    if let Some(state) = vm.host_data::<DataTransferState>(dt_obj) {
        *state.files.borrow_mut() = files;
    }
}

fn install_data_transfer(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    let (ctor, proto) = vm.create_constructor(Box::new(data_transfer_ctor))?;
    crate::js::ecmar_rt::define_to_string_tag(vm, proto, "DataTransfer")?;
    let val = JsValue::from_handle(ctor);
    set_prop(vm, window, "DataTransfer", val)?;
    vm.set_global("DataTransfer", val);
    Ok(())
}

fn data_transfer_ctor(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let state = DataTransferState {
        data: RefCell::new(HashMap::new()),
        drop_effect: RefCell::new("none".to_owned()),
        effect_allowed: RefCell::new("uninitialized".to_owned()),
        files: RefCell::new(Vec::new()),
    };
    let obj = install_host_data_object(vm, vm.object_proto(), state)?;
    attach_data_transfer_accessors(vm, obj)?;
    define_accessor(
        vm,
        obj,
        "items",
        Some(Box::new(|vm, this, _args| {
            let entries: Vec<(String, String)> = get_this_data::<DataTransferState>(vm, this)
                .map(|d| {
                    d.data
                        .borrow()
                        .iter()
                        .map(|(k, v)| (k.clone(), v.clone()))
                        .collect()
                })
                .unwrap_or_default();
            let mut vals = Vec::with_capacity(entries.len());
            for (k, _) in entries {
                let item = alloc_object(vm)?;
                let kind = js_str(vm, "string")?;
                let ty = js_str(vm, &k)?;
                define_readonly_prop(vm, item, "kind", kind)?;
                define_readonly_prop(vm, item, "type", ty)?;
                vals.push(JsValue::from_handle(item));
            }
            Ok(JsValue::from_handle(alloc_array(vm, vals)?))
        })),
        None,
    )?;
    attach_data_transfer_methods(vm, obj)?;
    Ok(JsValue::from_handle(obj))
}

fn attach_data_transfer_accessors(vm: &mut Vm, obj: Handle) -> EcmaResult<()> {
    define_accessor(
        vm,
        obj,
        "dropEffect",
        Some(Box::new(|vm, this, _args| {
            let s = get_this_data::<DataTransferState>(vm, this)
                .map_or_else(|| "none".to_owned(), |d| d.drop_effect.borrow().clone());
            js_str(vm, &s)
        })),
        Some(Box::new(|vm, this, args| {
            if let Some(d) = get_this_data::<DataTransferState>(vm, this) {
                *d.drop_effect.borrow_mut() = arg_str(vm, args, 0);
            }
            Ok(js_undef())
        })),
    )?;
    define_accessor(
        vm,
        obj,
        "effectAllowed",
        Some(Box::new(|vm, this, _args| {
            let s = get_this_data::<DataTransferState>(vm, this).map_or_else(
                || "uninitialized".to_owned(),
                |d| d.effect_allowed.borrow().clone(),
            );
            js_str(vm, &s)
        })),
        Some(Box::new(|vm, this, args| {
            if let Some(d) = get_this_data::<DataTransferState>(vm, this) {
                *d.effect_allowed.borrow_mut() = arg_str(vm, args, 0);
            }
            Ok(js_undef())
        })),
    )?;
    define_accessor(
        vm,
        obj,
        "types",
        Some(Box::new(|vm, this, _args| {
            let keys: Vec<String> = get_this_data::<DataTransferState>(vm, this)
                .map(|d| d.data.borrow().keys().cloned().collect())
                .unwrap_or_default();
            let mut vals = Vec::with_capacity(keys.len());
            for k in keys {
                vals.push(js_str(vm, &k)?);
            }
            Ok(JsValue::from_handle(alloc_array(vm, vals)?))
        })),
        None,
    )?;
    Ok(())
}

fn attach_data_transfer_methods(vm: &mut Vm, obj: Handle) -> EcmaResult<()> {
    define_accessor(
        vm,
        obj,
        "files",
        Some(Box::new(|vm, this, _args| {
            let files: Vec<Handle> = get_this_data::<DataTransferState>(vm, this)
                .map(|d| d.files.borrow().clone())
                .unwrap_or_default();
            let list = crate::js::web_modern::build_file_list(vm, files)?;
            Ok(JsValue::from_handle(list))
        })),
        None,
    )?;
    define_method(
        vm,
        obj,
        "setData",
        Box::new(|vm, this, args| {
            let format = arg_str(vm, args, 0);
            let value = arg_str(vm, args, 1);
            if let Some(d) = get_this_data::<DataTransferState>(vm, this) {
                d.data.borrow_mut().insert(format, value);
            }
            Ok(js_undef())
        }),
    )?;
    define_method(
        vm,
        obj,
        "getData",
        Box::new(|vm, this, args| {
            let format = arg_str(vm, args, 0);
            let value = get_this_data::<DataTransferState>(vm, this)
                .and_then(|d| d.data.borrow().get(&format).cloned())
                .unwrap_or_default();
            js_str(vm, &value)
        }),
    )?;
    define_method(
        vm,
        obj,
        "clearData",
        Box::new(|vm, this, args| {
            if let Some(d) = get_this_data::<DataTransferState>(vm, this) {
                if args.is_empty() || arg(args, 0).is_undefined() {
                    d.data.borrow_mut().clear();
                } else {
                    let format = arg_str(vm, args, 0);
                    d.data.borrow_mut().remove(&format);
                }
            }
            Ok(js_undef())
        }),
    )?;
    Ok(())
}

#[derive(Default)]
struct IdleCallbackStore {
    next_id: u64,
    entries: Vec<(u64, Option<u32>, JsValue)>,
}

impl HostData for IdleCallbackStore {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for &(_, _, cb) in &self.entries {
            visitor(cb);
        }
    }
}

/// Cancel every queued `requestIdleCallback` entry belonging to child iframe `doc_id`.
pub(crate) fn cancel_doc_idle_callbacks(vm: &mut Vm, doc_id: u32) {
    if let Some(root) = get_vm_data::<IdleRoot>(vm).map(|r| r.0)
        && let Some(store) = vm.host_data_mut::<IdleCallbackStore>(root)
    {
        store.entries.retain(|&(_, d, _)| d != Some(doc_id));
    }
}

#[derive(Clone, Copy)]
struct IdleRoot(Handle);

fn ensure_idle_root(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(r) = get_vm_data::<IdleRoot>(vm) {
        return Ok(r.0);
    }
    let holder = vm.heap.alloc_object(None)?;
    vm.set_host_data(
        holder,
        Box::new(IdleCallbackStore {
            next_id: 1,
            entries: Vec::new(),
        }),
    )?;
    pin_internal_gc_root(vm, holder);
    set_vm_data(vm, IdleRoot(holder));
    Ok(holder)
}

fn is_callable(val: JsValue) -> bool {
    val.as_handle().is_some_and(|h| {
        matches!(
            h.kind(),
            HeapKind::Function | HeapKind::NativeFn | HeapKind::Proxy
        )
    })
}

fn make_idle_deadline(vm: &mut Vm) -> EcmaResult<JsValue> {
    let deadline = alloc_object(vm)?;
    define_readonly_prop(vm, deadline, "didTimeout", js_bool(false))?;
    define_method(
        vm,
        deadline,
        "timeRemaining",
        Box::new(|_vm, _this, _args| Ok(js_num(50.0))),
    )?;
    Ok(JsValue::from_handle(deadline))
}

fn invoke_idle_callback(vm: &mut Vm, id: u64) -> EcmaResult<JsValue> {
    let entry = get_vm_data::<IdleRoot>(vm)
        .map(|r| r.0)
        .and_then(|root| vm.host_data_mut::<IdleCallbackStore>(root))
        .and_then(|store| {
            let pos = store.entries.iter().position(|&(eid, _, _)| eid == id)?;
            Some(store.entries.remove(pos))
        });
    let Some((_, doc_id, cb)) = entry else {
        return Ok(js_undef());
    };
    let deadline = make_idle_deadline(vm)?;
    let _ = call_in_doc(vm, doc_id, cb, js_undef(), &[deadline])?;
    Ok(js_undef())
}

fn request_idle_callback(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let cb = arg(args, 0);
    if !is_callable(cb) {
        return Err(type_error(
            "requestIdleCallback requires a callback function",
        ));
    }
    let doc_id = active_doc_id(vm);
    let root = ensure_idle_root(vm)?;
    let id = match vm.host_data_mut::<IdleCallbackStore>(root) {
        Some(store) => {
            let id = store.next_id;
            store.next_id = store.next_id.saturating_add(1);
            store.entries.push((id, doc_id, cb));
            id
        }
        None => 1,
    };
    if let Ok((timer_id, max_timers)) = crate::js::dom_bridge::with_bridge(vm, |state| {
        let next = state.next_timer_id;
        state.next_timer_id = state.next_timer_id.saturating_add(1);
        (next, state.limits.max_timers)
    }) {
        let host_cb = vm.alloc_host_fn(Box::new(move |vm, _args| invoke_idle_callback(vm, id)))?;
        let _ = push_host_timer(
            vm,
            TimerEntry {
                id: timer_id,
                delay_ms: 0,
                interval_ms: None,
                nesting_level: 0,
                doc_id,
                callback: host_cb,
            },
            max_timers,
        );
    }
    Ok(js_num(id as f64))
}

fn cancel_idle_callback(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let id = arg_f64(vm, args, 0).map_or(0, |n| n as u64);
    let root = ensure_idle_root(vm)?;
    if let Some(store) = vm.host_data_mut::<IdleCallbackStore>(root) {
        store.entries.retain(|&(entry_id, _, _)| entry_id != id);
    }
    Ok(js_undef())
}

fn scheduler_post_task(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let cb = arg(args, 0);
    if !is_callable(cb) {
        return Err(type_error(
            "scheduler.postTask requires a callback function",
        ));
    }
    if let Some(opts) = arg(args, 1).as_handle()
        && let Ok(sig) = get_prop(vm, opts, "signal")
        && let Some(sh) = sig.as_handle()
        && get_prop(vm, sh, "aborted").is_ok_and(|v| vm.is_truthy(v))
    {
        let reason = make_dom_exception_obj(vm, "AbortError", "task aborted")?;
        return make_rejected_promise(vm, reason);
    }
    let doc_id = active_doc_id(vm);
    match call_in_doc(vm, doc_id, cb, js_undef(), &[]) {
        Ok(Some(val)) => make_resolved_promise(vm, val),
        Ok(None) => make_resolved_promise(vm, js_undef()),
        Err(err) => {
            let msg = js_str(vm, &err.to_string())?;
            make_rejected_promise(vm, msg)
        }
    }
}

fn install_scheduling_apis(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    let _ = ensure_idle_root(vm)?;
    define_method(
        vm,
        window,
        "requestIdleCallback",
        Box::new(request_idle_callback),
    )?;
    define_method(
        vm,
        window,
        "cancelIdleCallback",
        Box::new(cancel_idle_callback),
    )?;
    vm.register_host_fn(
        "requestIdleCallback",
        Box::new(|vm, args| request_idle_callback(vm, js_undef(), args)),
    )?;
    vm.register_host_fn(
        "cancelIdleCallback",
        Box::new(|vm, args| cancel_idle_callback(vm, js_undef(), args)),
    )?;

    let scheduler = alloc_object(vm)?;
    define_method(vm, scheduler, "postTask", Box::new(scheduler_post_task))?;
    define_method(
        vm,
        scheduler,
        "yield",
        Box::new(|vm, _this, _args| make_resolved_promise(vm, js_undef())),
    )?;
    let sched_val = JsValue::from_handle(scheduler);
    set_prop(vm, window, "scheduler", sched_val)?;
    vm.set_global("scheduler", sched_val);
    Ok(())
}

fn media_cap_info(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let mut supported = false;
    if let Some(cfg) = arg(args, 0).as_handle() {
        for key in ["video", "audio"] {
            if let Ok(track) = get_prop(vm, cfg, key)
                && let Some(th) = track.as_handle()
                && let Ok(ct) = get_prop(vm, th, "contentType")
            {
                let mime = vm.format_value(ct);
                if !can_play_mime(&mime).is_empty() {
                    supported = true;
                }
            }
        }
    }
    let out = alloc_object(vm)?;
    define_readonly_prop(vm, out, "supported", js_bool(supported))?;
    define_readonly_prop(vm, out, "smooth", js_bool(supported))?;
    define_readonly_prop(vm, out, "powerEfficient", js_bool(supported))?;
    make_resolved_promise(vm, JsValue::from_handle(out))
}

fn install_media_capabilities(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    let nav = match vm.get_global("navigator").and_then(|v| v.as_handle()) {
        Some(n) => n,
        None => {
            let n = alloc_object(vm)?;
            let nv = JsValue::from_handle(n);
            set_prop(vm, window, "navigator", nv)?;
            vm.set_global("navigator", nv);
            n
        }
    };
    let mc = alloc_object(vm)?;
    define_method(vm, mc, "decodingInfo", Box::new(media_cap_info))?;
    define_method(vm, mc, "encodingInfo", Box::new(media_cap_info))?;
    set_prop(vm, nav, "mediaCapabilities", JsValue::from_handle(mc))?;
    Ok(())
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

    fn run_section5(html: &str, script: &str) -> String {
        let dom = parse_html_chunked(html);
        let state = Rc::new(RefCell::new(DomBridgeState::new(
            dom,
            JsLimits::default(),
            Some("http://127.0.0.1:8080/index.html".to_owned()),
            crate::js::FetchCacheMap::default(),
            HashMap::new(),
            HashMap::new(),
        )));
        let mut realm = Realm::new().unwrap();
        let vm = realm.vm_mut();
        let _window = install_dom_globals(vm, Rc::clone(&state)).unwrap();
        let val = vm.eval_source(script).unwrap();
        vm.format_value(val)
    }

    #[test]
    fn range_tree_walker_selection_and_xml_serializer() {
        let out = run_section5(
            r#"<!doctype html><html><body><div id="root"><p id="p1">hello world</p><span id="s1">end</span></div></body></html>"#,
            r#"
            var root = document.getElementById("root");
            var p1 = document.getElementById("p1");
            var t = p1.firstChild;
            var r = document.createRange();
            r.setStart(t, 0);
            r.setEnd(t, 5);
            var text = r.toString();
            var cloned = r.cloneContents().textContent;
            var r2 = r.cloneRange();
            var rectW = r.getBoundingClientRect().width;
            var sel = window.getSelection();
            sel.removeAllRanges();
            sel.addRange(r);
            var selOk = sel.rangeCount === 1 && !sel.isCollapsed && sel.toString() === "hello";
            r2.collapse(true);
            var collapsedOk = r2.collapsed && r2.getBoundingClientRect().width === 0;
            var tw = document.createTreeWalker(root, NodeFilter.SHOW_ELEMENT);
            var n1 = tw.nextNode();
            var n2 = tw.nextSibling();
            var n3 = tw.parentNode();
            var xml = new XMLSerializer().serializeToString(p1);
            [text, cloned, rectW > 0, selOk, collapsedOk, n1.id, n2.id, n3 === null, xml].join("|");
            "#,
        );
        assert_eq!(
            out,
            "hello|hello|true|true|true|p1|s1|true|<p id=\"p1\">hello world</p>"
        );
    }

    #[test]
    fn focus_manager_and_event_constructors() {
        let out = run_section5(
            r#"<!doctype html><html><body><input id="a"/><input id="b"/></body></html>"#,
            r##"
            var log = [];
            var a = document.getElementById("a");
            var b = document.getElementById("b");
            a.addEventListener("focus", function() { log.push("af"); });
            a.addEventListener("blur", function() { log.push("ab"); });
            b.addEventListener("focusin", function() { log.push("bfi"); });
            a.focus();
            var eqA = document.activeElement === a;
            b.focus();
            var eqB = document.activeElement === b;
            b.blur();
            var fe = new FocusEvent("focus", { relatedTarget: a });
            var pe = new PointerEvent("pointerdown", { pointerId: 2, pointerType: "touch", pressure: 0.5, clientX: 10, clientY: 20 });
            var se = new SubmitEvent("submit", { submitter: a });
            var hc = new HashChangeEvent("hashchange", { oldURL: "#a", newURL: "#b" });
            var ps = new PopStateEvent("popstate", { state: { k: 1 } });
            var instOk = (fe instanceof Event) && (pe instanceof Event) && (se instanceof Event) && (hc instanceof Event) && (ps instanceof Event);
            [log.join(","), eqA, eqB, document.hasFocus(), instOk, fe.relatedTarget === a, pe.pointerId, pe.pointerType, hc.newURL].join("|");
            "##,
        );
        assert_eq!(out, "af,ab,bfi|true|true|true|true|true|2|touch|#b");
    }

    #[test]
    fn form_constraint_validation_and_scheduler_and_intersection_observer() {
        let out = run_section5(
            r#"<!doctype html><html><body>
                <form id="f">
                    <input id="req" required value=""/>
                    <input id="em" type="email" value="bad"/>
                    <input id="num" type="number" min="5" max="10" value="2"/>
                </form>
                <div id="box" style="width: 100px; height: 50px;"></div>
            </body></html>"#,
            r#"
            var f = document.getElementById("f");
            var req = document.getElementById("req");
            var em = document.getElementById("em");
            var num = document.getElementById("num");
            var vReq = req.validity.valueMissing;
            var vEm = em.validity.typeMismatch;
            var vNum = num.validity.rangeUnderflow;
            var formBad = !f.checkValidity();
            req.value = "ok";
            em.value = "a@b.com";
            num.value = "7";
            num.setCustomValidity("boom");
            var customBad = !num.checkValidity() && num.validity.customError && num.validationMessage === "boom";
            num.setCustomValidity("");
            var formOk = f.checkValidity();
            var taskVal = "";
            scheduler.postTask(function() { return "ran"; }).then(function(v) { taskVal = v; });
            var seen = false;
            var io = new IntersectionObserver(function() {}, { threshold: [0, 0.5, 1] });
            io.observe(document.getElementById("box"));
            var recs = io.takeRecords();
            seen = recs.length === 1 && recs[0].isIntersecting && recs[0].boundingClientRect.width === 100;
            [vReq, vEm, vNum, formBad, customBad, formOk, seen, io.thresholds.length].join("|");
            "#,
        );
        assert_eq!(out, "true|true|true|true|true|true|true|3");
    }

    #[test]
    fn screen_global_resolves_for_bare_access_and_dynamic_matomo_script() {
        let out = run_section5(
            r#"<!doctype html><html><head></head><body></body></html>"#,
            r#"
            var bareWidth = screen.width;
            var s = document.createElement('script');
            s.textContent = "var ac = screen; window.Matomo = { w: ac.width, h: ac.height, same: ac === window.screen };";
            document.head.appendChild(s);
            [bareWidth, window.Matomo.w, window.Matomo.h, window.Matomo.same].join("|");
            "#,
        );
        assert_eq!(out, "1280|1280|720|true");
    }
}
