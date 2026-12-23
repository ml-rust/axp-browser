//! Native `chrome.*` / `browser.*` API bindings for the MV3 service worker runtime.

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use ecmar::heap::CellRef;
use ecmar::{
    EcmaError, EcmaResult, Handle, HeapKind, HostData, JsValue, PropertyAttributes, Realm, Vm,
};
use serde_json::{Map, Number, Value};

use crate::mv3::{DnrRule, MAX_DNR_RULES, compile_dnr_rules};
use crate::sw_runtime::SwBridgeState;

const MAX_OUTBOUND_TAB_MESSAGES: usize = 64;
const MAX_MESSAGE_BYTES: usize = 64 * 1024;
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;
const MAX_JSON_DEPTH: usize = 64;
const READONLY_ATTRS: PropertyAttributes = PropertyAttributes::new(false, true, false);

struct SwBridgeHostData {
    state: Rc<RefCell<SwBridgeState>>,
}

impl HostData for SwBridgeHostData {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for listener in &self.state.borrow().message_listeners {
            visitor(*listener);
        }
    }
}

pub(crate) fn install_extension_apis(
    realm: &mut Realm,
    state: Rc<RefCell<SwBridgeState>>,
) -> EcmaResult<()> {
    let (ext_id, object_proto) = {
        let guard = state.borrow();
        (guard.extension_id.as_str().to_owned(), guard.object_proto)
    };
    let vm = realm.vm_mut();

    let runtime_obj = build_runtime_obj(vm, &state, &ext_id, object_proto)?;
    let storage_obj = build_storage_obj(vm, &state, object_proto)?;
    let tabs_obj = build_tabs_obj(vm, &state, object_proto)?;
    let dnr_obj = build_dnr_obj(vm, &state, object_proto)?;

    let api_obj = vm.heap.alloc_object(object_proto)?;
    vm.define_property(
        api_obj,
        "runtime",
        JsValue::from_handle(runtime_obj),
        READONLY_ATTRS,
    )?;
    vm.define_property(
        api_obj,
        "storage",
        JsValue::from_handle(storage_obj),
        READONLY_ATTRS,
    )?;
    vm.define_property(
        api_obj,
        "tabs",
        JsValue::from_handle(tabs_obj),
        READONLY_ATTRS,
    )?;
    vm.define_property(
        api_obj,
        "declarativeNetRequest",
        JsValue::from_handle(dnr_obj),
        READONLY_ATTRS,
    )?;
    vm.set_host_data(
        api_obj,
        Box::new(SwBridgeHostData {
            state: Rc::clone(&state),
        }),
    )?;

    let api_slot = Cell::new(Some(JsValue::from_handle(api_obj)));
    realm.register_host_fn(
        "__axp_ext_api_init",
        Box::new(move |_vm, _args| Ok(api_slot.take().unwrap_or_else(JsValue::undefined))),
    )?;
    let _ = realm.eval(
        "var chrome = __axp_ext_api_init(); var browser = chrome; __axp_ext_api_init = undefined;",
    )?;
    Ok(())
}

fn build_runtime_obj(
    vm: &mut Vm,
    state: &Rc<RefCell<SwBridgeState>>,
    ext_id: &str,
    object_proto: Option<Handle>,
) -> EcmaResult<Handle> {
    let on_message_obj = vm.heap.alloc_object(object_proto)?;
    let add_listener_state = Rc::clone(state);
    let add_listener_fn = vm.alloc_host_method(Box::new(move |_vm, _this, args| {
        runtime_on_message_add_listener(&add_listener_state, args)
    }))?;
    vm.define_property(
        on_message_obj,
        "addListener",
        add_listener_fn,
        READONLY_ATTRS,
    )?;

    let runtime_obj = vm.heap.alloc_object(object_proto)?;
    let id_val = vm.heap.alloc_string(ext_id)?;
    let send_state = Rc::clone(state);
    let send_fn = vm.alloc_host_method(Box::new(move |inner_vm, _this, args| {
        runtime_send_message(inner_vm, &send_state, args)
    }))?;
    vm.define_property(runtime_obj, "id", id_val, READONLY_ATTRS)?;
    vm.define_property(runtime_obj, "sendMessage", send_fn, READONLY_ATTRS)?;
    vm.define_property(
        runtime_obj,
        "onMessage",
        JsValue::from_handle(on_message_obj),
        READONLY_ATTRS,
    )?;
    Ok(runtime_obj)
}

