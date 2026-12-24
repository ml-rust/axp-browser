//! `window.history` API with bounded entries, state serialization, and `popstate` dispatch.

use std::collections::HashMap;

use ecmar::{EcmaResult, Handle, JsValue, Vm};
use url::Url;

use crate::js::dom_bridge::{check_string_limit, with_bridge};
use crate::js::ecmar_rt::{
    alloc_object, arg, arg_str, define_accessor, define_method, define_readonly_prop,
    get_vm_data_mut, js_num, js_str, js_undef, range_error, set_prop, set_vm_data,
    throw_dom_exception, type_error,
};
use crate::js::location::update_document_url;
use crate::js::web_std::{SerializedValue, deserialize_value, serialize_for_transfer};

const MAX_HISTORY_URL_BYTES: usize = 2_048;

#[derive(Debug, Clone)]
struct HistoryEntry {
    url: String,
    state: SerializedValue,
}

#[derive(Default)]
struct DocHistory {
    entries: Vec<HistoryEntry>,
    index: usize,
}

/// Bounded per-document history stacks stored inside [`Vm`] host state.
#[derive(Default)]
pub(crate) struct HistoryStore {
    by_doc: HashMap<Option<u32>, DocHistory>,
}

/// Drop per-document history state for removed child iframe `doc_id`.
pub(crate) fn evict_doc_history(vm: &mut Vm, doc_id: u32) {
    if let Some(store) = get_vm_data_mut::<HistoryStore>(vm) {
        store.by_doc.remove(&Some(doc_id));
    }
}

/// Install `window.history` and global `history` onto `vm` and `window_obj`.
pub(crate) fn install_history_api(vm: &mut Vm, window_obj: Handle) -> EcmaResult<()> {
    set_vm_data(vm, HistoryStore::default());

    let history_obj = alloc_object(vm)?;
    define_accessor(
        vm,
        history_obj,
        "length",
        Some(Box::new(history_get_length)),
        None,
    )?;
    define_accessor(
        vm,
        history_obj,
        "state",
        Some(Box::new(history_get_state)),
        None,
    )?;
    define_method(vm, history_obj, "pushState", Box::new(history_push_state))?;
    define_method(
        vm,
        history_obj,
        "replaceState",
        Box::new(history_replace_state),
    )?;
    define_method(vm, history_obj, "back", Box::new(history_back))?;
    define_method(vm, history_obj, "forward", Box::new(history_forward))?;
    define_method(vm, history_obj, "go", Box::new(history_go))?;

    let val = JsValue::from_handle(history_obj);
    set_prop(vm, window_obj, "history", val)?;
    vm.set_global("history", val);
    Ok(())
}

fn ensure_seeded(vm: &mut Vm) -> EcmaResult<Option<u32>> {
    let (doc_id, initial_url) = with_bridge(vm, |state| {
        (
            state.active_doc,
            state
                .document_base_url_for(state.active_doc)
                .unwrap_or("/")
                .to_owned(),
        )
    })?;
    let store = get_vm_data_mut::<HistoryStore>(vm)
        .ok_or_else(|| type_error("history store not initialized"))?;
    let doc = store.by_doc.entry(doc_id).or_default();
    if doc.entries.is_empty() {
        doc.entries.push(HistoryEntry {
            url: initial_url,
            state: SerializedValue::null(),
        });
        doc.index = 0;
    }
    Ok(doc_id)
}

fn history_get_length(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let doc_id = ensure_seeded(vm)?;
    let store = get_vm_data_mut::<HistoryStore>(vm)
        .ok_or_else(|| type_error("history store not initialized"))?;
    let len = store.by_doc.get(&doc_id).map_or(0, |d| d.entries.len());
    Ok(js_num(len as f64))
}

