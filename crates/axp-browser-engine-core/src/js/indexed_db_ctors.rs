//! IndexedDB constructor globals (`IDBFactory`, `IDBDatabase`, etc.) and `indexedDB.databases()`.

use std::collections::BTreeMap;

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::js::dom_bridge::with_bridge;
use crate::js::ecmar_rt::{
    alloc_array, alloc_object, define_method, get_vm_data, js_num, js_str, make_dom_exception_obj,
    make_rejected_promise, make_resolved_promise, set_prop, type_error,
};

use super::{
    IndexedDbStore, db_close, db_create_object_store, db_transaction, ext, idb_delete_database,
    idb_open, store_clear, store_delete, store_get, store_get_all, store_put, tx_object_store,
};

fn illegal_idb_ctor(_vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    Err(type_error("Illegal constructor"))
}

pub(super) fn install_idb_ctors(vm: &mut Vm, window_obj: Handle) -> EcmaResult<()> {
    type M = fn(&mut Vm, JsValue, &[JsValue]) -> EcmaResult<JsValue>;
    type IdbCtorSpec<'a> = (&'a str, Option<&'a str>, &'a [(&'a str, M)]);
    let specs: &[IdbCtorSpec<'_>] = &[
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
            None,
            &[
                ("createObjectStore", db_create_object_store),
                ("deleteObjectStore", ext::db_delete_object_store),
                ("transaction", db_transaction),
                ("close", db_close),
            ],
        ),
        (
            "IDBTransaction",
            None,
            &[("objectStore", tx_object_store), ("abort", ext::tx_abort)],
        ),
        (
            "IDBObjectStore",
            None,
            &[
                ("put", store_put),
                ("add", ext::store_add),
                ("get", store_get),
                ("count", ext::store_count),
                ("delete", store_delete),
                ("getAll", store_get_all),
                ("clear", store_clear),
                ("createIndex", ext::store_create_index),
                ("index", ext::store_index),
            ],
        ),
        ("IDBIndex", None, &[]),
        ("IDBCursor", None, &[]),
        ("IDBCursorWithValue", Some("IDBCursor"), &[]),
        ("IDBRequest", None, &[]),
        ("IDBOpenDBRequest", Some("IDBRequest"), &[]),
    ];
    let mut protos = BTreeMap::new();
    for &(name, parent, methods) in specs {
        let (ctor_h, proto_h) = vm.create_constructor(Box::new(illegal_idb_ctor))?;
        if let Some(p) = parent.and_then(|n| protos.get(n).copied())
            && let Some(mut o) = vm.heap.obj_mut(proto_h)
        {
            o.set_proto(Some(p));
        }
        for &(m_name, m_fn) in methods {
            define_method(vm, proto_h, m_name, Box::new(m_fn))?;
        }
        let ctor_val = JsValue::from_handle(ctor_h);
        let _ = vm.define_property(
            proto_h,
            "constructor",
            ctor_val,
            ecmar::PropertyAttributes::new(true, false, true),
        );
        let _ = vm.set_property(ctor_val, "prototype", JsValue::from_handle(proto_h));
        set_prop(vm, window_obj, name, ctor_val)?;
        vm.set_global(name, ctor_val);
        protos.insert(name, proto_h);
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
