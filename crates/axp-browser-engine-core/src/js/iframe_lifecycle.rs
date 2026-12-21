//! Same-origin `<iframe>` lifecycle: `document.open`/`write`/`close`, child script
//! evaluation, lifecycle listener dispatch, and parent `onload` firing.

use std::any::Any;
use std::cell::RefCell;
use std::rc::Rc;

use ecmar::heap::{HeapObject, JsProxy};
use ecmar::value::HeapKind;
use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::dom::parse_html_chunked;
use crate::error::CoreEngineError;
use crate::js::backend::WatchdogTimer;
use crate::js::dom_bridge::{DomBridgeState, with_bridge};
use crate::js::ecmar_rt::{
    alloc_object, arg, arg_str, define_method, define_readonly_prop, get_prop, get_this_data,
    get_vm_data, get_vm_data_mut, install_host_data_object, js_bool, js_num, js_str, js_undef,
    type_error,
};
use crate::js::element::{ElementHandle, make_element_object};
use crate::js::events::dispatch_event_on_handle;
use crate::js::iframe::{
    ABOUT_BLANK_HTML, ChildListener, ChildWindowHandle, ChildWindowStore, ensure_child_frame_doc,
    get_or_create_child_document, get_or_create_child_window, lookup_frame_origin, read_doc_id,
    swap_active_doc,
};
use crate::js::modules::{ImportMapModuleLoader, evaluate_module_source_with_loader};

fn is_callable(val: JsValue) -> bool {
    val.as_handle().is_some_and(|h| {
        matches!(
            h.kind(),
            HeapKind::Function | HeapKind::NativeFn | HeapKind::Proxy
        )
    })
}

fn require_child_window_key(vm: &Vm, this: JsValue) -> EcmaResult<(u32, u32)> {
    get_this_data::<ChildWindowHandle>(vm, this)
        .map(|h| (h.doc_id, h.generation))
        .ok_or_else(|| type_error("invalid child window"))
}

/// Register a listener on a child iframe's `window`.
pub(crate) fn child_window_add_event_listener(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let (slot, generation) = require_child_window_key(vm, this)?;
    let event_type = arg_str(vm, args, 0).to_ascii_lowercase();
    let callback = arg(args, 1);
    if !is_callable(callback) {
        return Err(type_error("addEventListener requires a callable listener"));
    }
    record_child_listener_for_key(vm, (slot, generation), false, event_type, callback);
    Ok(js_undef())
}

fn make_simple_event(vm: &mut Vm, kind: &str, target: JsValue) -> EcmaResult<JsValue> {
    let ev = alloc_object(vm)?;
    let kind_val = js_str(vm, kind)?;
    define_readonly_prop(vm, ev, "type", kind_val)?;
    define_readonly_prop(vm, ev, "target", target)?;
    Ok(JsValue::from_handle(ev))
}

/// Remove a listener from a child iframe's `window`.
pub(crate) fn child_window_remove_event_listener(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let key = require_child_window_key(vm, this)?;
    let event_type = arg_str(vm, args, 0).to_ascii_lowercase();
    let callback = arg(args, 1);
    if callback.as_handle().is_none() {
        return Ok(js_undef());
    }
    if let Some(store) = get_vm_data_mut::<ChildWindowStore>(vm)
        && let Some(entries) = store.listeners.get_mut(&key)
        && let Some(pos) = entries
            .iter()
            .position(|e| !e.is_document && e.event_type == event_type && e.callback == callback)
    {
        entries.remove(pos);
    }
    Ok(js_undef())
}

/// Dispatch an event to listeners registered on a child iframe's `window`.
pub(crate) fn child_window_dispatch_event(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let key = require_child_window_key(vm, this)?;
    let event_val = arg(args, 0);
    let event_obj = event_val
        .as_handle()
        .ok_or_else(|| type_error("dispatchEvent requires an Event"))?;
    let type_val = get_prop(vm, event_obj, "type")?;
    let event_type = vm.format_value(type_val).to_ascii_lowercase();
    let callbacks: Vec<JsValue> = get_vm_data::<ChildWindowStore>(vm)
        .and_then(|store| {
            store.listeners.get(&key).map(|list| {
                list.iter()
                    .filter(|e| !e.is_document && e.event_type == event_type)
                    .map(|e| e.callback)
                    .collect()
            })
        })
        .unwrap_or_default();
    for cb in callbacks {
        let _ = vm.call_value(cb, this, &[event_val])?;
    }
    let prevented = get_prop(vm, event_obj, "defaultPrevented").is_ok_and(|v| vm.is_truthy(v));
    Ok(js_bool(!prevented))
}

