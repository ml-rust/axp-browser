//! Native `chrome.*` / `browser.*` API bindings for the MV3 service worker runtime.

use boa_engine::object::{ObjectInitializer, builtins::JsArray};
use boa_engine::property::Attribute;
use boa_engine::{
    Context, Finalize, JsData, JsNativeError, JsResult, JsValue, NativeFunction, Trace, js_string,
};
use serde_json::Value;
use std::cell::RefCell;
use std::rc::Rc;

use crate::mv3::{DnrRule, MAX_DNR_RULES, compile_dnr_rules};
use crate::sw_runtime::SwBridgeState;

const MAX_OUTBOUND_TAB_MESSAGES: usize = 64;
const MAX_MESSAGE_BYTES: usize = 64 * 1024;
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

#[derive(Clone, Trace, Finalize, JsData)]
pub(crate) struct SwBridgeData {
    #[unsafe_ignore_trace]
    pub(crate) inner: Rc<RefCell<SwBridgeState>>,
}

pub(crate) fn install_extension_apis(
    context: &mut Context,
    state: Rc<RefCell<SwBridgeState>>,
) -> JsResult<()> {
    let ext_id = state.borrow().extension_id.as_str().to_owned();
    context.insert_data(SwBridgeData { inner: state });

    let on_message_obj = ObjectInitializer::new(context)
        .function(
            NativeFunction::from_fn_ptr(runtime_on_message_add_listener),
            js_string!("addListener"),
            1,
        )
        .build();
    let runtime_obj = ObjectInitializer::new(context)
        .property(
            js_string!("id"),
            JsValue::from(js_string!(ext_id)),
            Attribute::READONLY,
        )
        .function(
            NativeFunction::from_fn_ptr(runtime_send_message),
            js_string!("sendMessage"),
            1,
        )
        .property(js_string!("onMessage"), on_message_obj, Attribute::READONLY)
        .build();

    let storage_local_obj = ObjectInitializer::new(context)
        .function(
            NativeFunction::from_fn_ptr(storage_local_get),
            js_string!("get"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(storage_local_set),
            js_string!("set"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(storage_local_remove),
            js_string!("remove"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(storage_local_clear),
            js_string!("clear"),
            0,
        )
        .build();
    let storage_obj = ObjectInitializer::new(context)
        .property(js_string!("local"), storage_local_obj, Attribute::READONLY)
        .build();

    let tabs_obj = ObjectInitializer::new(context)
        .function(
            NativeFunction::from_fn_ptr(tabs_query),
            js_string!("query"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(tabs_send_message),
            js_string!("sendMessage"),
            2,
        )
        .build();

    let dnr_obj = ObjectInitializer::new(context)
        .function(
            NativeFunction::from_fn_ptr(dnr_get_dynamic_rules),
            js_string!("getDynamicRules"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(dnr_update_dynamic_rules),
            js_string!("updateDynamicRules"),
            1,
        )
        .build();

    let api_obj = ObjectInitializer::new(context)
        .property(js_string!("runtime"), runtime_obj, Attribute::READONLY)
        .property(js_string!("storage"), storage_obj, Attribute::READONLY)
        .property(js_string!("tabs"), tabs_obj, Attribute::READONLY)
        .property(
            js_string!("declarativeNetRequest"),
            dnr_obj,
            Attribute::READONLY,
        )
        .build();

    context.register_global_property(js_string!("chrome"), api_obj.clone(), Attribute::all())?;
    context.register_global_property(js_string!("browser"), api_obj, Attribute::all())?;
    Ok(())
}

fn bridge(context: &Context) -> JsResult<Rc<RefCell<SwBridgeState>>> {
    context
        .get_data::<SwBridgeData>()
        .map(|d| Rc::clone(&d.inner))
        .ok_or_else(|| {
            JsNativeError::error()
                .with_message("service worker bridge unavailable")
                .into()
        })
}

fn check_cap(state: &SwBridgeState, action: &str) -> JsResult<()> {
    state
        .check_capability(action)
        .map_err(|err| JsNativeError::error().with_message(err.to_string()).into())
}

fn runtime_on_message_add_listener(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let Some(listener) = args.first().and_then(JsValue::as_callable) else {
        return Err(JsNativeError::typ()
            .with_message("runtime.onMessage.addListener requires a callable listener")
            .into());
    };
    let shared = bridge(context)?;
    let mut state = shared.borrow_mut();
    if state.message_listeners.len() >= state.limits.max_listeners {
        return Err(JsNativeError::range()
            .with_message("maximum message listeners exceeded")
            .into());
    }
    state.message_listeners.push(listener);
    Ok(JsValue::undefined())
}

fn runtime_send_message(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let msg_val = args.first().cloned().unwrap_or_else(JsValue::undefined);
    let msg_json = match msg_val.to_json(context)? {
        Some(v) => v,
        None => Value::Null,
    };
    let reply = crate::sw_runtime::dispatch_message_to_listeners(
        context,
        msg_json,
        Value::Object(serde_json::Map::new()),
    )?;
    let out = match reply {
        Some(val) => JsValue::from_json(&val, context)?,
        None => JsValue::undefined(),
    };
    if let Some(cb) = args.get(1).and_then(JsValue::as_callable) {
        let _ = cb.call(&JsValue::undefined(), std::slice::from_ref(&out), context)?;
    }
    Ok(out)
}

fn storage_local_get(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let shared = bridge(context)?;
    let result_map = {
        let mut state = shared.borrow_mut();
        check_cap(&state, "storage.read")?;
        state
            .bump_storage_op()
            .map_err(|err| JsNativeError::range().with_message(err.to_string()))?;
        let mut out = serde_json::Map::new();
        match args.first() {
            None => {
                for (k, v) in &state.storage {
                    out.insert(k.clone(), decode_stored_value(v));
                }
            }
            Some(arg) if arg.is_null_or_undefined() => {
                for (k, v) in &state.storage {
                    out.insert(k.clone(), decode_stored_value(v));
                }
            }
            Some(arg) if arg.is_string() => {
                let key = arg.to_string(context)?.to_std_string_escaped();
                if let Some(val) = state.storage.get(&key) {
                    out.insert(key, decode_stored_value(val));
                }
            }
            Some(arg) if arg.is_object() => {
                if let Some(obj) = arg.as_object() {
                    if obj.is_array() {
                        let arr = JsArray::from_object(obj.clone())?;
                        let len = arr.length(context)?;
                        for idx in 0..len {
                            let item = arr.get(idx, context)?;
                            let key = item.to_string(context)?.to_std_string_escaped();
                            if let Some(val) = state.storage.get(&key) {
                                out.insert(key, decode_stored_value(val));
                            }
                        }
                    } else if let Some(Value::Object(defaults)) = arg.to_json(context)? {
                        for (k, default_val) in defaults {
                            match state.storage.get(&k) {
                                Some(stored) => {
                                    out.insert(k, decode_stored_value(stored));
                                }
                                None => {
                                    out.insert(k, default_val);
                                }
                            }
                        }
                    }
                }
            }
            Some(_) => {}
        }
        Value::Object(out)
    };
    JsValue::from_json(&result_map, context)
}

fn storage_local_set(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let Some(items_val) = args.first() else {
        return Err(JsNativeError::typ()
            .with_message("storage.local.set requires an object argument")
            .into());
    };
    let Some(Value::Object(items)) = items_val.to_json(context)? else {
        return Err(JsNativeError::typ()
            .with_message("storage.local.set requires a JSON-serializable object")
            .into());
    };
    let shared = bridge(context)?;
    let mut state = shared.borrow_mut();
    check_cap(&state, "storage.write")?;
    state
        .bump_storage_op()
        .map_err(|err| JsNativeError::range().with_message(err.to_string()))?;
    for (key, value) in items {
        let encoded = match value {
            Value::String(s) => s,
            other => other.to_string(),
        };
        state
            .write_storage(key, encoded)
            .map_err(|err| JsNativeError::range().with_message(err.to_string()))?;
    }
    Ok(JsValue::undefined())
}

fn storage_local_remove(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let keys = collect_key_list(args.first(), context)?;
    let shared = bridge(context)?;
    let mut state = shared.borrow_mut();
    check_cap(&state, "storage.write")?;
    state
        .bump_storage_op()
        .map_err(|err| JsNativeError::range().with_message(err.to_string()))?;
    for key in keys {
        state.remove_storage(&key);
    }
    Ok(JsValue::undefined())
}

fn storage_local_clear(
    _this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let shared = bridge(context)?;
    let mut state = shared.borrow_mut();
    check_cap(&state, "storage.write")?;
    state
        .bump_storage_op()
        .map_err(|err| JsNativeError::range().with_message(err.to_string()))?;
    state.clear_storage();
    Ok(JsValue::undefined())
}

fn tabs_query(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let active_filter = args
        .first()
        .and_then(|v| v.to_json(context).ok().flatten())
        .and_then(|v| v.get("active").and_then(Value::as_bool));
    let tabs_json = {
        let shared = bridge(context)?;
        let state = shared.borrow();
        check_cap(&state, "tabs.read")?;
        let filtered: Vec<Value> = state
            .active_tabs
            .iter()
            .filter(|tab| match active_filter {
                Some(want_active) => {
                    tab.get("active").and_then(Value::as_bool) == Some(want_active)
                }
                None => true,
            })
            .cloned()
            .collect();
        Value::Array(filtered)
    };
    JsValue::from_json(&tabs_json, context)
}

fn tabs_send_message(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let tab_id_num = args
        .first()
        .ok_or_else(|| {
            JsNativeError::typ().with_message("tabs.sendMessage requires (tabId, message)")
        })?
        .to_number(context)?;
    if !tab_id_num.is_finite()
        || tab_id_num < 0.0
        || tab_id_num.fract() != 0.0
        || tab_id_num > MAX_SAFE_INTEGER
    {
        return Err(JsNativeError::range()
            .with_message("tabs.sendMessage requires a non-negative safe integer tabId")
            .into());
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let tab_id = tab_id_num as u64;
    let payload = args
        .get(1)
        .and_then(|v| v.to_json(context).ok().flatten())
        .unwrap_or(Value::Null);
    let payload_len = serde_json::to_vec(&payload)
        .map_err(|err| JsNativeError::error().with_message(err.to_string()))?
        .len();
    if payload_len > MAX_MESSAGE_BYTES {
        return Err(JsNativeError::range()
            .with_message(format!(
                "tabs.sendMessage payload exceeds {MAX_MESSAGE_BYTES} bytes"
            ))
            .into());
    }
    let shared = bridge(context)?;
    let mut state = shared.borrow_mut();
    check_cap(&state, "tabs.read")?;
    if state.outbound_tab_messages.len() >= MAX_OUTBOUND_TAB_MESSAGES {
        return Err(JsNativeError::range()
            .with_message(format!(
                "tabs.sendMessage queue limit exceeded ({MAX_OUTBOUND_TAB_MESSAGES})"
            ))
            .into());
    }
    state.outbound_tab_messages.push((tab_id, payload));
    JsValue::from_json(
        &serde_json::json!({ "queued": true, "tabId": tab_id }),
        context,
    )
}

fn dnr_get_dynamic_rules(
    _this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let rules_json = {
        let shared = bridge(context)?;
        let state = shared.borrow();
        check_cap(&state, "rules.reload")?;
        serde_json::to_value(&state.dnr_rules)
            .map_err(|err| JsNativeError::error().with_message(err.to_string()))?
    };
    JsValue::from_json(&rules_json, context)
}

fn dnr_update_dynamic_rules(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let Some(opts_val) = args.first() else {
        return Err(JsNativeError::typ()
            .with_message("updateDynamicRules requires an options object")
            .into());
    };
    let Some(opts_json) = opts_val.to_json(context)? else {
        return Err(JsNativeError::typ()
            .with_message("updateDynamicRules options must be JSON-serializable")
            .into());
    };
    let remove_ids: Vec<u64> = opts_json
        .get("removeRuleIds")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(Value::as_u64).collect())
        .unwrap_or_default();
    let shared = bridge(context)?;
    let mut state = shared.borrow_mut();
    check_cap(&state, "rules.reload")?;
    let mut next_rules: Vec<DnrRule> = state
        .dnr_rules
        .iter()
        .filter(|rule| !remove_ids.contains(&rule.id))
        .cloned()
        .collect();
    let add_rules: Vec<DnrRule> = match opts_json.get("addRules") {
        Some(val) => {
            if let Some(arr) = val.as_array() {
                let total = next_rules.len().checked_add(arr.len());
                if total.is_none_or(|n| n > MAX_DNR_RULES) {
                    return Err(JsNativeError::range()
                        .with_message(format!(
                            "updateDynamicRules exceeds maximum rule count ({MAX_DNR_RULES})"
                        ))
                        .into());
                }
            }
            serde_json::from_value(val.clone())
                .map_err(|err| JsNativeError::error().with_message(err.to_string()))?
        }
        None => Vec::new(),
    };
    next_rules.extend(add_rules);
    let _compiled = compile_dnr_rules(&next_rules)
        .map_err(|err| JsNativeError::error().with_message(err.to_string()))?;
    state.dnr_rules = next_rules;
    state.dnr_dirty = true;
    Ok(JsValue::undefined())
}

fn collect_key_list(arg: Option<&JsValue>, context: &mut Context) -> JsResult<Vec<String>> {
    let Some(val) = arg else {
        return Ok(Vec::new());
    };
    if val.is_string() {
        return Ok(vec![val.to_string(context)?.to_std_string_escaped()]);
    }
    if let Some(obj) = val.as_object()
        && obj.is_array()
    {
        let arr = JsArray::from_object(obj.clone())?;
        let len = arr.length(context)?;
        let mut out = Vec::new();
        for idx in 0..len {
            let item = arr.get(idx, context)?;
            out.push(item.to_string(context)?.to_std_string_escaped());
        }
        return Ok(out);
    }
    Ok(Vec::new())
}

fn decode_stored_value(raw: &str) -> Value {
    serde_json::from_str(raw).unwrap_or_else(|_| Value::String(raw.to_owned()))
}