fn build_storage_obj(
    vm: &mut Vm,
    state: &Rc<RefCell<SwBridgeState>>,
    object_proto: Option<Handle>,
) -> EcmaResult<Handle> {
    let local_obj = vm.heap.alloc_object(object_proto)?;

    let get_state = Rc::clone(state);
    let get_fn = vm.alloc_host_method(Box::new(move |inner_vm, _this, args| {
        storage_local_get(inner_vm, &get_state, args)
    }))?;
    let set_state = Rc::clone(state);
    let set_fn = vm.alloc_host_method(Box::new(move |inner_vm, _this, args| {
        storage_local_set(inner_vm, &set_state, args)
    }))?;
    let remove_state = Rc::clone(state);
    let remove_fn = vm.alloc_host_method(Box::new(move |inner_vm, _this, args| {
        storage_local_remove(inner_vm, &remove_state, args)
    }))?;
    let clear_state = Rc::clone(state);
    let clear_fn = vm.alloc_host_method(Box::new(move |_vm, _this, _args| {
        storage_local_clear(&clear_state)
    }))?;

    vm.define_property(local_obj, "get", get_fn, READONLY_ATTRS)?;
    vm.define_property(local_obj, "set", set_fn, READONLY_ATTRS)?;
    vm.define_property(local_obj, "remove", remove_fn, READONLY_ATTRS)?;
    vm.define_property(local_obj, "clear", clear_fn, READONLY_ATTRS)?;

    let storage_obj = vm.heap.alloc_object(object_proto)?;
    vm.define_property(
        storage_obj,
        "local",
        JsValue::from_handle(local_obj),
        READONLY_ATTRS,
    )?;
    Ok(storage_obj)
}

fn build_tabs_obj(
    vm: &mut Vm,
    state: &Rc<RefCell<SwBridgeState>>,
    object_proto: Option<Handle>,
) -> EcmaResult<Handle> {
    let tabs_obj = vm.heap.alloc_object(object_proto)?;
    let query_state = Rc::clone(state);
    let query_fn = vm.alloc_host_method(Box::new(move |inner_vm, _this, args| {
        tabs_query(inner_vm, &query_state, args)
    }))?;
    let send_state = Rc::clone(state);
    let send_fn = vm.alloc_host_method(Box::new(move |inner_vm, _this, args| {
        tabs_send_message(inner_vm, &send_state, args)
    }))?;
    vm.define_property(tabs_obj, "query", query_fn, READONLY_ATTRS)?;
    vm.define_property(tabs_obj, "sendMessage", send_fn, READONLY_ATTRS)?;
    Ok(tabs_obj)
}

fn build_dnr_obj(
    vm: &mut Vm,
    state: &Rc<RefCell<SwBridgeState>>,
    object_proto: Option<Handle>,
) -> EcmaResult<Handle> {
    let dnr_obj = vm.heap.alloc_object(object_proto)?;
    let get_state = Rc::clone(state);
    let get_fn = vm.alloc_host_method(Box::new(move |inner_vm, _this, _args| {
        dnr_get_dynamic_rules(inner_vm, &get_state)
    }))?;
    let update_state = Rc::clone(state);
    let update_fn = vm.alloc_host_method(Box::new(move |inner_vm, _this, args| {
        dnr_update_dynamic_rules(inner_vm, &update_state, args)
    }))?;
    vm.define_property(dnr_obj, "getDynamicRules", get_fn, READONLY_ATTRS)?;
    vm.define_property(dnr_obj, "updateDynamicRules", update_fn, READONLY_ATTRS)?;
    Ok(dnr_obj)
}

fn check_cap(state: &SwBridgeState, action: &str) -> EcmaResult<()> {
    state
        .check_capability(action)
        .map_err(|err| EcmaError::Thrown(err.to_string()))
}

fn is_callable(val: JsValue) -> bool {
    val.as_handle().is_some_and(|h| {
        matches!(
            h.kind(),
            HeapKind::Function | HeapKind::NativeFn | HeapKind::Proxy
        )
    })
}

fn runtime_on_message_add_listener(
    shared: &Rc<RefCell<SwBridgeState>>,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let Some(listener) = args.first().copied().filter(|v| is_callable(*v)) else {
        return Err(EcmaError::TypeError(
            "runtime.onMessage.addListener requires a callable listener".to_owned(),
        ));
    };
    let mut state = shared.borrow_mut();
    if state.message_listeners.len() >= state.limits.max_listeners {
        return Err(EcmaError::RangeError(
            "maximum message listeners exceeded".to_owned(),
        ));
    }
    state.message_listeners.push(listener);
    Ok(JsValue::undefined())
}