fn find_last_ascii_ci(haystack: &str, needle: &str) -> Option<usize> {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() || h.len() < n.len() {
        return None;
    }
    (0..=h.len() - n.len())
        .rev()
        .find(|&i| h[i..i + n.len()].eq_ignore_ascii_case(n))
}

fn contains_ascii_ci(haystack: &str, needle: &str) -> bool {
    find_last_ascii_ci(haystack, needle).is_some()
}

fn has_unclosed_script(html: &str) -> bool {
    match find_last_ascii_ci(html, "<script") {
        None => false,
        Some(open_pos) => match find_last_ascii_ci(html, "</script") {
            None => true,
            Some(close_pos) => open_pos > close_pos,
        },
    }
}

/// Reset a child iframe's document via `document.open()`.
pub(crate) fn child_doc_open(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(doc_id) = read_doc_id(vm, this) else {
        return Ok(this);
    };
    let generation = with_bridge(vm, |state| {
        let child = state.child_frames.get_mut(&doc_id)?;
        child.write_buf.clear();
        child.loaded = false;
        let frame_gen = child.generation;
        let empty = parse_html_chunked(ABOUT_BLANK_HTML);
        if state.active_doc == Some(doc_id) {
            state.dom = empty;
        } else {
            child.dom = empty;
        }
        state.dom_mutated = true;
        Some(frame_gen)
    })?;
    if let Some(frame_gen) = generation
        && let Some(store) = get_vm_data_mut::<ChildWindowStore>(vm)
    {
        store.executed_script_counts.remove(&(doc_id, frame_gen));
    }
    Ok(this)
}

/// Append HTML markup to a child iframe's document via `document.write()`.
pub(crate) fn child_doc_write(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(doc_id) = read_doc_id(vm, this) else {
        return Ok(js_undef());
    };
    let mut chunk = String::new();
    for &arg_val in args {
        chunk.push_str(&vm.format_value(arg_val));
    }
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    let should_flush = with_bridge(vm, |state| {
        if let Some(child) = state.child_frames.get_mut(&doc_id)
            && child.write_buf.len().saturating_add(chunk.len()) <= max_bytes
        {
            child.write_buf.push_str(&chunk);
            return contains_ascii_ci(&chunk, "</script")
                || contains_ascii_ci(&chunk, "</body>")
                || contains_ascii_ci(&chunk, "</html>");
        }
        false
    })?;
    if should_flush {
        flush_child_doc(vm, doc_id, false)?;
    }
    Ok(js_undef())
}

enum ChildScriptEntry {
    Inline(String),
    External(String),
}

fn collect_child_scripts(parsed: &crate::dom::SlabDom) -> Vec<ChildScriptEntry> {
    parsed
        .iter_slots()
        .filter(|s| {
            s.tag().is_some_and(|t| t.eq_ignore_ascii_case("script"))
                && s.attr("type").is_none_or(|t| {
                    let l = t.trim().to_ascii_lowercase();
                    l.is_empty() || l.contains("javascript") || l == "module"
                })
        })
        .filter_map(|s| match s.attr("src") {
            Some(src) => {
                let trimmed = src.trim();
                (!trimmed.is_empty()).then(|| ChildScriptEntry::External(trimmed.to_owned()))
            }
            None => {
                let text = parsed.text_content(s.slot_index);
                (!text.trim().is_empty()).then_some(ChildScriptEntry::Inline(text))
            }
        })
        .collect()
}

