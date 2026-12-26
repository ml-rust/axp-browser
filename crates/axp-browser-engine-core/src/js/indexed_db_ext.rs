//! Extended `indexedDB` APIs (`IDBKeyRange`, `IDBIndex`, `IDBTransaction` lifecycle,
//! `add`, `count`, `deleteObjectStore`, and IPC wire seeding/op draining).

use std::any::Any;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use axp_browser_ipc::{MAX_IDB_OPS_PER_REPLY, WireIdbDbSeed, WireIdbOp};
use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use super::{
    DatabaseState, IndexedDbStore, MAX_DATABASES, MAX_RECORDS_PER_STORE, MAX_STORES_PER_DB,
    MAX_TOTAL_IDB_BYTES, ObjectStoreState, build_request_object, dispatch_idb_event, entry_bytes,
    parse_value, require_db, require_store, resolve_put_key, schedule_request_resolution,
    stringify_value, subtract_total_bytes,
};
use crate::js::dom_bridge::{check_string_limit, with_bridge};
use crate::js::ecmar_rt::{
    alloc_array, arg, arg_bool, arg_str, define_accessor, define_ctor_meta, define_method,
    define_readonly_prop, define_to_string_tag, dom_exception, get_prop, get_this_data,
    get_vm_data, get_vm_data_mut, install_host_data_object, js_bool, js_null, js_num, js_str,
    js_undef, pin_internal_gc_root, range_error, set_prop, set_vm_data, type_error,
};
use crate::js::iframe_lifecycle::active_doc_id;

const MAX_PENDING_IDB_OPS_QUEUE: usize = 2_048;

/// Host data backing an `IDBKeyRange` instance.
#[derive(Clone, Debug)]
struct KeyRangeData {
    lower: Option<String>,
    upper: Option<String>,
    lower_open: bool,
    upper_open: bool,
}

impl KeyRangeData {
    fn includes_key(&self, key: &str) -> bool {
        if let Some(low) = &self.lower {
            let cmp = key.cmp(low.as_str());
            if cmp == std::cmp::Ordering::Less
                || (self.lower_open && cmp == std::cmp::Ordering::Equal)
            {
                return false;
            }
        }
        if let Some(high) = &self.upper {
            let cmp = key.cmp(high.as_str());
            if cmp == std::cmp::Ordering::Greater
                || (self.upper_open && cmp == std::cmp::Ordering::Equal)
            {
                return false;
            }
        }
        true
    }
}

