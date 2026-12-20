//! `window.history` API with bounded entries, state serialization, and `popstate` dispatch.

use std::cell::{Cell, RefCell};

use boa_engine::object::ObjectInitializer;
use boa_engine::property::Attribute;
use boa_engine::{
    Context, Finalize, JsData, JsNativeError, JsObject, JsResult, JsString, JsValue,
    NativeFunction, Trace, js_string,
};
use url::Url;

use crate::js::dom_bridge::{
    check_string_limit, dispatch_window_event, make_accessor_fn, with_bridge,
};

const MAX_HISTORY_URL_BYTES: usize = 2_048;

#[derive(Debug, Clone)]
struct HistoryEntry {
    url: String,
    state_json: String,
}

/// Bounded in-realm history stack stored inside [`Context`].
#[derive(Default, Trace, Finalize, JsData)]
pub(crate) struct HistoryStore {
    #[unsafe_ignore_trace]
    entries: RefCell<Vec<HistoryEntry>>,
    #[unsafe_ignore_trace]
    index: Cell<usize>,
}

/// Install `window.history` and global `history` onto `context` and `window_obj`.
pub(crate) fn install_history_api(context: &mut Context, window_obj: &JsObject) -> JsResult<()> {
    context.insert_data(HistoryStore::default());

    let length_get = make_accessor_fn(context, "get length", 0, history_get_length);
    let state_get = make_accessor_fn(context, "get state", 0, history_get_state);
    let acc_attrs = Attribute::CONFIGURABLE | Attribute::ENUMERABLE;

    let history_obj = ObjectInitializer::new(context)
        .accessor(js_string!("length"), Some(length_get), None, acc_attrs)
        .accessor(js_string!("state"), Some(state_get), None, acc_attrs)
        .function(
            NativeFunction::from_fn_ptr(history_push_state),
            js_string!("pushState"),
            3,
        )
        .function(
            NativeFunction::from_fn_ptr(history_replace_state),
            js_string!("replaceState"),
            3,
        )
        .function(
            NativeFunction::from_fn_ptr(history_back),
            js_string!("back"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(history_forward),
            js_string!("forward"),
            0,
        )
        .function(NativeFunction::from_fn_ptr(history_go), js_string!("go"), 1)
        .build();

    let name = js_string!("history");
    let val = JsValue::from(history_obj);
    window_obj.set(name.clone(), val.clone(), false, context)?;
    context.register_global_property(name, val, Attribute::all())?;
    Ok(())
}

fn ensure_seeded(context: &Context) -> JsResult<()> {
    let store = context
        .get_data::<HistoryStore>()
        .ok_or_else(|| JsNativeError::error().with_message("history store not initialized"))?;
    let mut entries = store
        .entries
        .try_borrow_mut()
        .map_err(|_| JsNativeError::error().with_message("history store re-entrancy error"))?;
    if entries.is_empty() {
        let initial_url = with_bridge(context, |state| {
            state
                .last_url
                .clone()
                .or_else(|| state.base_url.clone())
                .unwrap_or_else(|| "/".to_owned())
        })?;
        entries.push(HistoryEntry {
            url: initial_url,
            state_json: "null".to_owned(),
        });
        store.index.set(0);
    }
    Ok(())
}

fn serialize_state_arg(arg: Option<&JsValue>, context: &mut Context) -> JsResult<String> {
    let Some(val) = arg else {
        return Ok("null".to_owned());
    };
    if val.is_undefined() || val.is_null() {
        return Ok("null".to_owned());
    }
    let json_global = context.global_object().get(js_string!("JSON"), context)?;
    let stringify = json_global
        .as_object()
        .ok_or_else(|| JsNativeError::error().with_message("JSON object missing"))?
        .get(js_string!("stringify"), context)?;
    let Some(stringify_fn) = stringify.as_object().filter(|o| o.is_callable()) else {
        return Ok("null".to_owned());
    };
    let out = stringify_fn.call(&json_global, std::slice::from_ref(val), context)?;
    if out.is_undefined() || out.is_null() {
        return Ok("null".to_owned());
    }
    let serialized = out.to_string(context)?.to_std_string_escaped();
    let max_bytes = with_bridge(context, |state| state.limits.max_string_bytes)?;
    check_string_limit(&serialized, max_bytes, "history state")?;
    Ok(serialized)
}

fn parse_state_json(json: &str, context: &mut Context) -> JsResult<JsValue> {
    if json.is_empty() || json == "null" {
        return Ok(JsValue::null());
    }
    let json_global = context.global_object().get(js_string!("JSON"), context)?;
    let parse = json_global
        .as_object()
        .ok_or_else(|| JsNativeError::error().with_message("JSON object missing"))?
        .get(js_string!("parse"), context)?;
    let Some(parse_fn) = parse.as_object().filter(|o| o.is_callable()) else {
        return Ok(JsValue::null());
    };
    parse_fn.call(&json_global, &[JsString::from(json).into()], context)
}

fn history_get_length(
    _this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    ensure_seeded(context)?;
    let store = context
        .get_data::<HistoryStore>()
        .ok_or_else(|| JsNativeError::error().with_message("history store not initialized"))?;
    let len = store
        .entries
        .try_borrow()
        .map_err(|_| JsNativeError::error().with_message("history store re-entrancy error"))?
        .len();
    Ok(JsValue::from(len as f64))
}

fn history_get_state(
    _this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    ensure_seeded(context)?;
    let json = {
        let store = context
            .get_data::<HistoryStore>()
            .ok_or_else(|| JsNativeError::error().with_message("history store not initialized"))?;
        let entries = store
            .entries
            .try_borrow()
            .map_err(|_| JsNativeError::error().with_message("history store re-entrancy error"))?;
        let idx = store.index.get();
        entries
            .get(idx)
            .map_or_else(|| "null".to_owned(), |entry| entry.state_json.clone())
    };
    parse_state_json(&json, context)
}

fn is_same_origin(a: &Url, b: &Url) -> bool {
    matches!(a.scheme(), "http" | "https")
        && a.scheme() == b.scheme()
        && a.host_str() == b.host_str()
        && a.port_or_known_default() == b.port_or_known_default()
}

fn resolve_same_origin_url(raw_url: &str, base_url: Option<&str>) -> JsResult<String> {
    check_string_limit(raw_url, MAX_HISTORY_URL_BYTES, "history URL")?;
    let trimmed = raw_url.trim_matches(|ch: char| ch.is_ascii_control() || ch == ' ');
    if trimmed.starts_with("//")
        || trimmed.starts_with("\\\\")
        || trimmed.starts_with("/\\")
        || trimmed.starts_with("\\/")
    {
        return Err(JsNativeError::error()
            .with_message("SecurityError: protocol-relative history URL rejected")
            .into());
    }
    if let Ok(parsed) = Url::parse(trimmed) {
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err(JsNativeError::error()
                .with_message("SecurityError: unsupported scheme in history URL")
                .into());
        }
        let Some(base_parsed) = base_url.and_then(|b| Url::parse(b).ok()) else {
            return Err(JsNativeError::error()
                .with_message("SecurityError: cross-origin absolute history URL rejected")
                .into());
        };
        if !is_same_origin(&parsed, &base_parsed) {
            return Err(JsNativeError::error()
                .with_message("SecurityError: cross-origin absolute history URL rejected")
                .into());
        }
        let resolved = parsed.to_string();
        check_string_limit(&resolved, MAX_HISTORY_URL_BYTES, "history URL")?;
        return Ok(resolved);
    }
    if trimmed.contains("://") {
        return Err(JsNativeError::error()
            .with_message("SecurityError: invalid absolute history URL rejected")
            .into());
    }
    if let Some(base_parsed) = base_url.and_then(|b| Url::parse(b).ok()) {
        let joined = base_parsed.join(trimmed).map_err(|_| {
            JsNativeError::error().with_message("SecurityError: invalid relative history URL")
        })?;
        if !is_same_origin(&joined, &base_parsed) {
            return Err(JsNativeError::error()
                .with_message("SecurityError: cross-origin history URL rejected")
                .into());
        }
        let resolved = joined.to_string();
        check_string_limit(&resolved, MAX_HISTORY_URL_BYTES, "history URL")?;
        return Ok(resolved);
    }
    if trimmed.contains(':') || trimmed.contains('\\') {
        return Err(JsNativeError::error()
            .with_message("SecurityError: unsupported history URL syntax rejected")
            .into());
    }
    Ok(trimmed.to_owned())
}

