//! In-realm asynchronous `window.indexedDB` backed by JSON-serialized records.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use boa_engine::object::ObjectInitializer;
use boa_engine::object::builtins::JsArray;
use boa_engine::property::Attribute;
use boa_engine::{
    Context, Finalize, JsArgs, JsData, JsNativeError, JsObject, JsResult, JsString, JsValue,
    NativeFunction, Trace, js_string,
};

use crate::js::dom_bridge::{check_string_limit, make_accessor_fn, with_bridge};
use crate::js::web_apis::make_dom_exception_error;
use crate::js::web_std::enqueue_microtask;

const MAX_DATABASES: usize = 32;
const MAX_STORES_PER_DB: usize = 64;
const MAX_RECORDS_PER_STORE: usize = 2_048;
const MAX_TOTAL_IDB_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Default)]
struct ObjectStoreState {
    key_path: Option<String>,
    records: BTreeMap<String, String>,
}

#[derive(Debug)]
struct DatabaseState {
    name: String,
    version: u64,
    stores: BTreeMap<String, ObjectStoreState>,
}

#[derive(Default, Trace, Finalize, JsData)]
struct IndexedDbStore {
    #[unsafe_ignore_trace]
    dbs: RefCell<BTreeMap<String, Rc<RefCell<DatabaseState>>>>,
    #[unsafe_ignore_trace]
    total_bytes: RefCell<usize>,
}

fn entry_bytes(key: &str, json: &str) -> usize {
    key.len().saturating_add(json.len())
}

fn subtract_total_bytes(context: &mut Context, bytes: usize) {
    if bytes == 0 {
        return;
    }
    if let Some(store) = context.get_data::<IndexedDbStore>()
        && let Ok(mut total) = store.total_bytes.try_borrow_mut()
    {
        *total = total.saturating_sub(bytes);
    }
}

#[derive(Clone, Trace, Finalize, JsData)]
struct DbHandle {
    #[unsafe_ignore_trace]
    db: Rc<RefCell<DatabaseState>>,
}

#[derive(Clone, Trace, Finalize, JsData)]
struct ObjectStoreHandle {
    #[unsafe_ignore_trace]
    db: Rc<RefCell<DatabaseState>>,
    #[unsafe_ignore_trace]
    store_name: String,
    #[unsafe_ignore_trace]
    readonly: bool,
}

#[derive(Clone, Trace, Finalize, JsData)]
struct RequestCallbackData {
    request: JsObject,
    result: JsValue,
    error: JsValue,
    #[unsafe_ignore_trace]
    is_upgrade: bool,
    #[unsafe_ignore_trace]
    is_error: bool,
}

/// Register `window.indexedDB` and global `indexedDB`.
pub(crate) fn install_indexed_db(context: &mut Context, window_obj: &JsObject) -> JsResult<()> {
    context.insert_data(IndexedDbStore::default());
    let factory = ObjectInitializer::new(context)
        .function(NativeFunction::from_fn_ptr(idb_open), js_string!("open"), 2)
        .function(
            NativeFunction::from_fn_ptr(idb_delete_database),
            js_string!("deleteDatabase"),
            1,
        )
        .build();
    let name = js_string!("indexedDB");
    let val = JsValue::from(factory);
    window_obj.set(name.clone(), val.clone(), false, context)?;
    context.register_global_property(name, val, Attribute::all())?;
    Ok(())
}

fn build_request_object(context: &mut Context) -> JsObject {
    ObjectInitializer::new(context)
        .property(
            js_string!("result"),
            JsValue::undefined(),
            Attribute::WRITABLE | Attribute::CONFIGURABLE | Attribute::ENUMERABLE,
        )
        .property(
            js_string!("error"),
            JsValue::null(),
            Attribute::WRITABLE | Attribute::CONFIGURABLE | Attribute::ENUMERABLE,
        )
        .property(
            js_string!("readyState"),
            JsString::from("pending"),
            Attribute::WRITABLE | Attribute::CONFIGURABLE | Attribute::ENUMERABLE,
        )
        .property(
            js_string!("onsuccess"),
            JsValue::null(),
            Attribute::WRITABLE | Attribute::CONFIGURABLE | Attribute::ENUMERABLE,
        )
        .property(
            js_string!("onerror"),
            JsValue::null(),
            Attribute::WRITABLE | Attribute::CONFIGURABLE | Attribute::ENUMERABLE,
        )
        .property(
            js_string!("onupgradeneeded"),
            JsValue::null(),
            Attribute::WRITABLE | Attribute::CONFIGURABLE | Attribute::ENUMERABLE,
        )
        .build()
}

