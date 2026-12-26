//! IndexedDB constructor globals (`IDBFactory`, `IDBDatabase`, etc.) and `indexedDB.databases()`.

use std::any::Any;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::js::dom_bridge::{check_string_limit, with_bridge};
use crate::js::ecmar_rt::{
    alloc_array, alloc_object, arg, arg_str, define_method, define_readonly_prop, get_prop,
    get_vm_data, install_host_data_object, js_null, js_num, js_str, js_undef,
    make_dom_exception_obj, make_rejected_promise, make_resolved_promise, pin_internal_gc_root,
    set_prop, set_vm_data, type_error,
};
use crate::js::event_ctors::{
    build_event_object, build_event_object_with_proto, version_change_event_proto,
};
use crate::js::events_plain::plain_dispatch_event;
use crate::js::gc_roots::{push_gc_root, restore_gc_roots, save_gc_roots};
use crate::js::iframe_lifecycle::call_in_doc;

use super::{
    DatabaseState, DbHandle, IndexedDbStore, build_request_object, db_close,
    db_create_object_store, db_transaction, ext, idb_delete_database, idb_open, is_callable,
    require_store, schedule_request_resolution, store_clear, store_delete, store_get,
    store_get_all, store_put, tx_object_store,
};

pub(super) fn stringify_value(vm: &mut Vm, value: JsValue) -> EcmaResult<String> {
    let json_handle = vm
        .get_global("JSON")
        .and_then(|v| v.as_handle())
        .ok_or_else(|| type_error("JSON object missing"))?;
    let stringify_fn = get_prop(vm, json_handle, "stringify")?;
    let encoded = vm.call_value(stringify_fn, JsValue::from_handle(json_handle), &[value])?;
    if encoded.is_undefined() {
        return Ok("null".to_owned());
    }
    let text = vm.format_value(encoded);
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    check_string_limit(&text, max_bytes, "indexedDB value")?;
    Ok(text)
}

pub(super) fn parse_value(vm: &mut Vm, json: &str) -> EcmaResult<JsValue> {
    let Some(json_handle) = vm.get_global("JSON").and_then(|v| v.as_handle()) else {
        return Ok(js_undef());
    };
    let parse_fn = get_prop(vm, json_handle, "parse")?;
    let str_val = js_str(vm, json)?;
    vm.call_value(parse_fn, JsValue::from_handle(json_handle), &[str_val])
}

#[derive(Clone, Copy)]
pub(super) struct IdbProtos {
    pub(super) db_proto: Handle,
    pub(super) tx_proto: Handle,
    pub(super) store_proto: Handle,
    pub(super) cursor_proto: Handle,
    pub(super) request_proto: Handle,
    pub(super) open_request_proto: Handle,
}

impl HostData for IdbProtos {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for h in [
            self.db_proto,
            self.tx_proto,
            self.store_proto,
            self.cursor_proto,
            self.request_proto,
            self.open_request_proto,
        ] {
            visitor(JsValue::from_handle(h));
        }
    }
}

pub(super) fn idb_protos(vm: &Vm) -> Option<IdbProtos> {
    get_vm_data::<IdbProtos>(vm).copied()
}

pub(super) fn illegal_idb_ctor(
    _vm: &mut Vm,
    _this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    Err(type_error("Illegal constructor"))
}

fn index_proto_invalid(_vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    Err(type_error("invalid IDBIndex receiver"))
}

pub(super) fn store_get_key(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let (db, store_name, _) = require_store(vm, this)?;
    let query = arg_str(vm, args, 0);
    let found = db
        .try_borrow()
        .map_err(|_| type_error("indexedDB re-entrancy error"))?
        .stores
        .get(&store_name)
        .and_then(|s| s.records.contains_key(&query).then_some(query));
    let result = match found {
        Some(k) => js_str(vm, &k)?,
        None => js_undef(),
    };
    let req = build_request_object(vm)?;
    schedule_request_resolution(vm, req, result, js_null(), false, false)?;
    Ok(JsValue::from_handle(req))
}