fn update_history_entry(
    args: &[JsValue],
    context: &mut Context,
    replace: bool,
) -> JsResult<JsValue> {
    ensure_seeded(context)?;
    let state_json = serialize_state_arg(args.first(), context)?;
    let (base_url, current_url, max_entries) = with_bridge(context, |state| {
        (
            state.base_url.clone(),
            state.last_url.clone(),
            state.limits.max_history_entries,
        )
    })?;
    let resolved = match args.get(2) {
        Some(url_arg) if !url_arg.is_undefined() && !url_arg.is_null() => {
            let raw_url = url_arg.to_string(context)?.to_std_string_escaped();
            if raw_url.is_empty() {
                current_url
                    .or_else(|| base_url.clone())
                    .unwrap_or_else(|| "/".to_owned())
            } else {
                resolve_same_origin_url(&raw_url, base_url.as_deref())?
            }
        }
        _ => current_url
            .or_else(|| base_url.clone())
            .unwrap_or_else(|| "/".to_owned()),
    };

    let within_limit = {
        let store = context
            .get_data::<HistoryStore>()
            .ok_or_else(|| JsNativeError::error().with_message("history store not initialized"))?;
        let mut entries = store
            .entries
            .try_borrow_mut()
            .map_err(|_| JsNativeError::error().with_message("history store re-entrancy error"))?;
        if replace {
            let idx = store.index.get();
            if let Some(slot) = entries.get_mut(idx) {
                slot.url = resolved.clone();
                slot.state_json = state_json;
            } else if entries.len() < max_entries {
                entries.push(HistoryEntry {
                    url: resolved.clone(),
                    state_json,
                });
                store.index.set(entries.len() - 1);
            } else {
                return Err(JsNativeError::range()
                    .with_message("history entry limit exceeded")
                    .into());
            }
        } else {
            let keep = store.index.get().saturating_add(1);
            entries.truncate(keep);
            if entries.len() >= max_entries {
                return Err(JsNativeError::range()
                    .with_message("history entry limit exceeded")
                    .into());
            }
            entries.push(HistoryEntry {
                url: resolved.clone(),
                state_json,
            });
            store.index.set(entries.len() - 1);
        }
        true
    };
    if !within_limit {
        return Err(JsNativeError::range()
            .with_message("history entry limit exceeded")
            .into());
    }

    with_bridge(context, |state| {
        if replace {
            if let Some(last) = state.history_entries.last_mut() {
                *last = resolved.clone();
            } else if state.history_entries.len() < state.limits.max_history_entries {
                state.history_entries.push(resolved.clone());
            }
        } else if state.history_entries.len() < state.limits.max_history_entries {
            state.history_entries.push(resolved.clone());
        }
        state.last_url = Some(resolved);
    })?;
    Ok(JsValue::undefined())
}

