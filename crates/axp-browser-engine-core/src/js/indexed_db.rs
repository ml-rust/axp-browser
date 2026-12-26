//! In-realm asynchronous `window.indexedDB` backed by JSON-serialized records.

use std::any::Any;
use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::rc::Rc;

use axp_browser_ipc::WireIdbOp;
use ecmar::heap::CellRef;

#[path = "indexed_db_ctors.rs"]
mod ctors;
#[path = "indexed_db_ext.rs"]
mod ext;

use ctors::{
    build_request_with_proto, build_versionchange_tx, dispatch_idb_event, idb_databases,
    idb_protos, install_idb_ctors, parse_value, stringify_value,
};
use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};
pub(crate) use ext::{seed_idb_from_wire, take_pending_idb_ops};

use crate::js::dom_bridge::{check_string_limit, with_bridge};
use crate::js::ecmar_rt::{
    alloc_array, alloc_object, arg, arg_f64, arg_str, define_accessor, define_method,
    define_readonly_prop, dom_exception, get_prop, get_this_data, get_vm_data, get_vm_data_mut,
    install_host_data_object, js_null, js_num, js_str, js_undef, pin_internal_gc_root, range_error,
    set_prop, set_vm_data, throw_dom_exception, type_error,
};
use crate::js::iframe_lifecycle::active_doc_id;

const MAX_DATABASES: usize = 32;
const MAX_STORES_PER_DB: usize = 64;
const MAX_RECORDS_PER_STORE: usize = 2_048;
const MAX_TOTAL_IDB_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Default)]
struct ObjectStoreState {
    key_path: Option<String>,
    indexes: BTreeMap<String, String>,
    records: BTreeMap<String, String>,
}

#[derive(Debug)]
struct DatabaseState {
    name: String,
    version: u64,
    stores: BTreeMap<String, ObjectStoreState>,
}

#[derive(Default)]
struct IndexedDbStore {
    dbs: BTreeMap<(String, String), Rc<RefCell<DatabaseState>>>,
    total_bytes: usize,
    pending_ops: VecDeque<WireIdbOp>,
    seeding: bool,
}

fn require_idb_origin(vm: &mut Vm) -> EcmaResult<String> {
    let (opaque, origin) = with_bridge(vm, |state| {
        (state.active_doc_is_opaque(), state.active_document_origin())
    })?;
    if opaque {
        return Err(throw_dom_exception(
            vm,
            "SecurityError",
            "Access to indexedDB is denied for an opaque-origin document.",
        ));
    }
    Ok(origin)
}

#[derive(Clone)]
struct PendingIdbResolution {
    doc_id: Option<u32>,
    request: Handle,
    result: JsValue,
    error: JsValue,
    is_upgrade: bool,
    is_error: bool,
    version_change: Option<(u64, Option<u64>)>,
}

#[derive(Default)]
struct IdbCallbackQueue {
    entries: Vec<PendingIdbResolution>,
}

impl HostData for IdbCallbackQueue {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for item in &self.entries {
            visitor(JsValue::from_handle(item.request));
            visitor(item.result);
            visitor(item.error);
        }
    }
}

#[derive(Clone, Copy)]
struct IdbQueueRoot(Handle);

fn ensure_idb_queue(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = get_vm_data::<IdbQueueRoot>(vm) {
        return Ok(root.0);
    }
    let holder = vm.heap.alloc_object(None)?;
    vm.set_host_data(holder, Box::new(IdbCallbackQueue::default()))?;
    pin_internal_gc_root(vm, holder);
    set_vm_data(vm, IdbQueueRoot(holder));
    Ok(holder)
}

fn entry_bytes(key: &str, json: &str) -> usize {
    key.len().saturating_add(json.len())
}

fn subtract_total_bytes(vm: &mut Vm, bytes: usize) {
    if bytes == 0 {
        return;
    }
    if let Some(store) = get_vm_data_mut::<IndexedDbStore>(vm) {
        store.total_bytes = store.total_bytes.saturating_sub(bytes);
    }
}

#[derive(Clone)]
struct DbHandle {
    db: Rc<RefCell<DatabaseState>>,
}