fn resolve_child_script_src(vm: &Vm, src: &str, max_bytes: usize) -> Option<String> {
    let trimmed = src.trim();
    let prefix = trimmed.get(..5)?;
    if prefix.eq_ignore_ascii_case("blob:") {
        let (bytes, _mime) = crate::js::blob::lookup_blob(vm, trimmed)?;
        if bytes.len() > max_bytes {
            return None;
        }
        return Some(String::from_utf8_lossy(&bytes).into_owned());
    }
    if prefix.eq_ignore_ascii_case("data:") {
        let resp = crate::js::fetch_api::decode_data_url(trimmed, max_bytes)?;
        return Some(String::from_utf8_lossy(&resp.body_bytes).into_owned());
    }
    None
}

fn flush_child_doc(vm: &mut Vm, doc_id: u32, is_closing: bool) -> EcmaResult<()> {
    let info = with_bridge(vm, |state| {
        let max_bytes = state.limits.max_string_bytes;
        let child = state.child_frames.get_mut(&doc_id)?;
        let html = if is_closing {
            std::mem::take(&mut child.write_buf)
        } else {
            child.write_buf.clone()
        };
        if html.is_empty() {
            return None;
        }
        let parsed = parse_html_chunked(&html);
        let scripts = collect_child_scripts(&parsed);
        let complete_count = if !is_closing && has_unclosed_script(&html) {
            scripts.len().saturating_sub(1)
        } else {
            scripts.len()
        };
        let generation = child.generation;
        if state.active_doc == Some(doc_id) {
            state.dom = parsed;
        } else {
            child.dom = parsed;
        }
        state.dom_mutated = true;
        Some((generation, max_bytes, scripts, complete_count))
    })?;
    let Some((generation, max_bytes, scripts, complete_count)) = info else {
        return Ok(());
    };
    let already_executed = get_vm_data::<ChildWindowStore>(vm)
        .and_then(|store| {
            store
                .executed_script_counts
                .get(&(doc_id, generation))
                .copied()
        })
        .unwrap_or(0);
    if complete_count <= already_executed {
        return Ok(());
    }
    if let Some(store) = get_vm_data_mut::<ChildWindowStore>(vm) {
        store
            .executed_script_counts
            .insert((doc_id, generation), complete_count);
    }
    let mut batch = Vec::new();
    for entry in scripts
        .into_iter()
        .take(complete_count)
        .skip(already_executed)
    {
        let source = match entry {
            ChildScriptEntry::Inline(code) => Some(code),
            ChildScriptEntry::External(src) => resolve_child_script_src(vm, &src, max_bytes),
        };
        if let Some(code) = source
            && !code.trim().is_empty()
        {
            batch.push(code);
        }
    }
    if !batch.is_empty() {
        eval_written_doc_scripts(vm, doc_id, generation, &batch);
    }
    Ok(())
}

fn eval_written_doc_scripts(vm: &mut Vm, doc_id: u32, generation: u32, scripts: &[String]) {
    if let Some(err_msg) = crate::js::iframe_isolated::eval_written_doc_scripts_isolated(
        vm, doc_id, generation, scripts,
    ) {
        report_child_script_error(vm, doc_id, generation, &err_msg);
    }
}

fn report_child_script_error(vm: &mut Vm, doc_id: u32, generation: u32, err_msg: &str) {
    let Ok(child_win) = get_or_create_child_window(vm, doc_id, generation) else {
        return;
    };
    let onerror_cb = get_prop(vm, child_win, "onerror")
        .ok()
        .filter(|&v| is_callable(v))
        .or_else(|| vm.get_global("onerror").filter(|&v| is_callable(v)));
    if let Some(cb) = onerror_cb {
        let Ok(msg) = js_str(vm, err_msg) else {
            return;
        };
        let Ok(empty) = js_str(vm, "") else {
            return;
        };
        let zero = js_num(0.0);
        let _ = vm.call_value(
            cb,
            JsValue::from_handle(child_win),
            &[msg, empty, zero, zero, msg],
        );
    }
}

/// Finalize a child iframe's `document.write()` buffer via `document.close()`.
pub(crate) fn child_doc_close(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let Some(doc_id) = read_doc_id(vm, this) else {
        return Ok(js_undef());
    };
    flush_child_doc(vm, doc_id, true)?;
    Ok(js_undef())
}

fn record_child_listener_for_key(
    vm: &mut Vm,
    key: (u32, u32),
    is_document: bool,
    event_type: String,
    callback: JsValue,
) {
    if let Some(store) = get_vm_data_mut::<ChildWindowStore>(vm) {
        store.listeners.entry(key).or_default().push(ChildListener {
            is_document,
            event_type,
            callback,
        });
    }
}