fn navigate_history_delta(delta: isize, context: &mut Context) -> JsResult<JsValue> {
    ensure_seeded(context)?;
    if delta == 0 {
        return Ok(JsValue::undefined());
    }
    let target = {
        let store = context
            .get_data::<HistoryStore>()
            .ok_or_else(|| JsNativeError::error().with_message("history store not initialized"))?;
        let entries = store
            .entries
            .try_borrow()
            .map_err(|_| JsNativeError::error().with_message("history store re-entrancy error"))?;
        let cur = store.index.get() as isize;
        let next = cur.saturating_add(delta);
        if next < 0 || (next as usize) >= entries.len() {
            return Ok(JsValue::undefined());
        }
        let next_idx = next as usize;
        store.index.set(next_idx);
        entries.get(next_idx).cloned()
    };
    let Some(entry) = target else {
        return Ok(JsValue::undefined());
    };
    with_bridge(context, |state| {
        state.last_url = Some(entry.url.clone());
    })?;
    let state_val = parse_state_json(&entry.state_json, context)?;
    let event_obj = ObjectInitializer::new(context)
        .property(
            js_string!("type"),
            JsString::from("popstate"),
            Attribute::READONLY | Attribute::ENUMERABLE,
        )
        .property(
            js_string!("state"),
            state_val,
            Attribute::READONLY | Attribute::ENUMERABLE,
        )
        .build();
    dispatch_window_event(context, "popstate", event_obj.into())?;
    Ok(JsValue::undefined())
}

fn history_push_state(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    update_history_entry(args, context, false)
}

fn history_replace_state(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    update_history_entry(args, context, true)
}

fn history_back(_this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    navigate_history_delta(-1, context)
}

fn history_forward(_this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    navigate_history_delta(1, context)
}

fn history_go(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let raw = args.first().map_or(0.0, |v| {
        if v.is_undefined() {
            0.0
        } else {
            v.to_number(context).unwrap_or(0.0)
        }
    });
    if !raw.is_finite() {
        return Ok(JsValue::undefined());
    }
    let delta = raw.trunc().clamp(-1024.0, 1024.0) as isize;
    navigate_history_delta(delta, context)
}