fn history_get_state(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let doc_id = ensure_seeded(vm)?;
    let serialized = {
        let store = get_vm_data_mut::<HistoryStore>(vm)
            .ok_or_else(|| type_error("history store not initialized"))?;
        store
            .by_doc
            .get(&doc_id)
            .and_then(|d| d.entries.get(d.index))
            .map_or_else(SerializedValue::null, |entry| entry.state.clone())
    };
    deserialize_value(vm, &serialized)
}

fn is_same_origin(a: &Url, b: &Url) -> bool {
    matches!(a.scheme(), "http" | "https")
        && a.scheme() == b.scheme()
        && a.username() == b.username()
        && a.password() == b.password()
        && a.host_str() == b.host_str()
        && a.port_or_known_default() == b.port_or_known_default()
}

fn resolve_same_origin_url(
    vm: &mut Vm,
    raw_url: &str,
    base_url: Option<&str>,
) -> EcmaResult<String> {
    check_string_limit(raw_url, MAX_HISTORY_URL_BYTES, "history URL")?;
    let trimmed = raw_url.trim_matches(|ch: char| ch.is_ascii_control() || ch == ' ');
    if trimmed.starts_with("//")
        || trimmed.starts_with("\\\\")
        || trimmed.starts_with("/\\")
        || trimmed.starts_with("\\/")
    {
        return Err(throw_dom_exception(
            vm,
            "SecurityError",
            "protocol-relative history URL rejected",
        ));
    }
    if let Ok(parsed) = Url::parse(trimmed) {
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err(throw_dom_exception(
                vm,
                "SecurityError",
                "unsupported scheme in history URL",
            ));
        }
        let Some(base_parsed) = base_url.and_then(|b| Url::parse(b).ok()) else {
            return Err(throw_dom_exception(
                vm,
                "SecurityError",
                "cross-origin absolute history URL rejected",
            ));
        };
        if !is_same_origin(&parsed, &base_parsed) {
            return Err(throw_dom_exception(
                vm,
                "SecurityError",
                "cross-origin absolute history URL rejected",
            ));
        }
        let resolved = parsed.to_string();
        check_string_limit(&resolved, MAX_HISTORY_URL_BYTES, "history URL")?;
        return Ok(resolved);
    }
    if trimmed.contains("://") {
        return Err(throw_dom_exception(
            vm,
            "SecurityError",
            "invalid absolute history URL rejected",
        ));
    }
    if let Some(base_parsed) = base_url.and_then(|b| Url::parse(b).ok()) {
        let joined = base_parsed.join(trimmed).map_err(|_| {
            throw_dom_exception(vm, "SecurityError", "invalid relative history URL")
        })?;
        if !is_same_origin(&joined, &base_parsed) {
            return Err(throw_dom_exception(
                vm,
                "SecurityError",
                "cross-origin history URL rejected",
            ));
        }
        let resolved = joined.to_string();
        check_string_limit(&resolved, MAX_HISTORY_URL_BYTES, "history URL")?;
        return Ok(resolved);
    }
    if trimmed.contains(':') || trimmed.contains('\\') {
        return Err(throw_dom_exception(
            vm,
            "SecurityError",
            "unsupported history URL syntax rejected",
        ));
    }
    Ok(trimmed.to_owned())
}