impl HostData for KeyRangeData {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

/// Host data backing an `IDBIndex` instance.
#[derive(Clone)]
struct IndexHandle {
    db: Rc<RefCell<DatabaseState>>,
    store_name: String,
    key_path: String,
}

impl HostData for IndexHandle {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

/// Record an outbound IndexedDB mutation op for IPC persistence.
pub(super) fn record_idb_op(vm: &mut Vm, op: WireIdbOp) {
    if let Some(store) = get_vm_data_mut::<IndexedDbStore>(vm)
        && !store.seeding
        && store.pending_ops.len() < MAX_PENDING_IDB_OPS_QUEUE
    {
        store.pending_ops.push_back(op);
    }
}

/// Serialize an object store schema into compact JSON bytes for IPC persistence.
pub(super) fn encode_store_schema(
    key_path: Option<&str>,
    indexes: &BTreeMap<String, String>,
) -> Vec<u8> {
    let mut obj = serde_json::Map::new();
    match key_path {
        Some(kp) => {
            obj.insert(
                "keyPath".to_owned(),
                serde_json::Value::String(kp.to_owned()),
            );
        }
        None => {
            obj.insert("keyPath".to_owned(), serde_json::Value::Null);
        }
    }
    if !indexes.is_empty() {
        let mut idx_map = serde_json::Map::new();
        for (name, kp) in indexes {
            idx_map.insert(name.clone(), serde_json::Value::String(kp.clone()));
        }
        obj.insert("indexes".to_owned(), serde_json::Value::Object(idx_map));
    }
    serde_json::to_vec(&serde_json::Value::Object(obj)).unwrap_or_default()
}

fn decode_store_schema(schema_json: &[u8]) -> (Option<String>, BTreeMap<String, String>) {
    let Ok(val) = serde_json::from_slice::<serde_json::Value>(schema_json) else {
        return (None, BTreeMap::new());
    };
    let key_path = val
        .get("keyPath")
        .and_then(|v| v.as_str())
        .map(str::to_owned);
    let mut indexes = BTreeMap::new();
    if let Some(map) = val.get("indexes").and_then(|v| v.as_object()) {
        for (name, kp) in map {
            if let Some(kp_str) = kp.as_str() {
                indexes.insert(name.clone(), kp_str.to_owned());
            }
        }
    }
    (key_path, indexes)
}

/// Hydrate origin-scoped IndexedDB databases, stores, schemas, and records from IPC seeds.
///
/// Does not emit outbound [`WireIdbOp`]s.
pub(crate) fn seed_idb_from_wire(vm: &mut Vm, origin: &str, seeds: &[WireIdbDbSeed]) {
    let Some(store) = get_vm_data_mut::<IndexedDbStore>(vm) else {
        return;
    };
    store.seeding = true;
    for seed in seeds.iter().take(MAX_DATABASES) {
        let db_key = (origin.to_owned(), seed.name.clone());
        let db_rc = store.dbs.entry(db_key).or_insert_with(|| {
            Rc::new(RefCell::new(DatabaseState {
                name: seed.name.clone(),
                version: seed.version,
                stores: BTreeMap::new(),
            }))
        });
        if let Ok(mut guard) = db_rc.try_borrow_mut() {
            if seed.version > guard.version {
                guard.version = seed.version;
            }
            for (store_name, schema_json) in seed.stores.iter().take(MAX_STORES_PER_DB) {
                let (key_path, indexes) = decode_store_schema(schema_json);
                guard
                    .stores
                    .entry(store_name.clone())
                    .or_insert_with(|| ObjectStoreState {
                        key_path,
                        indexes,
                        records: BTreeMap::new(),
                    });
            }
            for (store_name, key, value_bytes) in &seed.records {
                if store.total_bytes >= MAX_TOTAL_IDB_BYTES {
                    break;
                }
                let os = guard
                    .stores
                    .entry(store_name.clone())
                    .or_insert_with(ObjectStoreState::default);
                if os.records.len() >= MAX_RECORDS_PER_STORE && !os.records.contains_key(key) {
                    continue;
                }
                let json = String::from_utf8_lossy(value_bytes).into_owned();
                let new_bytes = entry_bytes(key, &json);
                let old_bytes = os.records.get(key).map_or(0, |prev| entry_bytes(key, prev));
                let next_total = store
                    .total_bytes
                    .saturating_sub(old_bytes)
                    .saturating_add(new_bytes);
                if next_total <= MAX_TOTAL_IDB_BYTES {
                    os.records.insert(key.clone(), json);
                    store.total_bytes = next_total;
                }
            }
        }
    }
    store.seeding = false;
}

/// Drain up to [`MAX_IDB_OPS_PER_REPLY`] queued outbound IndexedDB mutation ops in FIFO order.
pub(crate) fn take_pending_idb_ops(vm: &mut Vm) -> Vec<WireIdbOp> {
    let Some(store) = get_vm_data_mut::<IndexedDbStore>(vm) else {
        return Vec::new();
    };
    let count = store.pending_ops.len().min(MAX_IDB_OPS_PER_REPLY);
    store.pending_ops.drain(..count).collect()
}

#[derive(Clone, Copy)]
struct KeyRangeProto(Handle);

impl HostData for KeyRangeProto {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

fn require_key_range_data(vm: &Vm, this: JsValue) -> EcmaResult<KeyRangeData> {
    get_this_data::<KeyRangeData>(vm, this)
        .cloned()
        .ok_or_else(|| type_error("invalid IDBKeyRange receiver"))
}

fn kr_get_lower(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let data = require_key_range_data(vm, this)?;
    match &data.lower {
        Some(s) => js_str(vm, s),
        None => Ok(js_undef()),
    }
}

fn kr_get_upper(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let data = require_key_range_data(vm, this)?;
    match &data.upper {
        Some(s) => js_str(vm, s),
        None => Ok(js_undef()),
    }
}

fn kr_get_lower_open(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    Ok(js_bool(require_key_range_data(vm, this)?.lower_open))
}

fn kr_get_upper_open(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    Ok(js_bool(require_key_range_data(vm, this)?.upper_open))
}

/// Install the global `IDBKeyRange` constructor interface.
pub(super) fn install_idb_key_range(vm: &mut Vm, window_obj: Handle) -> EcmaResult<()> {
    let (ctor_h, proto_h) = vm.create_constructor(Box::new(super::ctors::illegal_idb_ctor))?;
    define_method(vm, ctor_h, "only", Box::new(kr_only))?;
    define_method(vm, ctor_h, "lowerBound", Box::new(kr_lower_bound))?;
    define_method(vm, ctor_h, "upperBound", Box::new(kr_upper_bound))?;
    define_method(vm, ctor_h, "bound", Box::new(kr_bound))?;
    define_accessor(vm, proto_h, "lower", Some(Box::new(kr_get_lower)), None)?;
    define_accessor(vm, proto_h, "upper", Some(Box::new(kr_get_upper)), None)?;
    define_accessor(
        vm,
        proto_h,
        "lowerOpen",
        Some(Box::new(kr_get_lower_open)),
        None,
    )?;
    define_accessor(
        vm,
        proto_h,
        "upperOpen",
        Some(Box::new(kr_get_upper_open)),
        None,
    )?;
    define_method(vm, proto_h, "includes", Box::new(kr_includes))?;
    let val = JsValue::from_handle(ctor_h);
    define_ctor_meta(vm, ctor_h, "IDBKeyRange", 0)?;
    define_to_string_tag(vm, proto_h, "IDBKeyRange")?;
    let _ = vm.define_property(
        proto_h,
        "constructor",
        val,
        ecmar::PropertyAttributes::new(true, false, true),
    );
    let _ = vm.set_property(val, "prototype", JsValue::from_handle(proto_h));
    set_prop(vm, window_obj, "IDBKeyRange", val)?;
    vm.set_global("IDBKeyRange", val);
    pin_internal_gc_root(vm, proto_h);
    set_vm_data(vm, KeyRangeProto(proto_h));
    Ok(())
}

fn build_key_range(vm: &mut Vm, data: KeyRangeData) -> EcmaResult<JsValue> {
    let proto = get_vm_data::<KeyRangeProto>(vm)
        .map(|p| p.0)
        .or_else(|| vm.object_proto());
    let obj = install_host_data_object(vm, proto, data)?;
    Ok(JsValue::from_handle(obj))
}

fn kr_only(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let key = arg_str(vm, args, 0);
    build_key_range(
        vm,
        KeyRangeData {
            lower: Some(key.clone()),
            upper: Some(key),
            lower_open: false,
            upper_open: false,
        },
    )
}

fn kr_lower_bound(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let lower = arg_str(vm, args, 0);
    let lower_open = arg_bool(vm, args, 1);
    build_key_range(
        vm,
        KeyRangeData {
            lower: Some(lower),
            upper: None,
            lower_open,
            upper_open: false,
        },
    )
}

fn kr_upper_bound(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let upper = arg_str(vm, args, 0);
    let upper_open = arg_bool(vm, args, 1);
    build_key_range(
        vm,
        KeyRangeData {
            lower: None,
            upper: Some(upper),
            lower_open: false,
            upper_open,
        },
    )
}

fn kr_bound(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let lower = arg_str(vm, args, 0);
    let upper = arg_str(vm, args, 1);
    let lower_open = arg_bool(vm, args, 2);
    let upper_open = arg_bool(vm, args, 3);
    if lower > upper || (lower == upper && (lower_open || upper_open)) {
        return Err(dom_exception(
            "DataError",
            "IDBKeyRange.bound: lower key is greater than upper key.",
        ));
    }
    build_key_range(
        vm,
        KeyRangeData {
            lower: Some(lower),
            upper: Some(upper),
            lower_open,
            upper_open,
        },
    )
}

fn kr_includes(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let data = get_this_data::<KeyRangeData>(vm, this)
        .ok_or_else(|| type_error("invalid IDBKeyRange receiver"))?;
    let key = arg_str(vm, args, 0);
    Ok(js_bool(data.includes_key(&key)))
}

fn key_matches_query(vm: &Vm, key: &str, query: JsValue) -> bool {
    if query.is_nullish() {
        return true;
    }
    if let Some(h) = query.as_handle()
        && let Some(kr) = vm.host_data::<KeyRangeData>(h)
    {
        return kr.includes_key(key);
    }
    key == vm.format_value(query)
}

/// Getter for `IDBDatabase.objectStoreNames`.
pub(super) fn db_object_store_names(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let db = require_db(vm, this)?;
    let names: Vec<String> = db
        .try_borrow()
        .map_err(|_| type_error("indexedDB re-entrancy error"))?
        .stores
        .keys()
        .cloned()
        .collect();
    let mut items = Vec::with_capacity(names.len());
    for name in names {
        items.push(js_str(vm, &name)?);
    }
    Ok(JsValue::from_handle(alloc_array(vm, items)?))
}

/// Implementation of `IDBDatabase.deleteObjectStore(name)`.
pub(super) fn db_delete_object_store(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let db = require_db(vm, this)?;
    let store_name = arg_str(vm, args, 0);
    let (db_name, removed_bytes) = {
        let mut guard = db
            .try_borrow_mut()
            .map_err(|_| type_error("indexedDB re-entrancy error"))?;
        let Some(removed) = guard.stores.remove(&store_name) else {
            return Err(dom_exception(
                "NotFoundError",
                &format!("object store '{store_name}' not found"),
            ));
        };
        let bytes: usize = removed.records.iter().map(|(k, v)| entry_bytes(k, v)).sum();
        (guard.name.clone(), bytes)
    };
    subtract_total_bytes(vm, removed_bytes);
    record_idb_op(
        vm,
        WireIdbOp::DeleteDb {
            name: format!("{db_name}\0{store_name}"),
        },
    );
    Ok(js_undef())
}

/// Implementation of `IDBObjectStore.add(value, key?)`.
pub(super) fn store_add(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let (db, store_name, readonly) = require_store(vm, this)?;
    if readonly {
        return Err(dom_exception(
            "ReadOnlyError",
            "Failed to execute 'add' on 'IDBObjectStore': The transaction is read-only.",
        ));
    }
    let val = arg(args, 0);
    let json = stringify_value(vm, val)?;
    let key_path = db
        .try_borrow()
        .map_err(|_| type_error("indexedDB re-entrancy error"))?
        .stores
        .get(&store_name)
        .and_then(|s| s.key_path.clone());
    let key = resolve_put_key(vm, val, arg(args, 1), key_path)?;
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    check_string_limit(&key, max_bytes, "indexedDB key")?;

    let (exists, record_count) = {
        let guard = db
            .try_borrow()
            .map_err(|_| type_error("indexedDB re-entrancy error"))?;
        let store = guard
            .stores
            .get(&store_name)
            .ok_or_else(|| dom_exception("NotFoundError", "object store missing"))?;
        (store.records.contains_key(&key), store.records.len())
    };
    if exists {
        let req = build_request_object(vm)?;
        let err = crate::js::ecmar_rt::make_dom_exception_obj(
            vm,
            "ConstraintError",
            "Key already exists in the object store.",
        )?;
        schedule_request_resolution(vm, req, js_undef(), err, false, true)?;
        return Ok(JsValue::from_handle(req));
    }
    if record_count >= MAX_RECORDS_PER_STORE {
        return Err(range_error("maximum indexedDB records exceeded"));
    }
    let new_bytes = entry_bytes(&key, &json);
    let current_total = get_vm_data::<IndexedDbStore>(vm)
        .ok_or_else(|| type_error("indexedDB store missing"))?
        .total_bytes;
    let next_total = current_total.saturating_add(new_bytes);
    if next_total > MAX_TOTAL_IDB_BYTES {
        return Err(dom_exception(
            "QuotaExceededError",
            "indexedDB storage quota exceeded",
        ));
    }
    let db_name = {
        let mut guard = db
            .try_borrow_mut()
            .map_err(|_| type_error("indexedDB re-entrancy error"))?;
        let store = guard
            .stores
            .get_mut(&store_name)
            .ok_or_else(|| dom_exception("NotFoundError", "object store missing"))?;
        store.records.insert(key.clone(), json.clone());
        guard.name.clone()
    };
    if let Some(idb_store) = get_vm_data_mut::<IndexedDbStore>(vm) {
        idb_store.total_bytes = next_total;
    }
    record_idb_op(
        vm,
        WireIdbOp::Put {
            db: db_name,
            store: store_name,
            key: key.clone(),
            value: json.into_bytes(),
        },
    );
    let request = build_request_object(vm)?;
    let key_val = js_str(vm, &key)?;
    schedule_request_resolution(vm, request, key_val, js_null(), false, false)?;
    Ok(JsValue::from_handle(request))
}

/// Implementation of `IDBObjectStore.count(query?)`.
pub(super) fn store_count(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let (db, store_name, _) = require_store(vm, this)?;
    let query = arg(args, 0);
    let count = {
        let guard = db
            .try_borrow()
            .map_err(|_| type_error("indexedDB re-entrancy error"))?;
        guard
            .stores
            .get(&store_name)
            .map(|s| {
                s.records
                    .keys()
                    .filter(|k| key_matches_query(vm, k, query))
                    .count()
            })
            .unwrap_or(0)
    };
    let request = build_request_object(vm)?;
    schedule_request_resolution(vm, request, js_num(count as f64), js_null(), false, false)?;
    Ok(JsValue::from_handle(request))
}

/// Getter for `IDBObjectStore.indexNames`.
pub(super) fn store_index_names(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let (db, store_name, _) = require_store(vm, this)?;
    let names: Vec<String> = db
        .try_borrow()
        .map_err(|_| type_error("indexedDB re-entrancy error"))?
        .stores
        .get(&store_name)
        .map(|s| s.indexes.keys().cloned().collect())
        .unwrap_or_default();
    let mut items = Vec::with_capacity(names.len());
    for name in names {
        items.push(js_str(vm, &name)?);
    }
    Ok(JsValue::from_handle(alloc_array(vm, items)?))
}

/// Implementation of `IDBObjectStore.createIndex(name, keyPath, opts?)`.
pub(super) fn store_create_index(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let (db, store_name, _) = require_store(vm, this)?;
    let index_name = arg_str(vm, args, 0);
    let key_path = arg_str(vm, args, 1);
    let (db_name, schema_bytes) = {
        let mut guard = db
            .try_borrow_mut()
            .map_err(|_| type_error("indexedDB re-entrancy error"))?;
        let store = guard
            .stores
            .get_mut(&store_name)
            .ok_or_else(|| dom_exception("NotFoundError", "object store missing"))?;
        store.indexes.insert(index_name.clone(), key_path.clone());
        let schema = encode_store_schema(store.key_path.as_deref(), &store.indexes);
        (guard.name.clone(), schema)
    };
    record_idb_op(
        vm,
        WireIdbOp::CreateStore {
            db: db_name,
            store: store_name.clone(),
            schema_json: schema_bytes,
        },
    );
    Ok(JsValue::from_handle(build_index_object(
        vm, db, store_name, index_name, key_path,
    )?))
}

/// Implementation of `IDBObjectStore.index(name)`.
pub(super) fn store_index(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let (db, store_name, _) = require_store(vm, this)?;
    let index_name = arg_str(vm, args, 0);
    let key_path = db
        .try_borrow()
        .map_err(|_| type_error("indexedDB re-entrancy error"))?
        .stores
        .get(&store_name)
        .and_then(|s| s.indexes.get(&index_name).cloned())
        .ok_or_else(|| {
            dom_exception("NotFoundError", &format!("index '{index_name}' not found"))
        })?;
    Ok(JsValue::from_handle(build_index_object(
        vm, db, store_name, index_name, key_path,
    )?))
}

fn build_index_object(
    vm: &mut Vm,
    db: Rc<RefCell<DatabaseState>>,
    store_name: String,
    index_name: String,
    key_path: String,
) -> EcmaResult<Handle> {
    let name_str = index_name.clone();
    let kp_str = key_path.clone();
    let _ = index_name;
    let obj = install_host_data_object(
        vm,
        vm.object_proto(),
        IndexHandle {
            db,
            store_name,
            key_path,
        },
    )?;
    let name_val = js_str(vm, &name_str)?;
    let kp_val = js_str(vm, &kp_str)?;
    define_readonly_prop(vm, obj, "name", name_val)?;
    define_readonly_prop(vm, obj, "keyPath", kp_val)?;
    define_method(vm, obj, "get", Box::new(index_get))?;
    define_method(vm, obj, "getAll", Box::new(index_get_all))?;
    define_method(vm, obj, "count", Box::new(index_count))?;
    Ok(obj)
}

fn extract_index_key(json: &str, key_path: &str) -> Option<String> {
    let val = serde_json::from_str::<serde_json::Value>(json).ok()?;
    let mut cur = &val;
    for part in key_path.split('.') {
        cur = cur.get(part)?;
    }
    match cur {
        serde_json::Value::String(s) => Some(s.clone()),
        serde_json::Value::Number(n) => Some(n.to_string()),
        serde_json::Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn require_index(vm: &Vm, this: JsValue) -> EcmaResult<IndexHandle> {
    get_this_data::<IndexHandle>(vm, this)
        .cloned()
        .ok_or_else(|| type_error("invalid IDBIndex receiver"))
}

fn index_get(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let idx = require_index(vm, this)?;
    let query = arg(args, 0);
    let found = {
        let guard = idx
            .db
            .try_borrow()
            .map_err(|_| type_error("indexedDB re-entrancy error"))?;
        guard.stores.get(&idx.store_name).and_then(|s| {
            s.records
                .values()
                .find(|json| {
                    extract_index_key(json, &idx.key_path)
                        .is_some_and(|ik| key_matches_query(vm, &ik, query))
                })
                .cloned()
        })
    };
    let result = match found {
        Some(json) => parse_value(vm, &json)?,
        None => js_undef(),
    };
    let req = build_request_object(vm)?;
    schedule_request_resolution(vm, req, result, js_null(), false, false)?;
    Ok(JsValue::from_handle(req))
}

fn index_get_all(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let idx = require_index(vm, this)?;
    let query = arg(args, 0);
    let matched: Vec<String> = {
        let guard = idx
            .db
            .try_borrow()
            .map_err(|_| type_error("indexedDB re-entrancy error"))?;
        guard
            .stores
            .get(&idx.store_name)
            .map(|s| {
                s.records
                    .values()
                    .filter(|json| {
                        extract_index_key(json, &idx.key_path)
                            .is_some_and(|ik| key_matches_query(vm, &ik, query))
                    })
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    };
    let mut items = Vec::with_capacity(matched.len());
    for json in matched {
        items.push(parse_value(vm, &json)?);
    }
    let arr = alloc_array(vm, items)?;
    let req = build_request_object(vm)?;
    schedule_request_resolution(vm, req, JsValue::from_handle(arr), js_null(), false, false)?;
    Ok(JsValue::from_handle(req))
}

fn index_count(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let idx = require_index(vm, this)?;
    let query = arg(args, 0);
    let count = {
        let guard = idx
            .db
            .try_borrow()
            .map_err(|_| type_error("indexedDB re-entrancy error"))?;
        guard
            .stores
            .get(&idx.store_name)
            .map(|s| {
                s.records
                    .values()
                    .filter(|json| {
                        extract_index_key(json, &idx.key_path)
                            .is_some_and(|ik| key_matches_query(vm, &ik, query))
                    })
                    .count()
            })
            .unwrap_or(0)
    };
    let req = build_request_object(vm)?;
    schedule_request_resolution(vm, req, js_num(count as f64), js_null(), false, false)?;
    Ok(JsValue::from_handle(req))
}

/// Implementation of `IDBTransaction.abort()`.
pub(super) fn tx_abort(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let this_h = this
        .as_handle()
        .ok_or_else(|| type_error("invalid IDBTransaction receiver"))?;
    set_prop(vm, this_h, "__aborted", js_bool(true))?;
    let doc_id = active_doc_id(vm);
    let _ = dispatch_idb_event(vm, doc_id, this_h, "onabort", "abort", None);
    Ok(js_undef())
}

/// Schedule an `oncomplete` (or skipped if aborted) event on `tx_obj` as a macrotask.
pub(super) fn schedule_tx_complete(vm: &mut Vm, tx_obj: Handle) -> EcmaResult<()> {
    let doc_id = active_doc_id(vm);
    let cb = vm.alloc_host_method(Box::new(move |vm: &mut Vm, _this, _args| {
        let aborted = get_prop(vm, tx_obj, "__aborted")
            .ok()
            .is_some_and(|v| v.as_bool() == Some(true));
        if !aborted {
            let _ = dispatch_idb_event(vm, doc_id, tx_obj, "oncomplete", "complete", None);
        }
        Ok(js_undef())
    }))?;
    crate::js::web_apis::push_zero_delay_task(vm, cb, None)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::dom::parse_html_chunked;
    use crate::js::dom_bridge::FetchCacheMap;
    use crate::js::{JsLimits, eval_script_on_dom_with_fetch};

    #[test]
    fn idb_add_count_index_keyrange_and_names() {
        let mut dom = parse_html_chunked("<html><body><div id='out'></div></body></html>");
        let cache = FetchCacheMap::default();
        let script = r#"
            const req = indexedDB.open('appdb', 1);
            req.onupgradeneeded = (e) => {
                const db = e.target.result;
                const os = db.createObjectStore('items', { keyPath: 'id' });
                os.createIndex('byCat', 'cat');
                document.getElementById('out').textContent += 'stores:' + db.objectStoreNames.join(',') + ';';
                document.getElementById('out').textContent += 'idx:' + os.indexNames.join(',') + ';';
            };
            req.onsuccess = (e) => {
                const db = e.target.result;
                const tx = db.transaction('items', 'readwrite');
                const os = tx.objectStore('items');
                os.add({ id: 'a', cat: 'fruit', val: 1 });
                os.add({ id: 'b', cat: 'veg', val: 2 });
                os.add({ id: 'c', cat: 'fruit', val: 3 });
                os.count().onsuccess = (ev) => {
                    document.getElementById('out').textContent += 'cnt:' + ev.target.result + ';';
                };
                const range = IDBKeyRange.bound('a', 'b', false, false);
                os.count(range).onsuccess = (ev) => {
                    document.getElementById('out').textContent += 'rng:' + ev.target.result + ';';
                };
                os.index('byCat').count('fruit').onsuccess = (ev) => {
                    document.getElementById('out').textContent += 'icnt:' + ev.target.result + ';';
                };
                os.index('byCat').get('veg').onsuccess = (ev) => {
                    document.getElementById('out').textContent += 'iget:' + ev.target.result.id + ';';
                };
                tx.oncomplete = () => {
                    document.getElementById('out').textContent += 'done';
                };
            };
        "#;
        let (_out, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://example.test/"),
            JsLimits::default(),
            &cache,
            None,
        );
        assert!(err.is_none(), "unexpected error: {err:?}");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .map(|s| s.slot_index)
            .unwrap_or(0);
        let text = dom.text_content(out_slot);
        assert!(text.contains("stores:items;"), "got: {text}");
        assert!(text.contains("idx:byCat;"), "got: {text}");
        assert!(text.contains("cnt:3;"), "got: {text}");
        assert!(text.contains("rng:2;"), "got: {text}");
        assert!(text.contains("icnt:2;"), "got: {text}");
        assert!(text.contains("iget:b;"), "got: {text}");
    }
}