/// Record a lifecycle listener registered on a child iframe's `document` or `window`.
pub(crate) fn record_child_listener(
    vm: &mut Vm,
    iframe_slot: u32,
    is_document: bool,
    event_type: String,
    callback: JsValue,
) {
    let generation = with_bridge(vm, |st| {
        st.child_frames.get(&iframe_slot).map(|c| c.generation)
    });
    if let Ok(Some(frame_gen)) = generation {
        record_child_listener_for_key(
            vm,
            (iframe_slot, frame_gen),
            is_document,
            event_type,
            callback,
        );
    }
}

/// Evaluate JavaScript source scoped to the receiver child `window`.
pub(crate) fn child_window_eval(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = get_this_data::<ChildWindowHandle>(vm, this)
        .cloned()
        .ok_or_else(|| type_error("invalid child window"))?;
    let code = arg_str(vm, args, 0);
    eval_child_script_in_context(vm, handle.doc_id, handle.generation, &code)
}

/// Evaluate `source` scoped to child iframe `(iframe_slot, generation)`.
pub(crate) fn eval_child_script_in_context(
    vm: &mut Vm,
    iframe_slot: u32,
    generation: u32,
    source: &str,
) -> EcmaResult<JsValue> {
    let child_win = get_or_create_child_window(vm, iframe_slot, generation)?;
    let child_doc = get_or_create_child_document(vm, iframe_slot, generation)?;
    let child_loc = get_prop(vm, child_win, "location")?;
    let prev_doc_id = with_bridge(vm, |state| {
        ensure_child_frame_doc(state, iframe_slot, generation);
        swap_active_doc(state, Some(iframe_slot))
    })?;
    let prev_doc = vm.get_global("document");
    let prev_loc = vm.get_global("location");
    let prev_win = vm.get_global("window");
    let prev_self = vm.get_global("self");
    vm.set_global("document", JsValue::from_handle(child_doc));
    vm.set_global("location", child_loc);
    vm.set_global("window", JsValue::from_handle(child_win));
    vm.set_global("self", JsValue::from_handle(child_win));
    let result = vm.eval_source(source);
    if let Some(prev) = prev_doc {
        vm.set_global("document", prev);
    }
    if let Some(prev) = prev_loc {
        vm.set_global("location", prev);
    }
    if let Some(prev) = prev_win {
        vm.set_global("window", prev);
    }
    if let Some(prev) = prev_self {
        vm.set_global("self", prev);
    }
    let _ = with_bridge(vm, |state| {
        let _ = swap_active_doc(state, prev_doc_id);
    });
    result
}

/// Evaluate an ES module scoped to child iframe `(iframe_slot, generation)`.
///
/// Temporarily points `active_doc`, `globalThis.document`, `globalThis.location`,
/// `globalThis.window`, and `globalThis.self` at the child iframe's browsing context
/// and restores them unconditionally afterward.
#[allow(clippy::too_many_arguments)]
pub(crate) fn eval_child_module_in_context(
    vm: &mut Vm,
    iframe_slot: u32,
    generation: u32,
    entry_url: &str,
    source: &str,
    loader: Option<&Rc<ImportMapModuleLoader>>,
    shared: &Rc<RefCell<DomBridgeState>>,
    watchdog: Option<&WatchdogTimer>,
) -> Result<(), CoreEngineError> {
    let child_win = get_or_create_child_window(vm, iframe_slot, generation)
        .map_err(|e| CoreEngineError::Script(e.to_string()))?;
    let child_doc = get_or_create_child_document(vm, iframe_slot, generation)
        .map_err(|e| CoreEngineError::Script(e.to_string()))?;
    let child_loc =
        get_prop(vm, child_win, "location").map_err(|e| CoreEngineError::Script(e.to_string()))?;
    let prev_doc_id = with_bridge(vm, |state| {
        ensure_child_frame_doc(state, iframe_slot, generation);
        swap_active_doc(state, Some(iframe_slot))
    })
    .map_err(|e| CoreEngineError::Script(e.to_string()))?;
    let prev_doc = vm.get_global("document");
    let prev_loc = vm.get_global("location");
    let prev_win = vm.get_global("window");
    let prev_self = vm.get_global("self");
    vm.set_global("document", JsValue::from_handle(child_doc));
    vm.set_global("location", child_loc);
    vm.set_global("window", JsValue::from_handle(child_win));
    vm.set_global("self", JsValue::from_handle(child_win));
    let result =
        evaluate_module_source_with_loader(source, Some(entry_url), loader, shared, vm, watchdog);
    if let Some(prev) = prev_doc {
        vm.set_global("document", prev);
    }
    if let Some(prev) = prev_loc {
        vm.set_global("location", prev);
    }
    if let Some(prev) = prev_win {
        vm.set_global("window", prev);
    }
    if let Some(prev) = prev_self {
        vm.set_global("self", prev);
    }
    let _ = with_bridge(vm, |state| {
        let _ = swap_active_doc(state, prev_doc_id);
    });
    result
}