fn update_history_entry(vm: &mut Vm, args: &[JsValue], replace: bool) -> EcmaResult<JsValue> {
    let doc_id = ensure_seeded(vm)?;
    let state = serialize_for_transfer(vm, arg(args, 0), js_undef())?;
    let (base_url, max_entries, max_bytes) = with_bridge(vm, |st| {
        (
            st.document_base_url_for(st.active_doc).map(str::to_owned),
            st.limits.max_history_entries,
            st.limits.max_string_bytes,
        )
    })?;
    if state.byte_len() > max_bytes {
        return Err(range_error("history state size limit exceeded"));
    }
    let fallback_url = base_url.unwrap_or_else(|| "/".to_owned());
    let url_arg = arg(args, 2);
    let resolved = if !url_arg.is_nullish() {
        let raw_url = arg_str(vm, args, 2);
        if raw_url.is_empty() {
            fallback_url
        } else {
            resolve_same_origin_url(vm, &raw_url, Some(fallback_url.as_str()))?
        }
    } else {
        fallback_url
    };

    {
        let store = get_vm_data_mut::<HistoryStore>(vm)
            .ok_or_else(|| type_error("history store not initialized"))?;
        let doc = store.by_doc.entry(doc_id).or_default();
        if replace {
            let idx = doc.index;
            if let Some(slot) = doc.entries.get_mut(idx) {
                slot.url = resolved.clone();
                slot.state = state;
            } else if doc.entries.len() < max_entries {
                doc.entries.push(HistoryEntry {
                    url: resolved.clone(),
                    state,
                });
                doc.index = doc.entries.len().saturating_sub(1);
            } else {
                return Err(range_error("history entry limit exceeded"));
            }
        } else {
            let keep = doc.index.saturating_add(1);
            doc.entries.truncate(keep);
            if doc.entries.len() >= max_entries {
                return Err(range_error("history entry limit exceeded"));
            }
            doc.entries.push(HistoryEntry {
                url: resolved.clone(),
                state,
            });
            doc.index = doc.entries.len().saturating_sub(1);
        }
    }

    with_bridge(vm, |state| {
        if replace {
            if let Some(last) = state.history_entries.last_mut() {
                *last = resolved.clone();
            } else if state.history_entries.len() < state.limits.max_history_entries {
                state.history_entries.push(resolved.clone());
            }
        } else if state.history_entries.len() < state.limits.max_history_entries {
            state.history_entries.push(resolved.clone());
        }
    })?;
    if !update_document_url(vm, resolved)? {
        return Err(throw_dom_exception(
            vm,
            "SecurityError",
            "cross-origin history URL rejected",
        ));
    }
    Ok(js_undef())
}

fn navigate_history_delta(vm: &mut Vm, delta: isize) -> EcmaResult<JsValue> {
    let doc_id = ensure_seeded(vm)?;
    if delta == 0 {
        return Ok(js_undef());
    }
    let target = {
        let store = get_vm_data_mut::<HistoryStore>(vm)
            .ok_or_else(|| type_error("history store not initialized"))?;
        let Some(doc) = store.by_doc.get_mut(&doc_id) else {
            return Ok(js_undef());
        };
        let cur = doc.index as isize;
        let next = cur.saturating_add(delta);
        if next < 0 || (next as usize) >= doc.entries.len() {
            return Ok(js_undef());
        }
        let next_idx = next as usize;
        doc.index = next_idx;
        doc.entries.get(next_idx).cloned()
    };
    let Some(entry) = target else {
        return Ok(js_undef());
    };
    let _ = update_document_url(vm, entry.url.clone())?;
    let state_val = deserialize_value(vm, &entry.state)?;
    let event_obj = alloc_object(vm)?;
    let ev_type = js_str(vm, "popstate")?;
    define_readonly_prop(vm, event_obj, "type", ev_type)?;
    define_readonly_prop(vm, event_obj, "state", state_val)?;
    crate::js::iframe_lifecycle::dispatch_window_event_for_doc(
        vm,
        doc_id,
        "popstate",
        JsValue::from_handle(event_obj),
    )?;
    Ok(js_undef())
}

fn history_push_state(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    update_history_entry(vm, args, false)
}

fn history_replace_state(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    update_history_entry(vm, args, true)
}

fn history_back(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    navigate_history_delta(vm, -1)
}

fn history_forward(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    navigate_history_delta(vm, 1)
}

fn history_go(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let val = arg(args, 0);
    let raw = if val.is_undefined() {
        0.0
    } else {
        vm.to_number(val)
    };
    if !raw.is_finite() {
        return Ok(js_undef());
    }
    let delta = raw.trunc().clamp(-1024.0, 1024.0) as isize;
    navigate_history_delta(vm, delta)
}