impl HostData for DbHandle {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

#[derive(Clone)]
struct ObjectStoreHandle {
    db: Rc<RefCell<DatabaseState>>,
    store_name: String,
    readonly: bool,
}

impl HostData for ObjectStoreHandle {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

fn is_callable(vm: &Vm, val: JsValue) -> bool {
    val.as_handle().is_some_and(|handle| {
        matches!(
            vm.heap.cell(handle),
            Some(CellRef::Function(_) | CellRef::NativeFn(_))
        )
    })
}

/// Register `window.indexedDB`, global `indexedDB`, and `IDB*` interface constructors.
pub(crate) fn install_indexed_db(vm: &mut Vm, window_obj: Handle) -> EcmaResult<()> {
    set_vm_data(vm, IndexedDbStore::default());
    let _ = ensure_idb_queue(vm)?;
    let factory = alloc_object(vm)?;
    define_method(vm, factory, "open", Box::new(idb_open))?;
    define_method(vm, factory, "deleteDatabase", Box::new(idb_delete_database))?;
    define_method(vm, factory, "databases", Box::new(idb_databases))?;
    let val = JsValue::from_handle(factory);
    set_prop(vm, window_obj, "indexedDB", val)?;
    vm.set_global("indexedDB", val);
    install_idb_ctors(vm, window_obj)?;
    ext::install_idb_key_range(vm, window_obj)?;
    Ok(())
}

fn build_request_object(vm: &mut Vm) -> EcmaResult<Handle> {
    let proto = idb_protos(vm)
        .map(|p| p.request_proto)
        .or_else(|| vm.object_proto());
    build_request_with_proto(vm, proto, false)
}

fn build_open_request_object(vm: &mut Vm) -> EcmaResult<Handle> {
    let proto = idb_protos(vm)
        .map(|p| p.open_request_proto)
        .or_else(|| vm.object_proto());
    build_request_with_proto(vm, proto, true)
}

fn schedule_request_resolution(
    vm: &mut Vm,
    request: Handle,
    result: JsValue,
    error: JsValue,
    is_upgrade: bool,
    is_error: bool,
) -> EcmaResult<()> {
    schedule_request_resolution_with_version(vm, request, result, error, is_upgrade, is_error, None)
}

fn schedule_request_resolution_with_version(
    vm: &mut Vm,
    request: Handle,
    result: JsValue,
    error: JsValue,
    is_upgrade: bool,
    is_error: bool,
    version_change: Option<(u64, Option<u64>)>,
) -> EcmaResult<()> {
    let doc_id = active_doc_id(vm);
    let root = ensure_idb_queue(vm)?;
    if let Some(queue) = vm.host_data_mut::<IdbCallbackQueue>(root) {
        queue.entries.push(PendingIdbResolution {
            doc_id,
            request,
            result,
            error,
            is_upgrade,
            is_error,
            version_change,
        });
    }
    let cb = vm.alloc_host_method(Box::new(fire_next_idb_callback))?;
    crate::js::web_apis::push_zero_delay_task(vm, cb, None)?;
    Ok(())
}

fn fire_next_idb_callback(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let root = match get_vm_data::<IdbQueueRoot>(vm) {
        Some(r) => r.0,
        None => return Ok(js_undef()),
    };
    let next = vm.host_data_mut::<IdbCallbackQueue>(root).and_then(|q| {
        if q.entries.is_empty() {
            None
        } else {
            Some(q.entries.remove(0))
        }
    });
    let Some(item) = next else {
        return Ok(js_undef());
    };
    set_prop(vm, item.request, "result", item.result)?;
    set_prop(vm, item.request, "error", item.error)?;
    if item.is_error {
        let done = js_str(vm, "done")?;
        set_prop(vm, item.request, "readyState", done)?;
        dispatch_idb_event(vm, item.doc_id, item.request, "onerror", "error", None)?;
        return Ok(js_undef());
    }
    if item.is_upgrade {
        if let Some(db_rc) = item
            .result
            .as_handle()
            .and_then(|h| vm.host_data::<DbHandle>(h))
            .map(|d| Rc::clone(&d.db))
        {
            let tx_obj = build_versionchange_tx(vm, db_rc)?;
            set_prop(
                vm,
                item.request,
                "transaction",
                JsValue::from_handle(tx_obj),
            )?;
        }
        dispatch_idb_event(
            vm,
            item.doc_id,
            item.request,
            "onupgradeneeded",
            "upgradeneeded",
            item.version_change,
        )?;
    }
    let done = js_str(vm, "done")?;
    set_prop(vm, item.request, "readyState", done)?;
    dispatch_idb_event(vm, item.doc_id, item.request, "onsuccess", "success", None)?;
    Ok(js_undef())
}

fn build_db_object(vm: &mut Vm, db: Rc<RefCell<DatabaseState>>) -> EcmaResult<Handle> {
    let proto = idb_protos(vm)
        .map(|p| p.db_proto)
        .or_else(|| vm.object_proto());
    let obj = install_host_data_object(vm, proto, DbHandle { db })?;
    define_accessor(vm, obj, "name", Some(Box::new(db_get_name)), None)?;
    define_accessor(vm, obj, "version", Some(Box::new(db_get_version)), None)?;
    define_accessor(
        vm,
        obj,
        "objectStoreNames",
        Some(Box::new(ext::db_object_store_names)),
        None,
    )?;
    define_method(
        vm,
        obj,
        "createObjectStore",
        Box::new(db_create_object_store),
    )?;
    define_method(
        vm,
        obj,
        "deleteObjectStore",
        Box::new(ext::db_delete_object_store),
    )?;
    define_method(vm, obj, "transaction", Box::new(db_transaction))?;
    define_method(vm, obj, "close", Box::new(db_close))?;
    Ok(obj)
}

fn idb_open(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let origin = require_idb_origin(vm)?;
    let name = arg_str(vm, args, 0);
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    check_string_limit(&name, max_bytes, "indexedDB name")?;
    let requested_version = if arg(args, 1).is_undefined() {
        1
    } else {
        let num = arg_f64(vm, args, 1).unwrap_or(f64::NAN);
        if !num.is_finite() || num < 1.0 {
            return Err(type_error("indexedDB version must be a positive integer"));
        }
        num.trunc() as u64
    };

    let db_key = (origin, name.clone());
    let (db_rc, is_upgrade, old_version) = {
        let store = get_vm_data_mut::<IndexedDbStore>(vm)
            .ok_or_else(|| type_error("indexedDB store missing"))?;
        if let Some(existing) = store.dbs.get(&db_key).cloned() {
            let mut guard = existing
                .try_borrow_mut()
                .map_err(|_| type_error("indexedDB re-entrancy error"))?;
            let prev_version = guard.version;
            let upgrade = requested_version > prev_version;
            if upgrade {
                guard.version = requested_version;
            }
            drop(guard);
            (existing, upgrade, prev_version)
        } else {
            if store.dbs.len() >= MAX_DATABASES {
                return Err(range_error("maximum indexedDB databases exceeded"));
            }
            let created = Rc::new(RefCell::new(DatabaseState {
                name,
                version: requested_version,
                stores: BTreeMap::new(),
            }));
            store.dbs.insert(db_key, Rc::clone(&created));
            (created, true, 0)
        }
    };

    if is_upgrade && let Ok(g) = db_rc.try_borrow() {
        let op = WireIdbOp::OpenDb {
            name: g.name.clone(),
            version: g.version,
        };
        drop(g);
        ext::record_idb_op(vm, op);
    }
    let request = build_open_request_object(vm)?;
    let db_obj = build_db_object(vm, db_rc)?;
    let version_change = is_upgrade.then_some((old_version, Some(requested_version)));
    schedule_request_resolution_with_version(
        vm,
        request,
        JsValue::from_handle(db_obj),
        js_null(),
        is_upgrade,
        false,
        version_change,
    )?;
    Ok(JsValue::from_handle(request))
}

fn idb_delete_database(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let origin = require_idb_origin(vm)?;
    let name = arg_str(vm, args, 0);
    let mut removed_bytes = 0usize;
    if let Some(store) = get_vm_data_mut::<IndexedDbStore>(vm)
        && let Some(removed_db) = store.dbs.remove(&(origin, name.clone()))
        && let Ok(guard) = removed_db.try_borrow()
    {
        for os in guard.stores.values() {
            for (k, v) in &os.records {
                removed_bytes = removed_bytes.saturating_add(entry_bytes(k, v));
            }
        }
    }
    subtract_total_bytes(vm, removed_bytes);
    ext::record_idb_op(vm, WireIdbOp::DeleteDb { name });
    let request = build_open_request_object(vm)?;
    schedule_request_resolution(vm, request, js_undef(), js_null(), false, false)?;
    Ok(JsValue::from_handle(request))
}

fn db_get_name(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let db = require_db(vm, this)?;
    let name = db
        .try_borrow()
        .map_err(|_| type_error("indexedDB re-entrancy error"))?
        .name
        .clone();
    js_str(vm, &name)
}

fn db_get_version(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let db = require_db(vm, this)?;
    let version = db
        .try_borrow()
        .map_err(|_| type_error("indexedDB re-entrancy error"))?
        .version;
    Ok(js_num(version as f64))
}

fn db_create_object_store(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let db = require_db(vm, this)?;
    let store_name = arg_str(vm, args, 0);
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    check_string_limit(&store_name, max_bytes, "objectStore name")?;
    let key_path = if let Some(opts) = arg(args, 1).as_handle() {
        let kp = get_prop(vm, opts, "keyPath")?;
        if kp.is_nullish() {
            None
        } else {
            let s = vm.format_value(kp);
            check_string_limit(&s, max_bytes, "indexedDB keyPath")?;
            Some(s)
        }
    } else {
        None
    };

    {
        let mut guard = db
            .try_borrow_mut()
            .map_err(|_| type_error("indexedDB re-entrancy error"))?;
        if guard.stores.len() >= MAX_STORES_PER_DB && !guard.stores.contains_key(&store_name) {
            return Err(range_error("maximum indexedDB object stores exceeded"));
        }
        guard
            .stores
            .entry(store_name.clone())
            .or_insert_with(|| ObjectStoreState {
                key_path: key_path.clone(),
                indexes: BTreeMap::new(),
                records: BTreeMap::new(),
            });
    }
    let db_name = db.try_borrow().map(|g| g.name.clone()).unwrap_or_default();
    let schema_json = ext::encode_store_schema(key_path.as_deref(), &BTreeMap::new());
    ext::record_idb_op(
        vm,
        WireIdbOp::CreateStore {
            db: db_name,
            store: store_name.clone(),
            schema_json,
        },
    );
    Ok(JsValue::from_handle(build_object_store(
        vm, db, store_name, false,
    )?))
}

fn db_transaction(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let db = require_db(vm, this)?;
    let mode = if arg(args, 1).is_undefined() {
        "readonly".to_owned()
    } else {
        arg_str(vm, args, 1)
    };
    let proto = idb_protos(vm)
        .map(|p| p.tx_proto)
        .or_else(|| vm.object_proto());
    let tx_obj = install_host_data_object(vm, proto, DbHandle { db })?;
    let mode_val = js_str(vm, &mode)?;
    define_readonly_prop(vm, tx_obj, "mode", mode_val)?;
    for name in ["oncomplete", "onabort", "onerror"] {
        set_prop(vm, tx_obj, name, js_null())?;
    }
    define_method(vm, tx_obj, "objectStore", Box::new(tx_object_store))?;
    define_method(vm, tx_obj, "abort", Box::new(ext::tx_abort))?;
    ext::schedule_tx_complete(vm, tx_obj)?;
    Ok(JsValue::from_handle(tx_obj))
}

fn db_close(_vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    Ok(js_undef())
}

fn tx_object_store(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let db = require_db(vm, this)?;
    let store_name = arg_str(vm, args, 0);
    let exists = db
        .try_borrow()
        .map_err(|_| type_error("indexedDB re-entrancy error"))?
        .stores
        .contains_key(&store_name);
    if !exists {
        return Err(dom_exception(
            "NotFoundError",
            &format!("object store '{store_name}' not found"),
        ));
    }
    let this_handle = this
        .as_handle()
        .ok_or_else(|| type_error("invalid IDBTransaction receiver"))?;
    let mode_val = get_prop(vm, this_handle, "mode")?;
    let readonly = vm.format_value(mode_val) == "readonly";
    Ok(JsValue::from_handle(build_object_store(
        vm, db, store_name, readonly,
    )?))
}

fn build_object_store(
    vm: &mut Vm,
    db: Rc<RefCell<DatabaseState>>,
    store_name: String,
    readonly: bool,
) -> EcmaResult<Handle> {
    let name_prop = store_name.clone();
    let proto = idb_protos(vm)
        .map(|p| p.store_proto)
        .or_else(|| vm.object_proto());
    let obj = install_host_data_object(
        vm,
        proto,
        ObjectStoreHandle {
            db,
            store_name,
            readonly,
        },
    )?;
    let name_val = js_str(vm, &name_prop)?;
    define_readonly_prop(vm, obj, "name", name_val)?;
    define_accessor(
        vm,
        obj,
        "indexNames",
        Some(Box::new(ext::store_index_names)),
        None,
    )?;
    define_method(vm, obj, "put", Box::new(store_put))?;
    define_method(vm, obj, "add", Box::new(ext::store_add))?;
    define_method(vm, obj, "get", Box::new(store_get))?;
    define_method(vm, obj, "count", Box::new(ext::store_count))?;
    define_method(vm, obj, "delete", Box::new(store_delete))?;
    define_method(vm, obj, "getAll", Box::new(store_get_all))?;
    define_method(vm, obj, "clear", Box::new(store_clear))?;
    define_method(vm, obj, "createIndex", Box::new(ext::store_create_index))?;
    define_method(vm, obj, "index", Box::new(ext::store_index))?;
    Ok(obj)
}

fn resolve_put_key(
    vm: &mut Vm,
    val: JsValue,
    explicit_key: JsValue,
    key_path: Option<String>,
) -> EcmaResult<String> {
    if !explicit_key.is_undefined() {
        return Ok(vm.format_value(explicit_key));
    }
    if let Some(kp) = key_path {
        let obj = val
            .as_handle()
            .ok_or_else(|| type_error("indexedDB put requires object for keyPath"))?;
        let key_val = get_prop(vm, obj, &kp)?;
        return Ok(vm.format_value(key_val));
    }
    Err(type_error("indexedDB put requires a key or keyPath"))
}

fn store_put(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let (db, store_name, readonly) = require_store(vm, this)?;
    if readonly {
        return Err(dom_exception(
            "ReadOnlyError",
            "Failed to execute 'put' on 'IDBObjectStore': The transaction is read-only.",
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

    let new_bytes = entry_bytes(&key, &json);
    let (old_bytes, is_new_record, record_count) = {
        let guard = db
            .try_borrow()
            .map_err(|_| type_error("indexedDB re-entrancy error"))?;
        let store = guard
            .stores
            .get(&store_name)
            .ok_or_else(|| dom_exception("NotFoundError", "object store missing"))?;
        let old = store
            .records
            .get(&key)
            .map_or(0, |prev| entry_bytes(&key, prev));
        (old, !store.records.contains_key(&key), store.records.len())
    };
    if is_new_record && record_count >= MAX_RECORDS_PER_STORE {
        return Err(range_error("maximum indexedDB records exceeded"));
    }
    let current_total = get_vm_data::<IndexedDbStore>(vm)
        .ok_or_else(|| type_error("indexedDB store missing"))?
        .total_bytes;
    let next_total = current_total
        .saturating_sub(old_bytes)
        .saturating_add(new_bytes);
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
    ext::record_idb_op(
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

fn store_get(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let (db, store_name, _) = require_store(vm, this)?;
    let key = arg_str(vm, args, 0);
    let found = db
        .try_borrow()
        .map_err(|_| type_error("indexedDB re-entrancy error"))?
        .stores
        .get(&store_name)
        .and_then(|s| s.records.get(&key).cloned());
    let result = match found {
        Some(json) => parse_value(vm, &json)?,
        None => js_undef(),
    };
    let request = build_request_object(vm)?;
    schedule_request_resolution(vm, request, result, js_null(), false, false)?;
    Ok(JsValue::from_handle(request))
}

fn store_delete(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let (db, store_name, readonly) = require_store(vm, this)?;
    if readonly {
        return Err(dom_exception(
            "ReadOnlyError",
            "Failed to execute 'delete' on 'IDBObjectStore': The transaction is read-only.",
        ));
    }
    let key = arg_str(vm, args, 0);
    let (db_name, removed_bytes) = if let Ok(mut guard) = db.try_borrow_mut() {
        let bytes = guard
            .stores
            .get_mut(&store_name)
            .and_then(|s| s.records.remove(&key))
            .map_or(0, |prev| entry_bytes(&key, &prev));
        (guard.name.clone(), bytes)
    } else {
        (String::new(), 0)
    };
    subtract_total_bytes(vm, removed_bytes);
    if !db_name.is_empty() {
        let op = WireIdbOp::Delete {
            db: db_name,
            store: store_name,
            key,
        };
        ext::record_idb_op(vm, op);
    }
    let request = build_request_object(vm)?;
    schedule_request_resolution(vm, request, js_undef(), js_null(), false, false)?;
    Ok(JsValue::from_handle(request))
}

fn store_get_all(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let (db, store_name, _) = require_store(vm, this)?;
    let snapshot: Vec<String> = db
        .try_borrow()
        .map_err(|_| type_error("indexedDB re-entrancy error"))?
        .stores
        .get(&store_name)
        .map(|s| s.records.values().cloned().collect())
        .unwrap_or_default();
    let mut items = Vec::with_capacity(snapshot.len());
    for json in snapshot {
        items.push(parse_value(vm, &json)?);
    }
    let arr = alloc_array(vm, items)?;
    let req = build_request_object(vm)?;
    schedule_request_resolution(vm, req, JsValue::from_handle(arr), js_null(), false, false)?;
    Ok(JsValue::from_handle(req))
}

fn store_clear(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let (db, store_name, readonly) = require_store(vm, this)?;
    if readonly {
        return Err(dom_exception(
            "ReadOnlyError",
            "Failed to execute 'clear' on 'IDBObjectStore': The transaction is read-only.",
        ));
    }
    let (db_name, removed_bytes) = if let Ok(mut guard) = db.try_borrow_mut() {
        let bytes = guard.stores.get_mut(&store_name).map_or(0, |s| {
            let b: usize = s.records.iter().map(|(k, v)| entry_bytes(k, v)).sum();
            s.records.clear();
            b
        });
        (guard.name.clone(), bytes)
    } else {
        (String::new(), 0)
    };
    subtract_total_bytes(vm, removed_bytes);
    if !db_name.is_empty() {
        let op = WireIdbOp::ClearStore {
            db: db_name,
            store: store_name,
        };
        ext::record_idb_op(vm, op);
    }
    let req = build_request_object(vm)?;
    schedule_request_resolution(vm, req, js_undef(), js_null(), false, false)?;
    Ok(JsValue::from_handle(req))
}

fn require_db(vm: &Vm, this: JsValue) -> EcmaResult<Rc<RefCell<DatabaseState>>> {
    let handle = get_this_data::<DbHandle>(vm, this)
        .ok_or_else(|| type_error("invalid IDBDatabase receiver"))?;
    Ok(Rc::clone(&handle.db))
}

fn require_store(vm: &Vm, this: JsValue) -> EcmaResult<(Rc<RefCell<DatabaseState>>, String, bool)> {
    let handle = get_this_data::<ObjectStoreHandle>(vm, this)
        .ok_or_else(|| type_error("invalid IDBObjectStore receiver"))?;
    Ok((
        Rc::clone(&handle.db),
        handle.store_name.clone(),
        handle.readonly,
    ))
}

#[cfg(test)]
mod tests {
    use crate::dom::parse_html_chunked;
    use crate::js::backend::JsLimits;
    use crate::js::runtime::eval_script_on_dom_with_fetch;

    #[test]
    fn indexed_db_databases_and_global_constructors() {
        let mut dom = parse_html_chunked(r#"<!doctype html><body><div id="out"></div></body>"#);
        let script = r#"
            const names = [
                'IDBFactory', 'IDBDatabase', 'IDBTransaction', 'IDBObjectStore',
                'IDBIndex', 'IDBCursor', 'IDBCursorWithValue', 'IDBRequest', 'IDBOpenDBRequest'
            ];
            const globalsOk = names.every(function(n) {
                if (typeof window[n] !== 'function') return false;
                try { new window[n](); return false; } catch (e) { return e.name === 'TypeError'; }
            });
            indexedDB.open('alpha', 2);
            indexedDB.databases().then(function(list) {
                const found = list.find(function(d) { return d.name === 'alpha' && d.version === 2; });
                document.getElementById('out').textContent = globalsOk + ':' + Boolean(found);
            });
        "#;
        let (_out, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://example.test/"),
            JsLimits::default(),
            &crate::js::FetchCacheMap::default(),
            None,
        );
        assert!(err.is_none(), "unexpected error: {err:?}");
        let out = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(dom.text_content(out.slot_index), "true:true");
    }

    #[test]
    fn indexed_db_databases_rejects_opaque_origin() {
        let mut dom = parse_html_chunked(r#"<!doctype html><body><div id="out"></div></body>"#);
        let script = r#"
            indexedDB.databases().then(function() {
                document.getElementById('out').textContent = 'resolved';
            }).catch(function(err) {
                document.getElementById('out').textContent = err.name;
            });
        "#;
        let (_out, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("about:blank"),
            JsLimits::default(),
            &crate::js::FetchCacheMap::default(),
            None,
        );
        assert!(err.is_none(), "unexpected error: {err:?}");
        let out = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(dom.text_content(out.slot_index), "SecurityError");
    }

    #[test]
    fn idb_open_request_is_event_target_and_fires_listeners() {
        let mut dom = parse_html_chunked(r#"<!doctype html><body><div id="out"></div></body>"#);
        let script = r#"
            const log = [];
            const req = indexedDB.open('evtdb', 1);
            log.push('et:' + (req instanceof EventTarget));
            log.push('req:' + (req instanceof IDBRequest));
            log.push('open:' + (req instanceof IDBOpenDBRequest));
            req.addEventListener('upgradeneeded', function(ev) {
                log.push('upg:' + (ev.target === req) + ':' + req.readyState + ':' + (req.transaction && req.transaction.mode));
            });
            req.addEventListener('success', function(ev) {
                log.push('suc:' + (ev.target === req) + ':' + req.readyState + ':' + (req.result instanceof IDBDatabase));
                document.getElementById('out').textContent = log.join('|');
            });
        "#;
        let (_out, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://example.test/"),
            JsLimits::default(),
            &crate::js::FetchCacheMap::default(),
            None,
        );
        assert!(err.is_none(), "unexpected error: {err:?}");
        let out = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(
            dom.text_content(out.slot_index),
            "et:true|req:true|open:true|upg:true:pending:versionchange|suc:true:done:true"
        );
    }

    #[test]
    fn idb_upgradeneeded_event_exposes_old_and_new_version() {
        let mut dom = parse_html_chunked(r#"<!doctype html><body><div id="out"></div></body>"#);
        let script = r#"
            const log = [];
            const r1 = indexedDB.open('verdb', 2);
            r1.onupgradeneeded = function(ev) {
                log.push('r1:' + ev.oldVersion + '->' + ev.newVersion);
                if (ev.oldVersion < 1) {
                    ev.target.result.createObjectStore('s1');
                }
                if (ev.oldVersion < 2) {
                    ev.target.result.createObjectStore('s2');
                }
            };
            r1.onsuccess = function() {
                const db1 = r1.result;
                const names = Array.from(db1.objectStoreNames).join(',');
                log.push('stores:' + names);
                db1.close();
                const r2 = indexedDB.open('verdb', 5);
                r2.onupgradeneeded = function(ev) {
                    log.push('r2:' + ev.oldVersion + '->' + ev.newVersion);
                };
                r2.onsuccess = function() {
                    document.getElementById('out').textContent = log.join('|');
                };
                document.getElementById('out').textContent = log.join('|');
            };
        "#;
        let (_out, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://example.test/"),
            JsLimits::default(),
            &crate::js::FetchCacheMap::default(),
            None,
        );
        assert!(err.is_none(), "unexpected error: {err:?}");
        let out = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(
            dom.text_content(out.slot_index),
            "r1:0->2|stores:s1,s2|r2:2->5"
        );
    }
}
