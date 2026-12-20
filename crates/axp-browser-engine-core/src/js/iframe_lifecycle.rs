//! Same-origin `<iframe>` lifecycle: `document.open`/`write`/`close`, child script
//! evaluation, lifecycle listener dispatch, and parent `onload` firing.

use std::cell::RefCell;
use std::rc::Rc;

use boa_engine::object::ObjectInitializer;
use boa_engine::property::Attribute;
use boa_engine::{
    Context, JsArgs, JsNativeError, JsObject, JsResult, JsString, JsValue, Source, js_string,
};

use crate::dom::parse_html_chunked;
use crate::error::CoreEngineError;
use crate::js::backend::WatchdogTimer;
use crate::js::dom_bridge::{DomBridgeState, with_bridge};
use crate::js::element::{ElementHandle, make_element_object};
use crate::js::events::dispatch_event_on_handle;
use crate::js::iframe::{
    ABOUT_BLANK_HTML, ChildListener, ChildWindowHandle, ChildWindowStore, ensure_child_frame_doc,
    get_or_create_child_document, get_or_create_child_window, read_doc_id, swap_active_doc,
};
use crate::js::modules::{ImportMapModuleLoader, evaluate_module_source_with_loader};

fn require_child_window_key(this: &JsValue) -> JsResult<(u32, u32)> {
    this.as_object()
        .and_then(|o| {
            o.downcast_ref::<ChildWindowHandle>()
                .map(|h| (h.iframe_slot, h.generation))
        })
        .ok_or_else(|| {
            JsNativeError::typ()
                .with_message("invalid child window")
                .into()
        })
}

pub(crate) fn child_window_add_event_listener(
    this: &JsValue,
    args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let (slot, generation) = require_child_window_key(this)?;
    let event_type = args
        .get_or_undefined(0)
        .to_string(ctx)?
        .to_std_string_escaped()
        .to_ascii_lowercase();
    let callback = args
        .get_or_undefined(1)
        .as_object()
        .filter(|o| o.is_callable())
        .ok_or_else(|| {
            JsNativeError::typ().with_message("addEventListener requires a callable listener")
        })?;
    record_child_listener_for_key(ctx, (slot, generation), false, event_type, callback);
    Ok(JsValue::undefined())
}

fn make_simple_event(context: &mut Context, kind: &str, target: &JsValue) -> JsValue {
    let attrs = Attribute::READONLY | Attribute::ENUMERABLE;
    ObjectInitializer::new(context)
        .property(js_string!("type"), JsString::from(kind), attrs)
        .property(js_string!("target"), target.clone(), attrs)
        .build()
        .into()
}

pub(crate) fn child_window_remove_event_listener(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let key = require_child_window_key(this)?;
    let event_type = args
        .get_or_undefined(0)
        .to_string(context)?
        .to_std_string_escaped()
        .to_ascii_lowercase();
    let Some(callback) = args.get_or_undefined(1).as_object() else {
        return Ok(JsValue::undefined());
    };
    if let Some(store) = context.get_data::<ChildWindowStore>()
        && let Ok(mut map) = store.listeners.try_borrow_mut()
        && let Some(entries) = map.get_mut(&key)
        && let Some(pos) = entries
            .iter()
            .position(|e| !e.is_document && e.event_type == event_type && e.callback == callback)
    {
        entries.remove(pos);
    }
    Ok(JsValue::undefined())
}