pub(super) fn store_get_all_keys(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let (db, store_name, _) = require_store(vm, this)?;
    let keys: Vec<String> = db
        .try_borrow()
        .map_err(|_| type_error("indexedDB re-entrancy error"))?
        .stores
        .get(&store_name)
        .map(|s| s.records.keys().cloned().collect())
        .unwrap_or_default();
    let mut items = Vec::with_capacity(keys.len());
    for k in keys {
        items.push(js_str(vm, &k)?);
    }
    let arr = alloc_array(vm, items)?;
    let req = build_request_object(vm)?;
    schedule_request_resolution(vm, req, JsValue::from_handle(arr), js_null(), false, false)?;
    Ok(JsValue::from_handle(req))
}

pub(super) fn store_open_cursor(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    open_store_cursor(vm, this, args, true)
}

pub(super) fn store_open_key_cursor(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    open_store_cursor(vm, this, args, false)
}

fn open_store_cursor(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
    with_value: bool,
) -> EcmaResult<JsValue> {
    let (db, store_name, _) = require_store(vm, this)?;
    let has_query = !arg(args, 0).is_nullish();
    let query = if has_query {
        Some(arg_str(vm, args, 0))
    } else {
        None
    };
    let first = db
        .try_borrow()
        .map_err(|_| type_error("indexedDB re-entrancy error"))?
        .stores
        .get(&store_name)
        .and_then(|s| match &query {
            Some(q) => s
                .records
                .get_key_value(q)
                .map(|(k, v)| (k.clone(), v.clone())),
            None => s.records.iter().next().map(|(k, v)| (k.clone(), v.clone())),
        });
    let result = match first {
        Some((k, v)) => {
            let proto = idb_protos(vm)
                .map(|p| p.cursor_proto)
                .or_else(|| vm.object_proto());
            let cursor = vm.heap.alloc_object(proto)?;
            let key_val = js_str(vm, &k)?;
            define_readonly_prop(vm, cursor, "key", key_val)?;
            define_readonly_prop(vm, cursor, "primaryKey", key_val)?;
            if with_value {
                let parsed = parse_value(vm, &v)?;
                define_readonly_prop(vm, cursor, "value", parsed)?;
            }
            define_method(vm, cursor, "continue", Box::new(|_, _, _| Ok(js_undef())))?;
            define_method(vm, cursor, "advance", Box::new(|_, _, _| Ok(js_undef())))?;
            JsValue::from_handle(cursor)
        }
        None => js_null(),
    };
    let req = build_request_object(vm)?;
    schedule_request_resolution(vm, req, result, js_null(), false, false)?;
    Ok(JsValue::from_handle(req))
}

pub(super) fn build_request_with_proto(
    vm: &mut Vm,
    proto: Option<Handle>,
    is_open: bool,
) -> EcmaResult<Handle> {
    let req = vm.heap.alloc_object(proto)?;
    let pending = js_str(vm, "pending")?;
    set_prop(vm, req, "result", js_undef())?;
    set_prop(vm, req, "error", js_null())?;
    set_prop(vm, req, "readyState", pending)?;
    set_prop(vm, req, "transaction", js_null())?;
    set_prop(vm, req, "source", js_null())?;
    set_prop(vm, req, "onsuccess", js_null())?;
    set_prop(vm, req, "onerror", js_null())?;
    set_prop(vm, req, "onupgradeneeded", js_null())?;
    if is_open {
        set_prop(vm, req, "onblocked", js_null())?;
    }
    Ok(req)
}