fn runtime_send_message(
    vm: &mut Vm,
    shared: &Rc<RefCell<SwBridgeState>>,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let msg_val = args.first().copied().unwrap_or_else(JsValue::undefined);
    let msg_json = js_to_json(vm, msg_val)
        .map_err(EcmaError::TypeError)?
        .unwrap_or(Value::Null);
    let object_proto = shared.borrow().object_proto;
    let reply = crate::sw_runtime::dispatch_message_to_listeners(
        vm,
        shared,
        msg_json,
        Value::Object(Map::new()),
    )?;
    let out = match reply {
        Some(val) => json_to_js(vm, &val, object_proto)?,
        None => JsValue::undefined(),
    };
    if let Some(cb) = args.get(1).copied().filter(|v| is_callable(*v)) {
        let _ = vm.call_value(cb, JsValue::undefined(), &[out])?;
    }
    Ok(out)
}

fn storage_local_get(
    vm: &mut Vm,
    shared: &Rc<RefCell<SwBridgeState>>,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let (result_map, object_proto) = {
        let mut state = shared.borrow_mut();
        check_cap(&state, "storage.read")?;
        state
            .bump_storage_op()
            .map_err(|err| EcmaError::RangeError(err.to_string()))?;
        let mut out = Map::new();
        populate_storage_get(vm, &state, args.first().copied(), &mut out)?;
        (Value::Object(out), state.object_proto)
    };
    json_to_js(vm, &result_map, object_proto)
}

