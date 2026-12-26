//! Same-origin `<iframe>` lifecycle: `document.open`/`write`/`close`, child script
//! evaluation, lifecycle listener dispatch, and parent `onload` firing.

use ecmar::value::HeapKind;
use ecmar::{EcmaResult, JsValue, Vm};

use std::cell::RefCell;
use std::rc::Rc;

use crate::dom::parse_html_chunked;
use crate::error::CoreEngineError;
use crate::js::backend::WatchdogTimer;
use crate::js::dom_bridge::{DomBridgeState, with_bridge};
use crate::js::ecmar_rt::{
    alloc_object, arg, arg_str, define_readonly_prop, get_prop, get_this_data, js_bool, js_num,
    js_str, js_undef, type_error,
};
use crate::js::element::{ElementHandle, make_element_object};
use crate::js::events::dispatch_event_on_handle;
use crate::js::gc_roots::{push_gc_root, push_gc_roots, restore_gc_roots, save_gc_roots};
use crate::js::iframe::{
    ABOUT_BLANK_HTML, ChildListener, ChildWindowHandle, child_window_store, child_window_store_mut,
    get_or_create_child_window, lookup_frame_origin, read_doc_id, swap_active_doc,
};
use crate::js::iframe_globals::{
    enter_child_frame_globals, record_added_child_globals, record_decl_globals,
    snapshot_global_names, sync_window_globals_to_child,
};
pub(crate) use crate::js::iframe_globals::{restore_window_globals, swap_window_globals};
use crate::js::iframe_nav::extract_top_level_decls;
use crate::js::modules::{
    ImportMapModuleLoader, evaluate_module_source_with_loader, scope_iframe_module_url,
};