pub(super) fn build_versionchange_tx(
    vm: &mut Vm,
    db: Rc<RefCell<DatabaseState>>,
) -> EcmaResult<Handle> {
    let proto = idb_protos(vm)
        .map(|p| p.tx_proto)
        .or_else(|| vm.object_proto());
    let tx_obj = install_host_data_object(vm, proto, DbHandle { db })?;
    let mode_val = js_str(vm, "versionchange")?;
    define_readonly_prop(vm, tx_obj, "mode", mode_val)?;
    for name in ["oncomplete", "onabort", "onerror"] {
        set_prop(vm, tx_obj, name, js_null())?;
    }
    define_method(vm, tx_obj, "objectStore", Box::new(tx_object_store))?;
    define_method(vm, tx_obj, "abort", Box::new(ext::tx_abort))?;
    Ok(tx_obj)
}

pub(super) fn dispatch_idb_event(
    vm: &mut Vm,
    doc_id: Option<u32>,
    request: Handle,
    handler_prop: &str,
    event_type: &str,
    version_change: Option<(u64, Option<u64>)>,
) -> EcmaResult<()> {
    let req_val = JsValue::from_handle(request);
    let cancelable = event_type == "error";
    let ev = if let Some((old_version, new_version)) = version_change {
        let proto = version_change_event_proto(vm).or_else(|| vm.object_proto());
        let ev =
            build_event_object_with_proto(vm, proto, event_type, false, cancelable, None, req_val)?;
        define_readonly_prop(vm, ev, "oldVersion", js_num(old_version as f64))?;
        let new_val = match new_version {
            Some(v) => js_num(v as f64),
            None => js_null(),
        };
        define_readonly_prop(vm, ev, "newVersion", new_val)?;
        ev
    } else {
        build_event_object(vm, event_type, false, cancelable, None, req_val)?
    };
    let ev_val = JsValue::from_handle(ev);
    let mark = save_gc_roots(vm);
    push_gc_root(vm, req_val);
    push_gc_root(vm, ev_val);
    let res = (|| -> EcmaResult<()> {
        let _ = plain_dispatch_event(vm, req_val, &[ev_val])?;
        let handler = get_prop(vm, request, handler_prop)?;
        if is_callable(vm, handler) {
            let _ = call_in_doc(vm, doc_id, handler, req_val, &[ev_val])?;
        }
        Ok(())
    })();
    restore_gc_roots(vm, mark);
    res
}