fn build_event_for_request(request: &JsObject, event_type: &str, context: &mut Context) -> JsValue {
    ObjectInitializer::new(context)
        .property(
            js_string!("type"),
            JsString::from(event_type),
            Attribute::READONLY | Attribute::ENUMERABLE,
        )
        .property(
            js_string!("target"),
            request.clone(),
            Attribute::READONLY | Attribute::ENUMERABLE,
        )
        .build()
        .into()
}

fn invoke_handler(
    request: &JsObject,
    handler_prop: &str,
    event_type: &str,
    context: &mut Context,
) -> JsResult<()> {
    let handler = request.get(JsString::from(handler_prop), context)?;
    if let Some(cb) = handler.as_object().filter(|o| o.is_callable()) {
        let ev = build_event_for_request(request, event_type, context);
        cb.call(&JsValue::from(request.clone()), &[ev], context)?;
    }
    Ok(())
}

fn schedule_request_resolution(
    context: &mut Context,
    request: &JsObject,
    result: JsValue,
    error: JsValue,
    is_upgrade: bool,
    is_error: bool,
) -> JsResult<()> {
    let data = RequestCallbackData {
        request: request.clone(),
        result,
        error,
        is_upgrade,
        is_error,
    };
    let cb = boa_engine::object::FunctionObjectBuilder::new(
        context.realm(),
        NativeFunction::from_fn_ptr(fire_request_callback),
    )
    .name(js_string!("idbResolve"))
    .length(0)
    .build();
    let holder = ObjectInitializer::with_native_data(data, context).build();
    let cb_obj: JsObject = cb.into();
    let bind_fn = cb_obj.get(js_string!("bind"), context)?;
    let bound_val = bind_fn
        .as_object()
        .filter(|o| o.is_callable())
        .ok_or_else(|| JsNativeError::typ().with_message("Function.prototype.bind missing"))?
        .call(&JsValue::from(cb_obj), &[holder.into()], context)?;
    let bound_obj = bound_val
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("bound callback is not an object"))?;
    enqueue_microtask(context, bound_obj)
}

fn fire_request_callback(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let Some(holder) = this.as_object() else {
        return Ok(JsValue::undefined());
    };
    let Some(data) = holder.downcast_ref::<RequestCallbackData>() else {
        return Ok(JsValue::undefined());
    };
    let request = data.request.clone();
    let result = data.result.clone();
    let error = data.error.clone();
    let is_upgrade = data.is_upgrade;
    let is_error = data.is_error;

    request.set(js_string!("result"), result, false, context)?;
    request.set(js_string!("error"), error, false, context)?;
    request.set(
        js_string!("readyState"),
        JsString::from("done"),
        false,
        context,
    )?;

    if is_error {
        invoke_handler(&request, "onerror", "error", context)?;
        return Ok(JsValue::undefined());
    }
    if is_upgrade {
        invoke_handler(&request, "onupgradeneeded", "upgradeneeded", context)?;
    }
    invoke_handler(&request, "onsuccess", "success", context)?;
    Ok(JsValue::undefined())
}

fn stringify_value(value: &JsValue, context: &mut Context) -> JsResult<String> {
    let json_global = context.global_object().get(js_string!("JSON"), context)?;
    let stringify = json_global
        .as_object()
        .ok_or_else(|| JsNativeError::error().with_message("JSON object missing"))?
        .get(js_string!("stringify"), context)?;
    let Some(stringify_fn) = stringify.as_object().filter(|o| o.is_callable()) else {
        return Err(JsNativeError::error()
            .with_message("JSON.stringify missing")
            .into());
    };
    let encoded = stringify_fn.call(&json_global, std::slice::from_ref(value), context)?;
    if encoded.is_undefined() {
        return Ok("null".to_owned());
    }
    let text = encoded.to_string(context)?.to_std_string_escaped();
    let max_bytes = with_bridge(context, |state| state.limits.max_string_bytes)?;
    check_string_limit(&text, max_bytes, "indexedDB value")?;
    Ok(text)
}