fn populate_storage_get(
    vm: &Vm,
    state: &SwBridgeState,
    arg: Option<JsValue>,
    out: &mut Map<String, Value>,
) -> EcmaResult<()> {
    let Some(val) = arg else {
        copy_all_storage(state, out);
        return Ok(());
    };
    if val.is_nullish() {
        copy_all_storage(state, out);
        return Ok(());
    }
    if val.is_string() {
        let key = vm.format_value(val);
        if let Some(stored) = state.storage.get(&key) {
            out.insert(key, decode_stored_value(stored));
        }
        return Ok(());
    }
    let Some(handle) = val.as_handle() else {
        return Ok(());
    };
    match vm.heap.cell(handle) {
        Some(CellRef::Array(elems)) => {
            for elem in elems.iter() {
                let key = vm.format_value(*elem);
                if let Some(stored) = state.storage.get(&key) {
                    out.insert(key, decode_stored_value(stored));
                }
            }
        }
        Some(CellRef::Object(_)) => {
            if let Some(Value::Object(defaults)) =
                js_to_json(vm, val).map_err(EcmaError::TypeError)?
            {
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
        _ => {}
    }
    Ok(())
}

fn copy_all_storage(state: &SwBridgeState, out: &mut Map<String, Value>) {
    for (k, v) in &state.storage {
        out.insert(k.clone(), decode_stored_value(v));
    }
}

fn storage_local_set(
    vm: &Vm,
    shared: &Rc<RefCell<SwBridgeState>>,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let Some(items_val) = args.first().copied() else {
        return Err(EcmaError::TypeError(
            "storage.local.set requires an object argument".to_owned(),
        ));
    };
    let Some(Value::Object(items)) = js_to_json(vm, items_val).map_err(EcmaError::TypeError)?
    else {
        return Err(EcmaError::TypeError(
            "storage.local.set requires a JSON-serializable object".to_owned(),
        ));
    };
    let mut state = shared.borrow_mut();
    check_cap(&state, "storage.write")?;
    state
        .bump_storage_op()
        .map_err(|err| EcmaError::RangeError(err.to_string()))?;
    for (key, value) in items {
        let encoded = match value {
            Value::String(s) => s,
            other => other.to_string(),
        };
        state
            .write_storage(key, encoded)
            .map_err(|err| EcmaError::RangeError(err.to_string()))?;
    }
    Ok(JsValue::undefined())
}

fn storage_local_remove(
    vm: &Vm,
    shared: &Rc<RefCell<SwBridgeState>>,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let keys = collect_key_list(args.first().copied(), vm);
    let mut state = shared.borrow_mut();
    check_cap(&state, "storage.write")?;
    state
        .bump_storage_op()
        .map_err(|err| EcmaError::RangeError(err.to_string()))?;
    for key in keys {
        state.remove_storage(&key);
    }
    Ok(JsValue::undefined())
}

fn storage_local_clear(shared: &Rc<RefCell<SwBridgeState>>) -> EcmaResult<JsValue> {
    let mut state = shared.borrow_mut();
    check_cap(&state, "storage.write")?;
    state
        .bump_storage_op()
        .map_err(|err| EcmaError::RangeError(err.to_string()))?;
    state.clear_storage();
    Ok(JsValue::undefined())
}

fn tabs_query(
    vm: &mut Vm,
    shared: &Rc<RefCell<SwBridgeState>>,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let active_filter = args
        .first()
        .copied()
        .and_then(|v| js_to_json(vm, v).ok().flatten())
        .and_then(|v| v.get("active").and_then(Value::as_bool));
    let (tabs_json, object_proto) = {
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
        (Value::Array(filtered), state.object_proto)
    };
    json_to_js(vm, &tabs_json, object_proto)
}

fn tabs_send_message(
    vm: &mut Vm,
    shared: &Rc<RefCell<SwBridgeState>>,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let tab_id_val = args.first().copied().ok_or_else(|| {
        EcmaError::TypeError("tabs.sendMessage requires (tabId, message)".to_owned())
    })?;
    let tab_id_num = vm.to_number(tab_id_val);
    if !tab_id_num.is_finite()
        || tab_id_num < 0.0
        || tab_id_num.fract() != 0.0
        || tab_id_num > MAX_SAFE_INTEGER
    {
        return Err(EcmaError::RangeError(
            "tabs.sendMessage requires a non-negative safe integer tabId".to_owned(),
        ));
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let tab_id = tab_id_num as u64;
    let payload = args
        .get(1)
        .copied()
        .and_then(|v| js_to_json(vm, v).ok().flatten())
        .unwrap_or(Value::Null);
    let payload_len = serde_json::to_vec(&payload)
        .map_err(|err| EcmaError::Thrown(err.to_string()))?
        .len();
    if payload_len > MAX_MESSAGE_BYTES {
        return Err(EcmaError::RangeError(format!(
            "tabs.sendMessage payload exceeds {MAX_MESSAGE_BYTES} bytes"
        )));
    }
    let object_proto = {
        let mut state = shared.borrow_mut();
        check_cap(&state, "tabs.read")?;
        if state.outbound_tab_messages.len() >= MAX_OUTBOUND_TAB_MESSAGES {
            return Err(EcmaError::RangeError(format!(
                "tabs.sendMessage queue limit exceeded ({MAX_OUTBOUND_TAB_MESSAGES})"
            )));
        }
        state.outbound_tab_messages.push((tab_id, payload));
        state.object_proto
    };
    json_to_js(
        vm,
        &serde_json::json!({ "queued": true, "tabId": tab_id }),
        object_proto,
    )
}

fn dnr_get_dynamic_rules(vm: &mut Vm, shared: &Rc<RefCell<SwBridgeState>>) -> EcmaResult<JsValue> {
    let (rules_json, object_proto) = {
        let state = shared.borrow();
        check_cap(&state, "rules.reload")?;
        let val = serde_json::to_value(&state.dnr_rules)
            .map_err(|err| EcmaError::Thrown(err.to_string()))?;
        (val, state.object_proto)
    };
    json_to_js(vm, &rules_json, object_proto)
}

fn dnr_update_dynamic_rules(
    vm: &Vm,
    shared: &Rc<RefCell<SwBridgeState>>,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let Some(opts_val) = args.first().copied() else {
        return Err(EcmaError::TypeError(
            "updateDynamicRules requires an options object".to_owned(),
        ));
    };
    let Some(opts_json) = js_to_json(vm, opts_val).map_err(EcmaError::TypeError)? else {
        return Err(EcmaError::TypeError(
            "updateDynamicRules options must be JSON-serializable".to_owned(),
        ));
    };
    let remove_ids: Vec<u64> = opts_json
        .get("removeRuleIds")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(Value::as_u64).collect())
        .unwrap_or_default();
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
                    return Err(EcmaError::RangeError(format!(
                        "updateDynamicRules exceeds maximum rule count ({MAX_DNR_RULES})"
                    )));
                }
            }
            serde_json::from_value(val.clone()).map_err(|err| EcmaError::Thrown(err.to_string()))?
        }
        None => Vec::new(),
    };
    next_rules.extend(add_rules);
    let _compiled =
        compile_dnr_rules(&next_rules).map_err(|err| EcmaError::Thrown(err.to_string()))?;
    state.dnr_rules = next_rules;
    state.dnr_dirty = true;
    Ok(JsValue::undefined())
}

fn collect_key_list(arg: Option<JsValue>, vm: &Vm) -> Vec<String> {
    let Some(val) = arg else {
        return Vec::new();
    };
    if val.is_string() {
        return vec![vm.format_value(val)];
    }
    if let Some(handle) = val.as_handle()
        && let Some(elems) = vm.heap.array(handle)
    {
        return elems.iter().map(|e| vm.format_value(*e)).collect();
    }
    Vec::new()
}