pub(crate) fn child_window_dispatch_event(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let key = require_child_window_key(this)?;
    let event_val = args.get_or_undefined(0).clone();
    let event_obj = event_val
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("dispatchEvent requires an Event"))?;
    let event_type = event_obj
        .get(js_string!("type"), context)?
        .to_string(context)?
        .to_std_string_escaped()
        .to_ascii_lowercase();
    let callbacks: Vec<JsObject> = context
        .get_data::<ChildWindowStore>()
        .and_then(|store| store.listeners.try_borrow().ok())
        .and_then(|map| {
            map.get(&key).map(|list| {
                list.iter()
                    .filter(|e| !e.is_document && e.event_type == event_type)
                    .map(|e| e.callback.clone())
                    .collect()
            })
        })
        .unwrap_or_default();
    for cb in callbacks {
        cb.call(this, std::slice::from_ref(&event_val), context)?;
    }
    let prevented = event_obj
        .get(js_string!("defaultPrevented"), context)
        .is_ok_and(|v| v.to_boolean());
    Ok(JsValue::from(!prevented))
}

pub(crate) fn child_doc_open(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let Some(doc_id) = read_doc_id(this) else {
        return Ok(this.clone());
    };
    with_bridge(context, |state| {
        if let Some(child) = state.child_frames.get_mut(&doc_id) {
            child.write_buf.clear();
            let empty = parse_html_chunked(ABOUT_BLANK_HTML);
            if state.active_doc == Some(doc_id) {
                state.dom = empty;
            } else {
                child.dom = empty;
            }
            state.dom_mutated = true;
        }
    })?;
    Ok(this.clone())
}

pub(crate) fn child_doc_write(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let Some(doc_id) = read_doc_id(this) else {
        return Ok(JsValue::undefined());
    };
    let mut chunk = String::new();
    for arg in args {
        chunk.push_str(&arg.to_string(context)?.to_std_string_escaped());
    }
    let max_bytes = with_bridge(context, |state| state.limits.max_string_bytes)?;
    with_bridge(context, |state| {
        if let Some(child) = state.child_frames.get_mut(&doc_id)
            && child.write_buf.len().saturating_add(chunk.len()) <= max_bytes
        {
            child.write_buf.push_str(&chunk);
        }
    })?;
    Ok(JsValue::undefined())
}

enum ChildScriptEntry {
    Inline(String),
    External(String),
}