fn parse_value(json: &str, context: &mut Context) -> JsResult<JsValue> {
    let json_global = context.global_object().get(js_string!("JSON"), context)?;
    let parse = json_global
        .as_object()
        .ok_or_else(|| JsNativeError::error().with_message("JSON object missing"))?
        .get(js_string!("parse"), context)?;
    let Some(parse_fn) = parse.as_object().filter(|o| o.is_callable()) else {
        return Ok(JsValue::undefined());
    };
    parse_fn.call(&json_global, &[JsString::from(json).into()], context)
}

fn build_db_object(db: Rc<RefCell<DatabaseState>>, context: &mut Context) -> JsObject {
    let name_get = make_accessor_fn(context, "get name", 0, db_get_name);
    let version_get = make_accessor_fn(context, "get version", 0, db_get_version);
    let acc_attrs = Attribute::CONFIGURABLE | Attribute::ENUMERABLE;
    ObjectInitializer::with_native_data(DbHandle { db }, context)
        .accessor(js_string!("name"), Some(name_get), None, acc_attrs)
        .accessor(js_string!("version"), Some(version_get), None, acc_attrs)
        .function(
            NativeFunction::from_fn_ptr(db_create_object_store),
            js_string!("createObjectStore"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(db_transaction),
            js_string!("transaction"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(db_close),
            js_string!("close"),
            0,
        )
        .build()
}

fn idb_open(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let name = args
        .get_or_undefined(0)
        .to_string(context)?
        .to_std_string_escaped();
    let max_bytes = with_bridge(context, |state| state.limits.max_string_bytes)?;
    check_string_limit(&name, max_bytes, "indexedDB name")?;
    let requested_version = match args.get(1) {
        Some(v) if !v.is_undefined() => {
            let num = v.to_number(context)?;
            if !num.is_finite() || num < 1.0 {
                return Err(JsNativeError::typ()
                    .with_message("indexedDB version must be a positive integer")
                    .into());
            }
            num.trunc() as u64
        }
        _ => 1,
    };

    let (db_rc, is_upgrade) = {
        let store = context
            .get_data::<IndexedDbStore>()
            .ok_or_else(|| JsNativeError::error().with_message("indexedDB store missing"))?;
        let mut dbs = store
            .dbs
            .try_borrow_mut()
            .map_err(|_| JsNativeError::error().with_message("indexedDB re-entrancy error"))?;
        if let Some(existing) = dbs.get(&name).cloned() {
            let mut guard = existing
                .try_borrow_mut()
                .map_err(|_| JsNativeError::error().with_message("indexedDB re-entrancy error"))?;
            let upgrade = requested_version > guard.version;
            if upgrade {
                guard.version = requested_version;
            }
            drop(guard);
            (existing, upgrade)
        } else {
            if dbs.len() >= MAX_DATABASES {
                return Err(JsNativeError::range()
                    .with_message("maximum indexedDB databases exceeded")
                    .into());
            }
            let created = Rc::new(RefCell::new(DatabaseState {
                name: name.clone(),
                version: requested_version,
                stores: BTreeMap::new(),
            }));
            dbs.insert(name, Rc::clone(&created));
            (created, true)
        }
    };

    let request = build_request_object(context);
    let db_obj = build_db_object(db_rc, context);
    schedule_request_resolution(
        context,
        &request,
        db_obj.into(),
        JsValue::null(),
        is_upgrade,
        false,
    )?;
    Ok(request.into())
}

fn idb_delete_database(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let name = args
        .get_or_undefined(0)
        .to_string(context)?
        .to_std_string_escaped();
    let mut removed_bytes = 0usize;
    if let Some(store) = context.get_data::<IndexedDbStore>()
        && let Ok(mut dbs) = store.dbs.try_borrow_mut()
        && let Some(removed_db) = dbs.remove(&name)
        && let Ok(guard) = removed_db.try_borrow()
    {
        for os in guard.stores.values() {
            for (k, v) in &os.records {
                removed_bytes = removed_bytes.saturating_add(entry_bytes(k, v));
            }
        }
    }
    subtract_total_bytes(context, removed_bytes);
    let request = build_request_object(context);
    schedule_request_resolution(
        context,
        &request,
        JsValue::undefined(),
        JsValue::null(),
        false,
        false,
    )?;
    Ok(request.into())
}

fn db_get_name(this: &JsValue, _args: &[JsValue], _context: &mut Context) -> JsResult<JsValue> {
    let db = require_db(this)?;
    let name = db
        .try_borrow()
        .map_err(|_| JsNativeError::error().with_message("indexedDB re-entrancy error"))?
        .name
        .clone();
    Ok(JsString::from(name).into())
}

fn db_get_version(this: &JsValue, _args: &[JsValue], _context: &mut Context) -> JsResult<JsValue> {
    let db = require_db(this)?;
    let version = db
        .try_borrow()
        .map_err(|_| JsNativeError::error().with_message("indexedDB re-entrancy error"))?
        .version;
    Ok(JsValue::from(version as f64))
}

fn db_create_object_store(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let db = require_db(this)?;
    let store_name = args
        .get_or_undefined(0)
        .to_string(context)?
        .to_std_string_escaped();
    let max_bytes = with_bridge(context, |state| state.limits.max_string_bytes)?;
    check_string_limit(&store_name, max_bytes, "objectStore name")?;
    let key_path = if let Some(opts) = args.get(1).and_then(JsValue::as_object) {
        let kp = opts.get(js_string!("keyPath"), context)?;
        if kp.is_undefined() || kp.is_null() {
            None
        } else {
            let s = kp.to_string(context)?.to_std_string_escaped();
            check_string_limit(&s, max_bytes, "indexedDB keyPath")?;
            Some(s)
        }
    } else {
        None
    };

    {
        let mut guard = db
            .try_borrow_mut()
            .map_err(|_| JsNativeError::error().with_message("indexedDB re-entrancy error"))?;
        if guard.stores.len() >= MAX_STORES_PER_DB && !guard.stores.contains_key(&store_name) {
            return Err(JsNativeError::range()
                .with_message("maximum indexedDB object stores exceeded")
                .into());
        }
        guard
            .stores
            .entry(store_name.clone())
            .or_insert_with(|| ObjectStoreState {
                key_path,
                records: BTreeMap::new(),
            });
    }
    Ok(build_object_store(db, store_name, false, context).into())
}

fn db_transaction(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let db = require_db(this)?;
    let mode = args
        .get(1)
        .filter(|v| !v.is_undefined())
        .map(|v| v.to_string(context).map(|s| s.to_std_string_escaped()))
        .transpose()?
        .unwrap_or_else(|| "readonly".to_owned());
    let tx_obj = ObjectInitializer::with_native_data(DbHandle { db }, context)
        .property(
            js_string!("mode"),
            JsString::from(mode),
            Attribute::READONLY | Attribute::ENUMERABLE,
        )
        .function(
            NativeFunction::from_fn_ptr(tx_object_store),
            js_string!("objectStore"),
            1,
        )
        .build();
    Ok(tx_obj.into())
}

fn db_close(_this: &JsValue, _args: &[JsValue], _context: &mut Context) -> JsResult<JsValue> {
    Ok(JsValue::undefined())
}

fn tx_object_store(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let db = require_db(this)?;
    let store_name = args
        .get_or_undefined(0)
        .to_string(context)?
        .to_std_string_escaped();
    let exists = db
        .try_borrow()
        .map_err(|_| JsNativeError::error().with_message("indexedDB re-entrancy error"))?
        .stores
        .contains_key(&store_name);
    if !exists {
        return Err(JsNativeError::error()
            .with_message(format!(
                "NotFoundError: object store '{store_name}' not found"
            ))
            .into());
    }
    let mode = this
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("invalid IDBTransaction receiver"))?
        .get(js_string!("mode"), context)?
        .to_string(context)?
        .to_std_string_escaped();
    let readonly = mode == "readonly";
    Ok(build_object_store(db, store_name, readonly, context).into())
}

fn build_object_store(
    db: Rc<RefCell<DatabaseState>>,
    store_name: String,
    readonly: bool,
    context: &mut Context,
) -> JsObject {
    let name_prop = store_name.clone();
    ObjectInitializer::with_native_data(
        ObjectStoreHandle {
            db,
            store_name,
            readonly,
        },
        context,
    )
    .property(
        js_string!("name"),
        JsString::from(name_prop),
        Attribute::READONLY | Attribute::ENUMERABLE,
    )
    .function(NativeFunction::from_fn_ptr(store_put), js_string!("put"), 2)
    .function(NativeFunction::from_fn_ptr(store_get), js_string!("get"), 1)
    .function(
        NativeFunction::from_fn_ptr(store_delete),
        js_string!("delete"),
        1,
    )
    .function(
        NativeFunction::from_fn_ptr(store_get_all),
        js_string!("getAll"),
        0,
    )
    .function(
        NativeFunction::from_fn_ptr(store_clear),
        js_string!("clear"),
        0,
    )
    .build()
}

fn store_put(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let (db, store_name, readonly) = require_store(this)?;
    if readonly {
        return Err(make_dom_exception_error(
            context,
            "Failed to execute 'put' on 'IDBObjectStore': The transaction is read-only.",
            "ReadOnlyError",
        ));
    }
    let val = args.get_or_undefined(0);
    let json = stringify_value(val, context)?;
    let key_path = db
        .try_borrow()
        .map_err(|_| JsNativeError::error().with_message("indexedDB re-entrancy error"))?
        .stores
        .get(&store_name)
        .and_then(|s| s.key_path.clone());

    let key = if let Some(explicit_key) = args.get(1).filter(|v| !v.is_undefined()) {
        explicit_key.to_string(context)?.to_std_string_escaped()
    } else if let Some(kp) = key_path {
        let obj = val.as_object().ok_or_else(|| {
            JsNativeError::typ().with_message("indexedDB put requires object for keyPath")
        })?;
        let key_val = obj.get(JsString::from(kp), context)?;
        key_val.to_string(context)?.to_std_string_escaped()
    } else {
        return Err(JsNativeError::typ()
            .with_message("indexedDB put requires a key or keyPath")
            .into());
    };
    let max_bytes = with_bridge(context, |state| state.limits.max_string_bytes)?;
    check_string_limit(&key, max_bytes, "indexedDB key")?;

    let new_bytes = entry_bytes(&key, &json);
    let (old_bytes, is_new_record, record_count) = {
        let guard = db
            .try_borrow()
            .map_err(|_| JsNativeError::error().with_message("indexedDB re-entrancy error"))?;
        let store = guard.stores.get(&store_name).ok_or_else(|| {
            JsNativeError::error().with_message("NotFoundError: object store missing")
        })?;
        let old = store
            .records
            .get(&key)
            .map_or(0, |prev| entry_bytes(&key, prev));
        (old, !store.records.contains_key(&key), store.records.len())
    };
    if is_new_record && record_count >= MAX_RECORDS_PER_STORE {
        return Err(JsNativeError::range()
            .with_message("maximum indexedDB records exceeded")
            .into());
    }
    let current_total = *context
        .get_data::<IndexedDbStore>()
        .ok_or_else(|| JsNativeError::error().with_message("indexedDB store missing"))?
        .total_bytes
        .try_borrow()
        .map_err(|_| JsNativeError::error().with_message("indexedDB re-entrancy error"))?;
    let next_total = current_total
        .saturating_sub(old_bytes)
        .saturating_add(new_bytes);
    if next_total > MAX_TOTAL_IDB_BYTES {
        return Err(make_dom_exception_error(
            context,
            "indexedDB storage quota exceeded",
            "QuotaExceededError",
        ));
    }
    {
        let mut guard = db
            .try_borrow_mut()
            .map_err(|_| JsNativeError::error().with_message("indexedDB re-entrancy error"))?;
        let store = guard.stores.get_mut(&store_name).ok_or_else(|| {
            JsNativeError::error().with_message("NotFoundError: object store missing")
        })?;
        store.records.insert(key.clone(), json);
    }
    if let Some(idb_store) = context.get_data::<IndexedDbStore>()
        && let Ok(mut total) = idb_store.total_bytes.try_borrow_mut()
    {
        *total = next_total;
    }
    let request = build_request_object(context);
    schedule_request_resolution(
        context,
        &request,
        JsString::from(key).into(),
        JsValue::null(),
        false,
        false,
    )?;
    Ok(request.into())
}

fn store_get(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let (db, store_name, _) = require_store(this)?;
    let key = args
        .get_or_undefined(0)
        .to_string(context)?
        .to_std_string_escaped();
    let found = db
        .try_borrow()
        .map_err(|_| JsNativeError::error().with_message("indexedDB re-entrancy error"))?
        .stores
        .get(&store_name)
        .and_then(|s| s.records.get(&key).cloned());
    let result = match found {
        Some(json) => parse_value(&json, context)?,
        None => JsValue::undefined(),
    };
    let request = build_request_object(context);
    schedule_request_resolution(context, &request, result, JsValue::null(), false, false)?;
    Ok(request.into())
}

fn store_delete(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let (db, store_name, readonly) = require_store(this)?;
    if readonly {
        return Err(make_dom_exception_error(
            context,
            "Failed to execute 'delete' on 'IDBObjectStore': The transaction is read-only.",
            "ReadOnlyError",
        ));
    }
    let key = args
        .get_or_undefined(0)
        .to_string(context)?
        .to_std_string_escaped();
    let removed_bytes = if let Ok(mut guard) = db.try_borrow_mut()
        && let Some(store) = guard.stores.get_mut(&store_name)
    {
        store
            .records
            .remove(&key)
            .map_or(0, |prev| entry_bytes(&key, &prev))
    } else {
        0
    };
    subtract_total_bytes(context, removed_bytes);
    let request = build_request_object(context);
    schedule_request_resolution(
        context,
        &request,
        JsValue::undefined(),
        JsValue::null(),
        false,
        false,
    )?;
    Ok(request.into())
}

fn store_get_all(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let (db, store_name, _) = require_store(this)?;
    let snapshot: Vec<String> = db
        .try_borrow()
        .map_err(|_| JsNativeError::error().with_message("indexedDB re-entrancy error"))?
        .stores
        .get(&store_name)
        .map(|s| s.records.values().cloned().collect())
        .unwrap_or_default();
    let arr = JsArray::new(context);
    for json in snapshot {
        let val = parse_value(&json, context)?;
        arr.push(val, context)?;
    }
    let request = build_request_object(context);
    schedule_request_resolution(context, &request, arr.into(), JsValue::null(), false, false)?;
    Ok(request.into())
}

fn store_clear(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let (db, store_name, readonly) = require_store(this)?;
    if readonly {
        return Err(make_dom_exception_error(
            context,
            "Failed to execute 'clear' on 'IDBObjectStore': The transaction is read-only.",
            "ReadOnlyError",
        ));
    }
    let removed_bytes = if let Ok(mut guard) = db.try_borrow_mut()
        && let Some(store) = guard.stores.get_mut(&store_name)
    {
        let bytes: usize = store.records.iter().map(|(k, v)| entry_bytes(k, v)).sum();
        store.records.clear();
        bytes
    } else {
        0
    };
    subtract_total_bytes(context, removed_bytes);
    let request = build_request_object(context);
    schedule_request_resolution(
        context,
        &request,
        JsValue::undefined(),
        JsValue::null(),
        false,
        false,
    )?;
    Ok(request.into())
}

fn require_db(this: &JsValue) -> JsResult<Rc<RefCell<DatabaseState>>> {
    let obj = this
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("invalid IDBDatabase receiver"))?;
    let handle = obj
        .downcast_ref::<DbHandle>()
        .ok_or_else(|| JsNativeError::typ().with_message("invalid IDBDatabase receiver"))?;
    Ok(Rc::clone(&handle.db))
}

fn require_store(this: &JsValue) -> JsResult<(Rc<RefCell<DatabaseState>>, String, bool)> {
    let obj = this
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("invalid IDBObjectStore receiver"))?;
    let handle = obj
        .downcast_ref::<ObjectStoreHandle>()
        .ok_or_else(|| JsNativeError::typ().with_message("invalid IDBObjectStore receiver"))?;
    Ok((
        Rc::clone(&handle.db),
        handle.store_name.clone(),
        handle.readonly,
    ))
}