pub(crate) fn is_callable(val: JsValue) -> bool {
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
    if callback.is_nullish() {
        return Ok(js_undef());
    }
    if !crate::js::events::is_valid_listener(callback) {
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
    if let Some(store) = child_window_store_mut(vm)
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
    let callbacks: Vec<JsValue> = child_window_store(vm)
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
        crate::js::events::invoke_event_listener_in_doc(vm, Some(key.0), cb, this, event_val)?;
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
    let (parent_doc_id, iframe_slot) = lookup_frame_origin(vm, doc_id);
    let generation = with_bridge(vm, |state| {
        let parent_url = state
            .document_base_url_for(parent_doc_id)
            .map(str::to_owned);
        let (sandbox_attr, slot_gen) = {
            let prev = swap_active_doc(state, parent_doc_id);
            let node = state.dom.get(iframe_slot);
            let sb = node.and_then(|n| n.attr("sandbox")).map(str::to_owned);
            let g = node.map_or(0, |n| n.generation);
            let _ = swap_active_doc(state, prev);
            (sb, g)
        };
        let (opaque_origin, allow_scripts) =
            crate::js::iframe::parse_iframe_sandbox_flags(sandbox_attr.as_deref());
        let _ = crate::js::iframe::ensure_child_frame_doc(state, doc_id, slot_gen);
        let child = state.child_frames.get_mut(&doc_id)?;
        child.write_buf.clear();
        child.loaded = false;
        child.opaque_origin = opaque_origin;
        child.allow_scripts = allow_scripts;
        child.inherited_origin_url = parent_url;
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
        && let Some(store) = child_window_store_mut(vm)
    {
        store.executed_script_counts.remove(&(doc_id, frame_gen));
    }
    Ok(this)
}

fn child_doc_write_inner(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
    trailing_newline: bool,
) -> EcmaResult<JsValue> {
    let Some(doc_id) = read_doc_id(vm, this) else {
        return Ok(js_undef());
    };
    let mut chunk = String::new();
    for &arg_val in args {
        chunk.push_str(&vm.format_value(arg_val));
    }
    if trailing_newline {
        chunk.push('\n');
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

/// Append HTML markup to a child iframe's document via `document.write()`.
pub(crate) fn child_doc_write(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    child_doc_write_inner(vm, this, args, false)
}

/// Append HTML markup and a trailing newline to a child iframe's document via `document.writeln()`.
pub(crate) fn child_doc_writeln(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    child_doc_write_inner(vm, this, args, true)
}

pub(crate) enum ChildScriptEntry {
    Inline(String),
    External(String),
}

pub(crate) fn collect_child_scripts(parsed: &crate::dom::SlabDom) -> Vec<ChildScriptEntry> {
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
                if trimmed
                    .get(..5)
                    .is_some_and(|p| p.eq_ignore_ascii_case("data:"))
                    && let Some(code) = crate::js::data_url::decode_data_url_script(trimmed)
                {
                    (!code.trim().is_empty()).then_some(ChildScriptEntry::Inline(code))
                } else {
                    (!trimmed.is_empty()).then(|| ChildScriptEntry::External(trimmed.to_owned()))
                }
            }
            None => {
                let text = parsed.text_content(s.slot_index);
                (!text.trim().is_empty()).then_some(ChildScriptEntry::Inline(text))
            }
        })
        .collect()
}

pub(crate) fn resolve_child_script_src(vm: &Vm, src: &str, max_bytes: usize) -> Option<String> {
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
    let already_executed = child_window_store(vm)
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
    if let Some(store) = child_window_store_mut(vm) {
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
            ChildScriptEntry::External(src) => {
                let resolved = resolve_child_script_src(vm, &src, max_bytes);
                let is_inline_scheme = src.get(..5).is_some_and(|p| {
                    p.eq_ignore_ascii_case("blob:") || p.eq_ignore_ascii_case("data:")
                });
                if resolved.is_none() && is_inline_scheme {
                    report_child_script_error(
                        vm,
                        doc_id,
                        generation,
                        &format!("Failed to resolve script src: {src}"),
                    );
                }
                resolved
            }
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
    let allow_scripts = with_bridge(vm, |state| {
        state
            .child_frames
            .get(&doc_id)
            .is_none_or(|c| c.allow_scripts)
    })
    .unwrap_or(true);
    if !allow_scripts {
        return;
    }
    for src in scripts {
        if let Err(err) = eval_child_script_in_context(vm, doc_id, generation, src) {
            report_child_script_error(vm, doc_id, generation, &err.to_string());
        }
    }
}

pub(crate) fn report_child_script_error(vm: &mut Vm, doc_id: u32, generation: u32, err_msg: &str) {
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
        let _ = call_in_doc(
            vm,
            Some(doc_id),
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
    if let Some(store) = child_window_store_mut(vm) {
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

/// Return the currently active child-frame document id, or `None` for the top document.
pub(crate) fn active_doc_id(vm: &Vm) -> Option<u32> {
    with_bridge(vm, |s| s.active_doc).ok().flatten()
}

/// Invoke `callback(this, args)` inside `doc_id`'s browsing context.
///
/// Returns `Ok(None)` without calling `callback` when `doc_id` refers to a detached frame.
pub(crate) fn call_in_doc(
    vm: &mut Vm,
    doc_id: Option<u32>,
    callback: JsValue,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<Option<JsValue>> {
    with_child_frame_globals(vm, doc_id, |vm| vm.call_value(callback, this, args))
}

/// Drain unhandled promise rejections from `vm` and dispatch `unhandledrejection`
/// events on `window` inside `doc_id`.
pub(crate) fn drain_unhandled_rejections(vm: &mut Vm, doc_id: Option<u32>) {
    let reasons = vm.take_unhandled_rejections();
    if reasons.is_empty() {
        return;
    }
    let _ = with_bridge(vm, |s| s.record_unhandled_rejections(doc_id, &reasons));
    let _ = with_child_frame_globals(vm, doc_id, |vm| {
        for reason_str in reasons {
            let ev = alloc_object(vm)?;
            let ev_type = js_str(vm, "unhandledrejection")?;
            let reason_val = js_str(vm, &reason_str)?;
            let win_val = vm.get_global("window").unwrap_or_else(js_undef);
            define_readonly_prop(vm, ev, "type", ev_type)?;
            define_readonly_prop(vm, ev, "target", win_val)?;
            define_readonly_prop(vm, ev, "reason", reason_val)?;
            define_readonly_prop(vm, ev, "promise", js_undef())?;
            crate::js::ecmar_rt::set_prop(vm, ev, "defaultPrevented", js_bool(false))?;
            let ev_ref = ev;
            crate::js::ecmar_rt::define_method(
                vm,
                ev,
                "preventDefault",
                Box::new(move |vm, _this, _args| {
                    let _ = crate::js::ecmar_rt::set_prop(
                        vm,
                        ev_ref,
                        "defaultPrevented",
                        js_bool(true),
                    );
                    Ok(js_undef())
                }),
            )?;
            let ev_val = JsValue::from_handle(ev);
            let _ = dispatch_window_event_for_doc(vm, doc_id, "unhandledrejection", ev_val);
        }
        Ok(())
    });
}

/// Dispatch an explicit event object to `window` listeners for `doc_id` (both
/// child-frame listeners and top-level lifecycle listeners) plus `window.on<event>`.
pub(crate) fn dispatch_window_event_for_doc(
    vm: &mut Vm,
    doc_id: Option<u32>,
    event_type: &str,
    event_val: JsValue,
) -> EcmaResult<()> {
    let normalized = event_type.to_ascii_lowercase();
    if let Some(id) = doc_id {
        let Some(frame_gen) = with_bridge(vm, |st| st.child_frames.get(&id).map(|c| c.generation))?
        else {
            return Ok(());
        };
        let child_win = get_or_create_child_window(vm, id, frame_gen)?;
        let win_val = JsValue::from_handle(child_win);
        let on_prop = format!("on{normalized}");
        if let Ok(handler) = get_prop(vm, child_win, &on_prop)
            && is_callable(handler)
        {
            let _ = call_in_doc(vm, Some(id), handler, win_val, &[event_val]);
        }
        let listeners: Vec<JsValue> = child_window_store(vm)
            .and_then(|store| {
                store.listeners.get(&(id, frame_gen)).map(|list| {
                    list.iter()
                        .filter(|e| !e.is_document && e.event_type == normalized)
                        .map(|e| e.callback)
                        .collect()
                })
            })
            .unwrap_or_default();
        for cb in listeners {
            let _ = call_in_doc(vm, Some(id), cb, win_val, &[event_val]);
        }
        return Ok(());
    }
    crate::js::dom_bridge::dispatch_window_event_obj(vm, event_type, event_val)
}

/// Run `f` with `target_doc_id`'s child-frame globals swapped in when it differs
/// from the active document, restoring the previous globals unconditionally afterward.
///
/// Returns `Ok(None)` without invoking `f` if `target_doc_id` refers to a detached frame.
pub(crate) fn with_child_frame_globals<T>(
    vm: &mut Vm,
    target_doc_id: Option<u32>,
    f: impl FnOnce(&mut Vm) -> EcmaResult<T>,
) -> EcmaResult<Option<T>> {
    let Some(doc_id) = target_doc_id else {
        let res = f(vm);
        let _ = vm.drain_microtasks();
        return res.map(Some);
    };
    if with_bridge(vm, |s| s.active_doc)? == Some(doc_id) {
        return f(vm).map(Some);
    }
    let Some(frame_gen) = with_bridge(vm, |s| s.child_frames.get(&doc_id).map(|c| c.generation))?
    else {
        return Ok(None);
    };
    let _ = vm.drain_microtasks();
    let (_, _, saved) = enter_child_frame_globals(vm, doc_id, frame_gen)?;
    let res = f(vm);
    sync_window_globals_to_child(vm, &saved);
    let _ = vm.drain_microtasks();
    restore_window_globals(vm, saved);
    res.map(Some)
}

/// Evaluate `source` scoped to child iframe `(iframe_slot, generation)`.
pub(crate) fn eval_child_script_in_context(
    vm: &mut Vm,
    iframe_slot: u32,
    generation: u32,
    source: &str,
) -> EcmaResult<JsValue> {
    let decl_names = extract_top_level_decls(source);
    let (child_win, _, mut saved) = enter_child_frame_globals(vm, iframe_slot, generation)?;
    let globals_before = snapshot_global_names(vm);
    record_decl_globals(vm, &mut saved, &decl_names);
    let result = vm.eval_source(source);
    record_added_child_globals(vm, iframe_slot, child_win, &globals_before);
    sync_window_globals_to_child(vm, &saved);
    let _ = vm.drain_microtasks();
    drain_unhandled_rejections(vm, Some(iframe_slot));
    restore_window_globals(vm, saved);
    result
}

/// Evaluate an ES module scoped to child iframe `(iframe_slot, generation)`.
///
/// Temporarily points `active_doc`, `globalThis.document`, `globalThis.location`,
/// `globalThis.window`, `globalThis.self`, and `globalThis` at the child iframe's
/// browsing context and restores them unconditionally afterward.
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
    let (_, _, saved) = enter_child_frame_globals(vm, iframe_slot, generation)
        .map_err(|e| CoreEngineError::Script(e.to_string()))?;
    let scoped_entry = scope_iframe_module_url(iframe_slot, generation, entry_url);
    let result = evaluate_module_source_with_loader(
        source,
        Some(&scoped_entry),
        loader,
        shared,
        vm,
        watchdog,
    );
    let _ = vm.drain_microtasks();
    restore_window_globals(vm, saved);
    result
}

/// Dispatch child `DOMContentLoaded` + child `window` `load`, then parent `<iframe>` `onload`.
pub(crate) fn dispatch_iframe_lifecycle_and_load(
    vm: &mut Vm,
    iframe_slot: u32,
    generation: u32,
) -> EcmaResult<()> {
    let (doc_dcl, win_load): (Vec<JsValue>, Vec<JsValue>) = child_window_store(vm)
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

    let mark = save_gc_roots(vm);
    push_gc_roots(vm, &doc_dcl);
    push_gc_roots(vm, &win_load);
    let (child_win, child_doc, saved) = match enter_child_frame_globals(vm, iframe_slot, generation)
    {
        Ok(triple) => triple,
        Err(err) => {
            restore_gc_roots(vm, mark);
            return Err(err);
        }
    };
    let child_doc_val = JsValue::from_handle(child_doc);
    let child_win_val = JsValue::from_handle(child_win);
    push_gc_roots(vm, &[child_doc_val, child_win_val]);
    let res = (|| -> EcmaResult<()> {
        let dcl_ev = make_simple_event(vm, "DOMContentLoaded", child_doc_val)?;
        for cb in doc_dcl {
            let _ = vm.call_value(cb, child_doc_val, &[dcl_ev])?;
        }
        let load_ev = make_simple_event(vm, "load", child_win_val)?;
        let child_onload = get_prop(vm, child_win, "onload")
            .ok()
            .filter(|&val| is_callable(val));
        if let Some(cb) = child_onload {
            let _ = vm.call_value(cb, child_win_val, &[load_ev])?;
        } else {
            let body_onload = with_bridge(vm, |state| {
                state
                    .child_frames
                    .get(&iframe_slot)
                    .filter(|c| c.generation == generation)
                    .and_then(|c| {
                        c.dom.iter_slots().find(|slot| {
                            slot.tag().is_some_and(|t| {
                                t.eq_ignore_ascii_case("body") || t.eq_ignore_ascii_case("frameset")
                            })
                        })
                    })
                    .and_then(|node| node.attr("onload"))
                    .map(str::to_owned)
                    .filter(|src| !src.trim().is_empty())
            })?;
            if let Some(src) = body_onload {
                let _ = vm.eval_source(&src)?;
            }
        }
        for cb in win_load {
            let _ = vm.call_value(cb, child_win_val, &[load_ev])?;
        }
        Ok(())
    })();
    let _ = vm.drain_microtasks();
    restore_window_globals(vm, saved);
    restore_gc_roots(vm, mark);
    res?;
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
    let mark = save_gc_roots(vm);
    push_gc_root(vm, iframe_val);
    let res = (|| -> EcmaResult<()> {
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
        let prop_handler = child_window_store(vm).and_then(|store| {
            store
                .onload_handlers
                .get(&doc_id)
                .or_else(|| store.onload_handlers.get(&iframe_slot))
                .filter(|(g, _)| *g == generation)
                .map(|(_, cb)| *cb)
        });
        if let Some(cb) = prop_handler {
            push_gc_root(vm, cb);
            let ev = make_simple_event(vm, "load", iframe_val)?;
            let _ = vm.call_value(cb, iframe_val, &[ev])?;
        }
        let _ = dispatch_event_on_handle(parent_handle, "load", vm)?;
        Ok(())
    })();
    restore_gc_roots(vm, mark);
    res
}