type IdbMethodFn = fn(&mut Vm, JsValue, &[JsValue]) -> EcmaResult<JsValue>;
type IdbCtorSpec<'a> = (&'a str, Option<&'a str>, &'a [(&'a str, IdbMethodFn)]);

fn idb_ctor_specs() -> &'static [IdbCtorSpec<'static>] {
    &[
        (
            "IDBFactory",
            None,
            &[
                ("open", idb_open),
                ("deleteDatabase", idb_delete_database),
                ("databases", idb_databases),
            ],
        ),
        (
            "IDBDatabase",
            Some("EventTarget"),
            &[
                ("createObjectStore", db_create_object_store),
                ("deleteObjectStore", ext::db_delete_object_store),
                ("transaction", db_transaction),
                ("close", db_close),
            ],
        ),
        (
            "IDBTransaction",
            Some("EventTarget"),
            &[("objectStore", tx_object_store), ("abort", ext::tx_abort)],
        ),
        (
            "IDBObjectStore",
            None,
            &[
                ("put", store_put),
                ("add", ext::store_add),
                ("get", store_get),
                ("getKey", store_get_key),
                ("count", ext::store_count),
                ("delete", store_delete),
                ("getAll", store_get_all),
                ("getAllKeys", store_get_all_keys),
                ("openCursor", store_open_cursor),
                ("openKeyCursor", store_open_key_cursor),
                ("clear", store_clear),
                ("createIndex", ext::store_create_index),
                ("index", ext::store_index),
            ],
        ),
        (
            "IDBIndex",
            None,
            &[
                ("get", index_proto_invalid),
                ("getKey", index_proto_invalid),
                ("getAll", index_proto_invalid),
                ("getAllKeys", index_proto_invalid),
                ("count", index_proto_invalid),
                ("openCursor", index_proto_invalid),
                ("openKeyCursor", index_proto_invalid),
            ],
        ),
        ("IDBCursor", None, &[]),
        ("IDBCursorWithValue", Some("IDBCursor"), &[]),
        ("IDBRequest", Some("EventTarget"), &[]),
        ("IDBOpenDBRequest", Some("IDBRequest"), &[]),
    ]
}

pub(super) fn install_idb_ctors(vm: &mut Vm, window_obj: Handle) -> EcmaResult<()> {
    let et_proto = crate::js::element::dom_prototypes(vm).map(|p| p.event_target_proto);
    let mut protos = BTreeMap::new();
    for &(name, parent, methods) in idb_ctor_specs() {
        let (ctor_h, proto_h) = vm.create_constructor(Box::new(illegal_idb_ctor))?;
        let parent_proto = match parent {
            Some("EventTarget") => et_proto,
            Some(n) => protos.get(n).copied(),
            None => None,
        };
        if let Some(p) = parent_proto
            && let Some(mut o) = vm.heap.obj_mut(proto_h)
        {
            o.set_proto(Some(p));
        }
        for &(m_name, m_fn) in methods {
            define_method(vm, proto_h, m_name, Box::new(m_fn))?;
        }
        let ctor_val = JsValue::from_handle(ctor_h);
        crate::js::ecmar_rt::define_ctor_meta(vm, ctor_h, name, 0)?;
        crate::js::ecmar_rt::define_to_string_tag(vm, proto_h, name)?;
        let _ = vm.define_property(
            proto_h,
            "constructor",
            ctor_val,
            ecmar::PropertyAttributes::new(true, false, true),
        );
        let _ = vm.set_property(ctor_val, "prototype", JsValue::from_handle(proto_h));
        set_prop(vm, window_obj, name, ctor_val)?;
        vm.set_global(name, ctor_val);
        pin_internal_gc_root(vm, proto_h);
        protos.insert(name, proto_h);
    }
    if let (
        Some(&db_proto),
        Some(&tx_proto),
        Some(&store_proto),
        Some(&cursor_proto),
        Some(&request_proto),
        Some(&open_request_proto),
    ) = (
        protos.get("IDBDatabase"),
        protos.get("IDBTransaction"),
        protos.get("IDBObjectStore"),
        protos.get("IDBCursor"),
        protos.get("IDBRequest"),
        protos.get("IDBOpenDBRequest"),
    ) {
        set_vm_data(
            vm,
            IdbProtos {
                db_proto,
                tx_proto,
                store_proto,
                cursor_proto,
                request_proto,
                open_request_proto,
            },
        );
    }
    Ok(())
}

pub(super) fn idb_databases(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let (opaque, origin) = with_bridge(vm, |state| {
        (state.active_doc_is_opaque(), state.active_document_origin())
    })?;
    if opaque || origin == "null" {
        let err = make_dom_exception_obj(
            vm,
            "SecurityError",
            "Access to indexedDB is denied for an opaque-origin document.",
        )?;
        return make_rejected_promise(vm, err);
    }
    let entries: Vec<(String, u64)> = get_vm_data::<IndexedDbStore>(vm)
        .map(|s| {
            s.dbs
                .iter()
                .filter(|((o, _), _)| o == &origin)
                .filter_map(|(_, rc)| rc.try_borrow().ok().map(|g| (g.name.clone(), g.version)))
                .collect()
        })
        .unwrap_or_default();
    let mut items = Vec::with_capacity(entries.len());
    for (name, version) in entries {
        let info = alloc_object(vm)?;
        let name_val = js_str(vm, &name)?;
        set_prop(vm, info, "name", name_val)?;
        set_prop(vm, info, "version", js_num(version as f64))?;
        items.push(JsValue::from_handle(info));
    }
    let arr = alloc_array(vm, items)?;
    make_resolved_promise(vm, JsValue::from_handle(arr))
}