fn resolve_child_script_src(context: &Context, src: &str, max_bytes: usize) -> Option<String> {
    let trimmed = src.trim();
    let prefix = trimmed.get(..5)?;
    if prefix.eq_ignore_ascii_case("blob:") {
        let (bytes, _mime) = crate::js::blob::lookup_blob(context, trimmed)?;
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

pub(crate) fn child_doc_close(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let Some(doc_id) = read_doc_id(this) else {
        return Ok(JsValue::undefined());
    };
    let info = with_bridge(context, |state| {
        let max_bytes = state.limits.max_string_bytes;
        let child = state.child_frames.get_mut(&doc_id)?;
        let html = std::mem::take(&mut child.write_buf);
        let parsed = parse_html_chunked(&html);
        let scripts: Vec<ChildScriptEntry> = parsed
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
            .collect();
        let generation = child.generation;
        if state.active_doc == Some(doc_id) {
            state.dom = parsed;
        } else {
            child.dom = parsed;
        }
        state.dom_mutated = true;
        Some((generation, max_bytes, scripts))
    })?;
    if let Some((generation, max_bytes, scripts)) = info {
        for entry in scripts {
            let source = match entry {
                ChildScriptEntry::Inline(code) => Some(code),
                ChildScriptEntry::External(src) => {
                    resolve_child_script_src(context, &src, max_bytes)
                }
            };
            if let Some(code) = source
                && !code.trim().is_empty()
            {
                let _ = eval_child_script_in_context(context, doc_id, generation, &code);
            }
        }
    }
    Ok(JsValue::undefined())
}

fn record_child_listener_for_key(
    context: &Context,
    key: (u32, u32),
    is_document: bool,
    event_type: String,
    callback: JsObject,
) {
    if let Some(store) = context.get_data::<ChildWindowStore>()
        && let Ok(mut map) = store.listeners.try_borrow_mut()
    {
        map.entry(key).or_default().push(ChildListener {
            is_document,
            event_type,
            callback,
        });
    }
}

/// Record a lifecycle listener registered on a child iframe's `document` or `window`.
pub(crate) fn record_child_listener(
    context: &Context,
    iframe_slot: u32,
    is_document: bool,
    event_type: String,
    callback: JsObject,
) {
    let generation = with_bridge(context, |st| {
        st.child_frames.get(&iframe_slot).map(|c| c.generation)
    });
    if let Ok(Some(frame_gen)) = generation {
        record_child_listener_for_key(
            context,
            (iframe_slot, frame_gen),
            is_document,
            event_type,
            callback,
        );
    }
}

pub(crate) fn child_window_eval(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let handle = this
        .as_object()
        .and_then(|o| o.downcast_ref::<ChildWindowHandle>().map(|h| h.clone()))
        .ok_or_else(|| JsNativeError::typ().with_message("invalid child window"))?;
    let code = args
        .get_or_undefined(0)
        .to_string(context)?
        .to_std_string_escaped();
    eval_child_script_in_context(context, handle.iframe_slot, handle.generation, &code)
}

/// Evaluate `source` scoped to child iframe `(iframe_slot, generation)`.
pub(crate) fn eval_child_script_in_context(
    context: &mut Context,
    iframe_slot: u32,
    generation: u32,
    source: &str,
) -> JsResult<JsValue> {
    let child_win = get_or_create_child_window(context, iframe_slot, generation)?;
    let prev_doc = with_bridge(context, |state| {
        ensure_child_frame_doc(state, iframe_slot, generation);
        swap_active_doc(state, Some(iframe_slot))
    })?;
    let global = context.global_object();
    let slot_key = js_string!("__axp_child_win");
    let prev_win = global.get(slot_key.clone(), context).ok();
    global.set(slot_key.clone(), child_win, false, context)?;
    let wrapped = format!("with (globalThis.__axp_child_win) {{\n{source}\n}}");
    let result = context.eval(Source::from_bytes(wrapped.as_str()));
    if let Some(prev) = prev_win {
        let _ = global.set(slot_key, prev, false, context);
    }
    let _ = with_bridge(context, |state| {
        let _ = swap_active_doc(state, prev_doc);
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
    context: &mut Context,
    iframe_slot: u32,
    generation: u32,
    entry_url: &str,
    source: &str,
    loader: Option<&Rc<ImportMapModuleLoader>>,
    shared: &Rc<RefCell<DomBridgeState>>,
    watchdog: Option<&WatchdogTimer>,
) -> Result<(), CoreEngineError> {
    let child_win = get_or_create_child_window(context, iframe_slot, generation)
        .map_err(|e| CoreEngineError::Script(e.to_string()))?;
    let child_doc = get_or_create_child_document(context, iframe_slot, generation)
        .map_err(|e| CoreEngineError::Script(e.to_string()))?;
    let child_loc = child_win
        .get(js_string!("location"), context)
        .map_err(|e| CoreEngineError::Script(e.to_string()))?;
    let prev_doc_id = with_bridge(context, |state| {
        ensure_child_frame_doc(state, iframe_slot, generation);
        swap_active_doc(state, Some(iframe_slot))
    })
    .map_err(|e| CoreEngineError::Script(e.to_string()))?;
    let global = context.global_object();
    let doc_key = js_string!("document");
    let loc_key = js_string!("location");
    let win_key = js_string!("window");
    let self_key = js_string!("self");
    let prev_doc = global.get(doc_key.clone(), context).ok();
    let prev_loc = global.get(loc_key.clone(), context).ok();
    let prev_win = global.get(win_key.clone(), context).ok();
    let prev_self = global.get(self_key.clone(), context).ok();
    let _ = global.set(doc_key.clone(), child_doc, false, context);
    let _ = global.set(loc_key.clone(), child_loc, false, context);
    let _ = global.set(win_key.clone(), child_win.clone(), false, context);
    let _ = global.set(self_key.clone(), child_win, false, context);
    let result = evaluate_module_source_with_loader(
        source,
        Some(entry_url),
        loader,
        shared,
        context,
        watchdog,
    );
    if let Some(prev) = prev_doc {
        let _ = global.set(doc_key, prev, false, context);
    }
    if let Some(prev) = prev_loc {
        let _ = global.set(loc_key, prev, false, context);
    }
    if let Some(prev) = prev_win {
        let _ = global.set(win_key, prev, false, context);
    }
    if let Some(prev) = prev_self {
        let _ = global.set(self_key, prev, false, context);
    }
    let _ = with_bridge(context, |state| {
        let _ = swap_active_doc(state, prev_doc_id);
    });
    result
}

/// Dispatch child `DOMContentLoaded` + child `window` `load`, then parent `<iframe>` `onload`.
pub(crate) fn dispatch_iframe_lifecycle_and_load(
    context: &mut Context,
    iframe_slot: u32,
    generation: u32,
) -> JsResult<()> {
    let child_win = get_or_create_child_window(context, iframe_slot, generation)?;
    let child_doc = get_or_create_child_document(context, iframe_slot, generation)?;

    let (doc_dcl, win_load): (Vec<JsObject>, Vec<JsObject>) = context
        .get_data::<ChildWindowStore>()
        .and_then(|store| store.listeners.try_borrow().ok())
        .map(|map| {
            let Some(entries) = map.get(&(iframe_slot, generation)) else {
                return (Vec::new(), Vec::new());
            };
            let mut d = Vec::new();
            let mut w = Vec::new();
            for entry in entries {
                if entry.is_document && entry.event_type == "domcontentloaded" {
                    d.push(entry.callback.clone());
                } else if !entry.is_document && entry.event_type == "load" {
                    w.push(entry.callback.clone());
                }
            }
            (d, w)
        })
        .unwrap_or_default();

    let prev_doc = with_bridge(context, |state| swap_active_doc(state, Some(iframe_slot)))?;
    let child_doc_val: JsValue = child_doc.into();
    let dcl_ev = make_simple_event(context, "DOMContentLoaded", &child_doc_val);
    for cb in doc_dcl {
        cb.call(&child_doc_val, std::slice::from_ref(&dcl_ev), context)?;
    }

    let child_win_val: JsValue = child_win.into();
    let load_ev = make_simple_event(context, "load", &child_win_val);
    for cb in win_load {
        cb.call(&child_win_val, std::slice::from_ref(&load_ev), context)?;
    }
    let _ = with_bridge(context, |state| {
        let _ = swap_active_doc(state, prev_doc);
    });
    fire_parent_iframe_onload(context, iframe_slot, generation)
}

fn fire_parent_iframe_onload(
    context: &mut Context,
    iframe_slot: u32,
    generation: u32,
) -> JsResult<()> {
    let parent_handle = ElementHandle {
        slot: iframe_slot,
        generation,
        doc_id: None,
    };
    let iframe_val: JsValue = make_element_object(parent_handle.clone(), context).into();
    let inline_onload = with_bridge(context, |state| {
        state
            .dom
            .get_checked(iframe_slot, generation)
            .and_then(|node| node.attr("onload"))
            .map(str::to_owned)
            .filter(|s| !s.trim().is_empty())
    })?;
    if let Some(src) = inline_onload {
        let _ = context.eval(Source::from_bytes(src.as_str()))?;
    }
    let prop_handler = context
        .get_data::<ChildWindowStore>()
        .and_then(|store| store.onload_handlers.try_borrow().ok())
        .and_then(|map| {
            map.get(&iframe_slot)
                .filter(|(g, _)| *g == generation)
                .map(|(_, cb)| cb.clone())
        });
    if let Some(cb) = prop_handler {
        let ev = make_simple_event(context, "load", &iframe_val);
        cb.call(&iframe_val, std::slice::from_ref(&ev), context)?;
    }
    let _ = dispatch_event_on_handle(parent_handle, "load", context)?;
    Ok(())
}