/// Dispatch child `DOMContentLoaded` + child `window` `load`, then parent `<iframe>` `onload`.
pub(crate) fn dispatch_iframe_lifecycle_and_load(
    vm: &mut Vm,
    iframe_slot: u32,
    generation: u32,
) -> EcmaResult<()> {
    let child_win = get_or_create_child_window(vm, iframe_slot, generation)?;
    let child_doc = get_or_create_child_document(vm, iframe_slot, generation)?;

    let (doc_dcl, win_load): (Vec<JsValue>, Vec<JsValue>) = get_vm_data::<ChildWindowStore>(vm)
        .map(|store| {
            let Some(entries) = store.listeners.get(&(iframe_slot, generation)) else {
                return (Vec::new(), Vec::new());
            };
            let mut d = Vec::new();
            let mut w = Vec::new();
            for entry in entries {
                if entry.is_document && entry.event_type == "domcontentloaded" {
                    d.push(entry.callback);
                } else if !entry.is_document && entry.event_type == "load" {
                    w.push(entry.callback);
                }
            }
            (d, w)
        })
        .unwrap_or_default();

    let prev_doc = with_bridge(vm, |state| swap_active_doc(state, Some(iframe_slot)))?;
    let child_doc_val = JsValue::from_handle(child_doc);
    let dcl_ev = make_simple_event(vm, "DOMContentLoaded", child_doc_val)?;
    for cb in doc_dcl {
        let _ = vm.call_value(cb, child_doc_val, &[dcl_ev])?;
    }

    let child_win_val = JsValue::from_handle(child_win);
    let load_ev = make_simple_event(vm, "load", child_win_val)?;
    for cb in win_load {
        let _ = vm.call_value(cb, child_win_val, &[load_ev])?;
    }
    let _ = with_bridge(vm, |state| {
        let _ = swap_active_doc(state, prev_doc);
    });
    fire_parent_iframe_onload(vm, iframe_slot, generation)
}

fn fire_parent_iframe_onload(vm: &mut Vm, doc_id: u32, generation: u32) -> EcmaResult<()> {
    let (parent_doc_id, iframe_slot) = lookup_frame_origin(vm, doc_id);
    let parent_handle = ElementHandle {
        slot: iframe_slot,
        generation,
        doc_id: parent_doc_id,
    };
    let iframe_obj = make_element_object(parent_handle.clone(), vm)?;
    let iframe_val = JsValue::from_handle(iframe_obj);
    let inline_onload = with_bridge(vm, |state| {
        let prev = swap_active_doc(state, parent_doc_id);
        let out = state
            .dom
            .get_checked(iframe_slot, generation)
            .and_then(|node| node.attr("onload"))
            .map(str::to_owned)
            .filter(|s| !s.trim().is_empty());
        let _ = swap_active_doc(state, prev);
        out
    })?;
    if let Some(src) = inline_onload {
        let _ = vm.eval_source(&src)?;
    }
    let prop_handler = get_vm_data::<ChildWindowStore>(vm).and_then(|store| {
        store
            .onload_handlers
            .get(&doc_id)
            .filter(|(g, _)| *g == generation)
            .map(|(_, cb)| *cb)
    });
    if let Some(cb) = prop_handler {
        let ev = make_simple_event(vm, "load", iframe_val)?;
        let _ = vm.call_value(cb, iframe_val, &[ev])?;
    }
    let _ = dispatch_event_on_handle(parent_handle, "load", vm)?;
    Ok(())
}