fn decode_stored_value(raw: &str) -> Value {
    serde_json::from_str(raw).unwrap_or_else(|_| Value::String(raw.to_owned()))
}

pub(crate) fn json_to_js(
    vm: &mut Vm,
    value: &Value,
    object_proto: Option<Handle>,
) -> EcmaResult<JsValue> {
    match value {
        Value::Null => Ok(JsValue::null()),
        Value::Bool(b) => Ok(JsValue::from_bool(*b)),
        Value::Number(n) => {
            if let Some(i) = n.as_i64()
                && let Ok(small) = i32::try_from(i)
            {
                return Ok(JsValue::from_int(small));
            }
            Ok(Vm::number_to_value(n.as_f64().unwrap_or(f64::NAN)))
        }
        Value::String(s) => vm.heap.alloc_string(s.as_str()),
        Value::Array(items) => {
            let mut elems = Vec::with_capacity(items.len());
            for item in items {
                elems.push(json_to_js(vm, item, object_proto)?);
            }
            vm.heap.alloc_array(elems).map(JsValue::from_handle)
        }
        Value::Object(map) => {
            let obj = vm.heap.alloc_object(object_proto)?;
            for (k, v) in map {
                let js_v = json_to_js(vm, v, object_proto)?;
                let _ = vm.heap.set_property(obj, k, js_v, &mut vm.shapes)?;
            }
            Ok(JsValue::from_handle(obj))
        }
    }
}

pub(crate) fn js_to_json(vm: &Vm, value: JsValue) -> Result<Option<Value>, String> {
    js_to_json_depth(vm, value, 0)
}

fn js_to_json_depth(vm: &Vm, value: JsValue, depth: usize) -> Result<Option<Value>, String> {
    if depth > MAX_JSON_DEPTH {
        return Err("JSON nesting depth exceeded".to_owned());
    }
    if value.is_undefined() {
        return Ok(None);
    }
    if value.is_null() {
        return Ok(Some(Value::Null));
    }
    if let Some(b) = value.as_bool() {
        return Ok(Some(Value::Bool(b)));
    }
    if let Some(i) = value.as_int() {
        return Ok(Some(Value::Number(Number::from(i))));
    }
    if let Some(f) = value.as_f64() {
        let num = Number::from_f64(f).map_or(Value::Null, Value::Number);
        return Ok(Some(num));
    }
    let Some(handle) = value.as_handle() else {
        return Ok(None);
    };
    match vm.heap.cell(handle) {
        Some(CellRef::String(_)) => Ok(vm
            .heap
            .get_string(handle)
            .map(|s| Value::String(s.into_owned()))),
        Some(CellRef::Array(elems)) => {
            let mut out = Vec::with_capacity(elems.len());
            for elem in elems.iter() {
                let v =
                    js_to_json_depth(vm, *elem, depth.saturating_add(1))?.unwrap_or(Value::Null);
                out.push(v);
            }
            Ok(Some(Value::Array(out)))
        }
        Some(CellRef::Object(obj)) => {
            let mut map = Map::new();
            if let Some(dict) = obj.dict() {
                for (key, slot_val, desc) in &dict.entries {
                    if key.is_private() || desc.is_some_and(|d| !d.attrs.enumerable) {
                        continue;
                    }
                    if let Some(json_val) =
                        js_to_json_depth(vm, *slot_val, depth.saturating_add(1))?
                    {
                        map.insert(vm.shapes.key_name(*key).into_owned(), json_val);
                    }
                }
            } else {
                for (slot_idx, key) in vm.shapes.keys(obj.shape()).iter().enumerate() {
                    if key.is_private() {
                        continue;
                    }
                    let slot_u32 = u32::try_from(slot_idx).unwrap_or(u32::MAX);
                    if !vm.heap.is_enumerable_slot(handle, slot_u32, &vm.shapes) {
                        continue;
                    }
                    let key_name = vm.shapes.key_name(*key);
                    let slot_val = vm
                        .heap
                        .get_own_property(handle, &key_name, &vm.shapes)
                        .unwrap_or_else(JsValue::undefined);
                    if let Some(json_val) = js_to_json_depth(vm, slot_val, depth.saturating_add(1))?
                    {
                        map.insert(key_name.into_owned(), json_val);
                    }
                }
            }
            Ok(Some(Value::Object(map)))
        }
        Some(CellRef::BigInt(_)) => Err("Do not know how to serialize a BigInt".to_owned()),
        Some(CellRef::Function(_) | CellRef::NativeFn(_) | CellRef::Symbol(_)) | None => Ok(None),
        Some(_) => Ok(Some(Value::Object(Map::new()))),
    }
}