/// Target browsing context attached to a cross-frame `parent` / `top` proxy handler.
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

/// Wrap a parent or top `window` object in a `Proxy` that switches `active_doc` and
/// window globals to the target browsing context while calling methods retrieved from it.
pub(crate) fn wrap_frame_window_proxy(
    vm: &mut Vm,
    target_win: Handle,
    target_doc_id: Option<u32>,
) -> EcmaResult<JsValue> {
    let data = FrameProxyTarget {
        target_doc_id,
        target_win,
    };
    let handler = install_host_data_object(vm, vm.object_proto(), data)?;
    define_method(vm, handler, "get", Box::new(frame_proxy_get))?;
    define_method(vm, handler, "set", Box::new(frame_proxy_set))?;
    let proxy = vm.heap.alloc(HeapObject::Proxy(JsProxy {
        target: JsValue::from_handle(target_win),
        handler: JsValue::from_handle(handler),
        revoked: false,
    }))?;
    Ok(JsValue::from_handle(proxy))
}

fn frame_proxy_get(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(data) = get_this_data::<FrameProxyTarget>(vm, this).copied() else {
        return Ok(js_undef());
    };
    let target = arg(args, 0);
    let key = arg_str(vm, args, 1);
    let val = vm.get_property(target, &key)?;
    if !is_callable(val) {
        return Ok(val);
    }
    let fn_handler = install_host_data_object(vm, vm.object_proto(), data)?;
    define_method(vm, fn_handler, "apply", Box::new(frame_proxy_fn_apply))?;
    let wrapped = vm.heap.alloc(HeapObject::Proxy(JsProxy {
        target: val,
        handler: JsValue::from_handle(fn_handler),
        revoked: false,
    }))?;
    Ok(JsValue::from_handle(wrapped))
}

fn frame_proxy_set(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = arg(args, 0);
    let key = arg_str(vm, args, 1);
    let val = arg(args, 2);
    vm.set_property(target, &key, val)?;
    Ok(js_bool(true))
}

fn frame_proxy_fn_apply(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let data = get_this_data::<FrameProxyTarget>(vm, this)
        .copied()
        .ok_or_else(|| type_error("invalid frame proxy target"))?;
    let callee = arg(args, 0);
    let raw_this = arg(args, 1);
    let effective_this = if raw_this
        .as_handle()
        .is_some_and(|h| h.kind() == HeapKind::Proxy)
    {
        JsValue::from_handle(data.target_win)
    } else {
        raw_this
    };
    let call_args: Vec<JsValue> = match arg(args, 2).as_handle() {
        Some(arr_h) => match vm.heap.get(arr_h) {
            Some(HeapObject::Array(items)) => items.clone(),
            _ => Vec::new(),
        },
        None => Vec::new(),
    };
    let target_doc = get_prop(vm, data.target_win, "document")?;
    let target_loc = get_prop(vm, data.target_win, "location")?;
    let prev_doc_id = with_bridge(vm, |state| swap_active_doc(state, data.target_doc_id))?;
    let prev_doc = vm.get_global("document");
    let prev_loc = vm.get_global("location");
    let prev_win = vm.get_global("window");
    let prev_self = vm.get_global("self");
    vm.set_global("document", target_doc);
    vm.set_global("location", target_loc);
    vm.set_global("window", JsValue::from_handle(data.target_win));
    vm.set_global("self", JsValue::from_handle(data.target_win));
    let res = vm.call_value(callee, effective_this, &call_args);
    if let Some(prev) = prev_doc {
        vm.set_global("document", prev);
    }
    if let Some(prev) = prev_loc {
        vm.set_global("location", prev);
    }
    if let Some(prev) = prev_win {
        vm.set_global("window", prev);
    }
    if let Some(prev) = prev_self {
        vm.set_global("self", prev);
    }
    let _ = with_bridge(vm, |state| {
        let _ = swap_active_doc(state, prev_doc_id);
    });
    res
}
